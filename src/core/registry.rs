//! Finding and downloading extensions on Open VSX, and packages on npm. Every call blocks: use a
//! worker thread.

use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use flate2::read::GzDecoder;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest as _, Sha256, Sha512};
use ureq::http::Uri;
use ureq::{Agent, Body, Error};

use super::extension::{MAX_UNPACKED, Manifest, Unpacker, is_plain};
use super::platform;

const OPEN_VSX: &str = "https://open-vsx.org/api";
const NPM: &str = "https://registry.npmjs.org";
/// Where requests may start. Open VSX then redirects to the storage that has its files.
const HOSTS: [&str; 2] = ["open-vsx.org", "registry.npmjs.org"];
/// Name of the packages with programs for this computer. Those without any are "universal".
const PLATFORM: &str = platform::PACKAGES;

const MB: u64 = 1024 * 1024;
const MAX_JSON: u64 = 8 * MB;
const MAX_README: u64 = 2 * MB;
const MAX_ICON: u64 = MB;
const MAX_PACKAGE: u64 = 400 * MB;

/// Called with the number of bytes that have arrived, and with the total if it is known.
type Progress<'a> = &'a dyn Fn(u64, Option<u64>);

/// An extension in a list of search results.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    /// "publisher.name".
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub description: String,
    pub version: String,
    pub downloads: u64,
    pub rating: Option<f32>,
    pub verified: bool,
    /// Address for [`icon`].
    pub icon: Option<String>,
}

/// One page of results. The next one starts at the offset plus the size that was asked for, as
/// extensions that should not be used any more are left out of `items`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub items: Vec<Listing>,
    pub total: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub listing: Listing,
    pub manifest: Manifest,
    /// Markdown.
    pub readme: Option<String>,
    pub license: String,
    pub repository: Option<String>,
    pub categories: Vec<String>,
    /// Address of the package, for [`download`].
    pub download: String,
    /// Address of a text with the hash of the package.
    pub sha256: String,
    pub size: Option<u64>,
}

/// An extension as Open VSX describes it.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Entry {
    namespace: String,
    name: String,
    version: String,
    display_name: String,
    description: String,
    download_count: u64,
    average_rating: Option<f32>,
    verified: bool,
    deprecated: bool,
    license: String,
    repository: String,
    categories: Vec<String>,
    target_platform: String,
    downloads: HashMap<String, String>,
    download_sizes: HashMap<String, u64>,
    files: Files,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Files {
    download: String,
    sha256: String,
    manifest: String,
    readme: Option<String>,
    icon: Option<String>,
}

impl Entry {
    fn listing(&self) -> Listing {
        let has_name = !self.display_name.trim().is_empty();
        Listing {
            id: format!("{}.{}", self.namespace, self.name),
            name: if has_name {
                &self.display_name
            } else {
                &self.name
            }
            .trim()
            .to_owned(),
            publisher: self.namespace.clone(),
            description: self.description.clone(),
            version: self.version.clone(),
            downloads: self.download_count,
            rating: self.average_rating,
            verified: self.verified,
            icon: self.files.icon.clone(),
        }
    }

    /// Its manifest, with the name and description that Open VSX has in plain English.
    fn manifest(&self) -> Result<Manifest> {
        let Some(bytes) = fetch(&self.files.manifest, MAX_JSON)? else {
            bail!(
                "Open VSX has no manifest for {}.{}",
                self.namespace,
                self.name
            );
        };
        let mut manifest = Manifest::parse(&String::from_utf8_lossy(&bytes), None)?;
        let listing = self.listing();
        check_id(&listing.id, &manifest.id)?;
        manifest.name = listing.name;
        manifest.description = listing.description;
        Ok(manifest)
    }
}

// ----- Open VSX ---------------------------------------------------------------------------------

/// Searches for extensions, the best matches first, or the most downloaded ones without a query.
/// Open VSX often finds nothing if `offset` is not a multiple of `size`, and says that there are 0
/// in total then, as it does after the last page.
pub fn search(query: &str, category: Option<&str>, offset: usize, size: usize) -> Result<Page> {
    let (query, offset, size) = (
        query.trim(),
        offset.to_string(),
        size.clamp(1, 100).to_string(),
    );
    let sort = if query.is_empty() {
        "downloadCount"
    } else {
        "relevance"
    };
    let mut parameters = vec![
        ("query", query),
        ("offset", &offset),
        ("size", &size),
        ("sortBy", sort),
        ("sortOrder", "desc"),
    ];
    parameters.extend(category.map(|c| ("category", c)));
    let url = format!("{OPEN_VSX}/-/search");
    let body = get(&url, &parameters)?.context("Open VSX has no search at the moment")?;
    page(&read(body, MAX_JSON, &|_, _| {}, &AtomicBool::new(false))?)
}

fn page(json: &[u8]) -> Result<Page> {
    #[derive(Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    struct Results {
        total_size: usize,
        extensions: Vec<Value>,
    }
    let results: Results = parse(json)?;
    // One odd entry should not hide the others.
    let entries = results
        .extensions
        .into_iter()
        .filter_map(|e| Entry::deserialize(e).ok());
    Ok(Page {
        items: entries
            .filter(|e| !e.deprecated)
            .map(|e| e.listing())
            .collect(),
        total: results.total_size,
    })
}

/// Everything about an extension, for the page that shows it.
pub fn details(id: &str) -> Result<Details> {
    let newest = newest(id)?;
    let platforms: &[&str] = if newest.downloads.contains_key(PLATFORM) {
        &[PLATFORM]
    } else if newest.target_platform == "universal" {
        &[]
    } else {
        &[PLATFORM, "universal"]
    };
    let mut entry = platforms.is_empty().then_some(newest);
    for platform in platforms {
        if entry.is_none() {
            entry = json(&format!("{}/{platform}", address(id)?))?;
        }
    }
    let entry = entry.with_context(|| format!("{id} has no version for this computer"))?;

    let (manifest, readme) = std::thread::scope(|scope| {
        let readme = scope.spawn(|| fetch(entry.files.readme.as_deref()?, MAX_README).ok()?);
        (entry.manifest(), readme.join().ok().flatten())
    });
    Ok(Details {
        listing: entry.listing(),
        manifest: manifest?,
        readme: readme.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
        size: entry.download_sizes.get(&entry.target_platform).copied(),
        license: entry.license,
        // Shown as a link, so it must be one that a browser opens.
        repository: Some(entry.repository).filter(|url| url.starts_with("https://")),
        categories: entry.categories,
        download: entry.files.download,
        sha256: entry.files.sha256,
    })
}

/// The newest version of one extension as it is in search results, or `None` if it is not there.
pub fn listing(id: &str) -> Result<Option<Listing>> {
    let newest: Option<Entry> = json(&address(id)?)?;
    Ok(newest.map(|entry| entry.listing()))
}

/// Only what an extension contains, to tell what of a search result works.
pub fn manifest(id: &str) -> Result<Manifest> {
    newest(id)?.manifest()
}

pub fn icon(url: &str) -> Result<Vec<u8>> {
    fetch(url, MAX_ICON)?.context("The extension has no icon")
}

/// Downloads the package of an extension and compares it with its hash.
pub fn download(details: &Details, progress: Progress<'_>, cancel: &AtomicBool) -> Result<Vec<u8>> {
    let name = &details.listing.name;
    let no_hash = || format!("Open VSX has no hash to check the download of {name}");
    ensure!(!details.sha256.is_empty(), no_hash());
    let hash = fetch(&details.sha256, MB)?.with_context(no_hash)?;
    let hash = String::from_utf8_lossy(&hash);
    let hash = hash.split_whitespace().next().with_context(no_hash)?;
    let body = get(&details.download, &[])?;
    let body = body.with_context(|| format!("Open VSX does not have the package of {name}"))?;
    let bytes = read(body, MAX_PACKAGE, progress, cancel)?;
    check_sha256(&bytes, hash).with_context(|| format!("The download of {name} was refused"))?;
    Ok(bytes)
}

/// Whether an extension is the one that Open VSX says it is. The user is asked whether to trust the
/// listed publisher, so a package must not pass itself off as somebody else's.
fn check_id(listed: &str, own: &str) -> Result<()> {
    ensure!(
        own.eq_ignore_ascii_case(listed),
        "{listed} calls itself {own}, so it was refused"
    );
    Ok(())
}

fn check_sha256(bytes: &[u8], expected: &str) -> Result<()> {
    let actual: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    ensure!(
        actual.eq_ignore_ascii_case(expected),
        "it does not match its hash"
    );
    Ok(())
}

/// The newest version of an extension, for any platform.
fn newest(id: &str) -> Result<Entry> {
    json(&address(id)?)?.with_context(|| format!("{id} is not on Open VSX"))
}

fn address(id: &str) -> Result<String> {
    match id.split_once('.') {
        Some((publisher, name)) if is_plain(publisher) && is_plain(name) => {
            Ok(format!("{OPEN_VSX}/{publisher}/{name}"))
        }
        _ => bail!("\"{id}\" is not the id of an extension"),
    }
}

// ----- npm --------------------------------------------------------------------------------------

/// Downloads the newest version of a package, checks it and unpacks it to `dir`. A folder that is
/// there already is replaced, but only when everything has arrived.
pub fn npm(package: &str, dir: &Path, progress: Progress<'_>, cancel: &AtomicBool) -> Result<()> {
    #[derive(Deserialize)]
    struct Version {
        dist: Dist,
    }
    #[derive(Deserialize)]
    struct Dist {
        tarball: String,
        #[serde(default)]
        integrity: String,
    }
    let is_name = package.trim_start_matches('@').split('/').all(is_plain);
    ensure!(is_name, "\"{package}\" is not the name of an npm package");
    let version: Option<Version> = json(&format!("{NPM}/{package}/latest"))?;
    let dist = version
        .with_context(|| format!("{package} is not on npm"))?
        .dist;
    let body = get(&dist.tarball, &[])?.with_context(|| format!("npm does not have {package}"))?;
    let bytes = read(body, MAX_PACKAGE, progress, cancel)?;
    check_sha512(&bytes, &dist.integrity)
        .with_context(|| format!("The download of {package} was refused"))?;

    let mut unpacker = Unpacker::new(dir.parent().unwrap_or(dir))?;
    untar(
        GzDecoder::new(bytes.as_slice()).take(MAX_UNPACKED),
        |path, contents, executable| unpacker.add(path, contents, executable),
    )?;
    unpacker.finish(dir)
}

/// `integrity` has hashes such as "sha512-…", separated by spaces.
fn check_sha512(bytes: &[u8], integrity: &str) -> Result<()> {
    let mut hashes = integrity
        .split_whitespace()
        .filter_map(|hash| hash.strip_prefix("sha512-"));
    let expected = hashes.next().context("it has no hash to check it with")?;
    ensure!(
        BASE64.encode(Sha512::digest(bytes)) == expected,
        "it does not match its hash"
    );
    Ok(())
}

const BLOCK: usize = 512;

/// Calls `file` with the path, contents and executable bit of every file in a tar archive. The first
/// folder of the paths, "package" on npm, is left out. Links and other special things are skipped.
fn untar(
    mut tar: impl Read,
    mut file: impl FnMut(&Path, &mut dyn Read, bool) -> Result<()>,
) -> Result<()> {
    const DAMAGED: &str = "The package is damaged";
    // The formats have different ways to give the next file a name that is too long for the header.
    let mut long_name: Option<PathBuf> = None;
    let mut header = [0; BLOCK];
    loop {
        tar.read_exact(&mut header).context(DAMAGED)?;
        if header.iter().all(|b| *b == 0) {
            return Ok(());
        }
        let size = number(&header[124..136]).context(DAMAGED)?;
        let mut contents = tar.by_ref().take(size);
        match header[156] {
            kind @ (b'x' | b'L') => {
                let mut bytes = Vec::new();
                contents
                    .by_ref()
                    .take(64 * 1024)
                    .read_to_end(&mut bytes)
                    .context(DAMAGED)?;
                let name = if kind == b'L' {
                    Some(text(&bytes))
                } else {
                    pax_path(&bytes)
                };
                long_name = name.map(PathBuf::from).or(long_name);
            }
            b'0' | b'7' | 0 => {
                let path = long_name.take().unwrap_or_else(|| header_path(&header));
                let mut parts = path.components();
                parts.next();
                let executable = number(&header[100..108]).is_some_and(|mode| mode & 0o111 != 0);
                if !parts.as_path().as_os_str().is_empty() {
                    file(parts.as_path(), &mut contents, executable)?;
                }
            }
            // Global settings say nothing about the next file.
            b'g' => {}
            _ => long_name = None,
        }
        io::copy(&mut contents, &mut io::sink()).context(DAMAGED)?;
        let missing = contents.limit();
        ensure!(missing == 0, DAMAGED);
        let padding = size.next_multiple_of(BLOCK as u64) - size;
        io::copy(&mut tar.by_ref().take(padding), &mut io::sink()).context(DAMAGED)?;
    }
}

/// Text in a tar header ends at the first zero.
fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Numbers are octal digits.
fn number(field: &[u8]) -> Option<u64> {
    let digits = text(field);
    u64::from_str_radix(digits.trim(), 8).ok()
}

fn header_path(header: &[u8; BLOCK]) -> PathBuf {
    let name = text(&header[..100]);
    let prefix = if header[257..].starts_with(b"ustar\0") {
        text(&header[345..500])
    } else {
        String::new()
    };
    if prefix.is_empty() {
        name.into()
    } else {
        Path::new(&prefix).join(name)
    }
}

/// Finds the path in records such as "26 path=package/file.txt\n".
fn pax_path(mut records: &[u8]) -> Option<String> {
    let mut path = None;
    while let Some(space) = records.iter().position(|b| *b == b' ') {
        let len: usize = std::str::from_utf8(&records[..space]).ok()?.parse().ok()?;
        let record = records.get(space + 1..len.checked_sub(1)?)?;
        if let Some(value) = record.strip_prefix(b"path=") {
            path = Some(String::from_utf8_lossy(value).into_owned());
        }
        records = records.get(len..)?;
    }
    path
}

// ----- requests ---------------------------------------------------------------------------------

fn agent() -> &'static Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let seconds = |n| Some(Duration::from_secs(n));
        Agent::config_builder()
            .https_only(true)
            .max_redirects(5)
            .http_status_as_error(false)
            .user_agent("Mozilla/5.0")
            .timeout_resolve(seconds(10))
            .timeout_connect(seconds(15))
            .timeout_recv_response(seconds(30))
            .timeout_per_read(seconds(30))
            // The defaults cost a quarter of a megabyte per connection.
            .input_buffer_size(32 * 1024)
            .output_buffer_size(4 * 1024)
            .build()
            .new_agent()
    })
}

/// Sends a request. `None` means that the server does not have what was asked for.
fn get(url: &str, query: &[(&str, &str)]) -> Result<Option<Body>> {
    let uri: Uri = url
        .parse()
        .with_context(|| format!("\"{url}\" is not an address"))?;
    let host = uri.host().unwrap_or_default();
    ensure!(
        HOSTS.contains(&host),
        "Extensions cannot be downloaded from \"{host}\""
    );
    let response = agent().get(url).query_pairs(query.iter().copied()).call();
    let response = match response {
        Ok(response) => response,
        Err(e) => bail!("Could not reach {host}: {}", reason(e)),
    };
    match response.status().as_u16() {
        200 => Ok(Some(response.into_body())),
        404 => Ok(None),
        429 => bail!("{host} gets too many requests from here. Try again in a few minutes."),
        status => bail!("{host} has a problem (status {status}). Try again later."),
    }
}

fn reason(error: Error) -> String {
    match error {
        Error::HostNotFound => "its address was not found. Is this computer online?".to_owned(),
        Error::Timeout(_) => "it takes too long to answer".to_owned(),
        Error::Io(e) => e.to_string(),
        e => e.to_string(),
    }
}

fn read(body: Body, limit: u64, progress: Progress<'_>, cancel: &AtomicBool) -> Result<Vec<u8>> {
    let too_large = || format!("The download is larger than {} MB", limit / MB);
    let total = body.content_length();
    ensure!(total.is_none_or(|n| n <= limit), too_large());
    let mut bytes = Vec::with_capacity(total.and_then(|n| n.try_into().ok()).unwrap_or(0));
    let mut reader = body.into_reader();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        ensure!(!cancel.load(Ordering::Relaxed), "The download was canceled");
        let n = match reader.read(&mut chunk) {
            Ok(0) => return Ok(bytes),
            Ok(n) => n,
            Err(e) => bail!("The download was interrupted: {}", reason(e.into())),
        };
        bytes.extend_from_slice(&chunk[..n]);
        ensure!(bytes.len() as u64 <= limit, too_large());
        progress(bytes.len() as u64, total);
    }
}

/// Downloads something small.
fn fetch(url: &str, limit: u64) -> Result<Option<Vec<u8>>> {
    let body = get(url, &[])?;
    body.map(|body| read(body, limit, &|_, _| {}, &AtomicBool::new(false)))
        .transpose()
}

fn json<T: DeserializeOwned>(url: &str) -> Result<Option<T>> {
    fetch(url, MAX_JSON)?.map(|bytes| parse(&bytes)).transpose()
}

fn parse<T: DeserializeOwned>(json: &[u8]) -> Result<T> {
    serde_json::from_slice(json).context("The server sent something unexpected")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write as _;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    /// One entry of a tar archive.
    fn entry(name: &str, kind: u8, mode: &str, contents: &[u8]) -> Vec<u8> {
        let mut out = vec![0; BLOCK];
        out[..name.len()].copy_from_slice(name.as_bytes());
        out[100..100 + mode.len()].copy_from_slice(mode.as_bytes());
        out[124..135].copy_from_slice(format!("{:011o}", contents.len()).as_bytes());
        out[156] = kind;
        out[257..263].copy_from_slice(b"ustar\0");
        out.extend_from_slice(contents);
        out.resize(out.len().next_multiple_of(BLOCK), 0);
        out
    }

    fn unpacked(entries: &[Vec<u8>]) -> Result<Vec<(String, usize, bool)>> {
        let mut tar = entries.concat();
        tar.extend([0; 2 * BLOCK]);
        let mut out = Vec::new();
        untar(tar.as_slice(), |path, contents, executable| {
            let mut bytes = Vec::new();
            contents.read_to_end(&mut bytes)?;
            let path = platform::slashed(&path.to_string_lossy());
            out.push((path, bytes.len(), executable));
            Ok(())
        })?;
        Ok(out)
    }

    #[test]
    fn extensions_cannot_pose_as_others() {
        assert!(check_id("Rust-Lang.rust-analyzer", "rust-lang.rust-analyzer").is_ok());
        assert!(check_id("evil.theme", "rust-lang.rust-analyzer").is_err());
    }

    #[test]
    fn search_results_are_read_leniently() {
        let json = br#"{"offset": 0, "totalSize": 26261, "extensions": [
            {"namespace": "enkia", "name": "tokyo-night", "version": "1.1.2", "verified": true,
             "displayName": "Tokyo Night", "description": "A theme", "downloadCount": 190218,
             "averageRating": 5.0, "deprecated": false,
             "files": {"icon": "https://open-vsx.org/i.png", "download": "https://open-vsx.org/x"}},
            {"namespace": "a", "name": "old", "version": "1", "deprecated": true},
            {"namespace": 3},
            {"namespace": "magicstack", "name": "MagicPython", "version": "1.1.0"}]}"#;
        let page = page(json).unwrap();
        assert_eq!((page.total, page.items.len()), (26261, 2));
        let first = &page.items[0];
        assert_eq!(
            (first.id.as_str(), first.name.as_str()),
            ("enkia.tokyo-night", "Tokyo Night")
        );
        assert_eq!(
            (first.downloads, first.rating, first.verified),
            (190_218, Some(5.0), true)
        );
        assert_eq!(first.icon.as_deref(), Some("https://open-vsx.org/i.png"));
        assert_eq!(
            (page.items[1].name.as_str(), page.items[1].rating),
            ("MagicPython", None)
        );
        assert!(super::page(b"<html>").is_err());
    }

    #[test]
    fn only_the_registries_are_asked() {
        for url in [
            "https://example.com/x",
            "https://open-vsx.org@example.com/x",
            "https://open-vsx.org.example.com/x",
            "file:///etc/passwd",
            "",
        ] {
            assert!(get(url, &[]).is_err(), "{url}");
        }
        // Without encryption, no connection is made at all.
        assert!(get("http://open-vsx.org/", &[]).is_err());
        assert!(address("enkia.tokyo-night").is_ok());
        for id in ["nothing", "a.b/../c", "a?.b", "a. b", ".b", "a."] {
            assert!(address(id).is_err(), "{id}");
        }
    }

    #[test]
    fn wrong_hashes_are_refused() {
        let right = "2CF24DBA5FB0A30E26E83B2AC5B9E29E1B161E5C1FA7425E73043362938B9824";
        assert!(check_sha256(b"hello", right).is_ok());
        assert!(check_sha256(b"hello!", right).is_err());
        assert!(check_sha256(b"hello", "").is_err());
        let details = Details::default();
        assert!(
            download(&details, &|_, _| {}, &AtomicBool::new(false)).is_err(),
            "no hash"
        );

        let right = "sha1-x sha512-m3HSJL1i83hdltRq0+o9czGb+8KJDKra4t/3JRlnPKcjI8PZm6XBHXx6zG4\
                     UuMXaDEZjR1wuXDre9G9zvN7AQw==";
        assert!(check_sha512(b"hello", right).is_ok());
        assert!(check_sha512(b"hello!", right).is_err());
        assert!(check_sha512(b"hello", "sha1-x").is_err());
    }

    #[test]
    fn reads_tar_archives() {
        let long = format!("package/{}/file.txt", "x".repeat(150));
        let record = format!("path={long}\n");
        let record = format!("{} {record}", record.len() + 4);
        let mut prefixed = entry("file", b'0', "0000644\0", b"");
        prefixed[345..356].copy_from_slice(b"package/dir");
        let files = unpacked(&[
            entry("pax", b'g', "", b"19 comment=nothing\n"),
            entry("package/", b'5', "0000755\0", b""),
            entry("package/lib/tsc", b'0', "0000755\0", &[7; 1000]),
            entry("package/link", b'2', "0000777\0", b""),
            entry("pax", b'x', "", record.as_bytes()),
            entry("package/short", b'0', "0000644\0", b"abc"),
            entry("name", b'L', "", format!("{long}\0").as_bytes()),
            entry("package/short", b'0', "0000644\0", b""),
            prefixed,
        ])
        .unwrap();
        let long = long.strip_prefix("package/").unwrap();
        let expected = [
            ("lib/tsc", 1000, true),
            (long, 3, false),
            (long, 0, false),
            ("dir/file", 0, false),
        ];
        assert_eq!(
            files,
            expected.map(|(name, size, exe)| (name.to_owned(), size, exe))
        );
    }

    #[test]
    fn hostile_tar_archives_do_no_harm() {
        let dir = tempfile::tempdir().unwrap();
        let run = |entries: &[Vec<u8>]| {
            let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
            gzip.write_all(&entries.concat()).unwrap();
            gzip.write_all(&[0; BLOCK]).unwrap();
            let bytes = gzip.finish().unwrap();
            let mut unpacker = Unpacker::new(&dir.path().join("a/b"))?;
            untar(
                GzDecoder::new(bytes.as_slice()),
                |path, contents, executable| unpacker.add(path, contents, executable),
            )?;
            unpacker.finish(&dir.path().join("a/b/out"))
        };
        assert!(run(&[entry("package/../../../x", b'0', "", b"x")]).is_err());
        assert!(
            run(&[
                entry("pax", b'x', "", b"21 path=p/../../../y\n"),
                entry("a", b'0', "", b"")
            ])
            .is_err()
        );
        assert!(!dir.path().join("a/b/out").exists());
        // The first part of a name is left out, whatever it is.
        let links = entry("package/passwd", b'2', "", b"");
        run(&[
            entry("/etc/x", b'0', "", b"x"),
            entry("../y", b'0', "", b"y"),
            links,
        ])
        .unwrap();
        assert!(dir.path().join("a/b/out/etc/x").is_file());
        assert!(dir.path().join("a/b/out/y").is_file());
        assert!(!dir.path().join("a/b/out/passwd").exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        let whole = entry("package/a", b'0', "", &[1; 600]);
        assert!(untar(&whole[..700], |_, _, _| Ok(())).is_err(), "cut off");
        assert!(untar(&whole[..], |_, _, _| Ok(())).is_err(), "no end");
        let mut huge = whole;
        huge[124..135].copy_from_slice(b"77777777777");
        assert!(untar(&huge[..], |_, _, _| Ok(())).is_err());
        huge[124..135].copy_from_slice(b"what is it?");
        assert!(untar(&huge[..], |_, _, _| Ok(())).is_err());
        for records in [
            &b"99 path=x\n"[..],
            b"0 path=x\n",
            b"1 ",
            b" ",
            b"-1 x",
            b"\xFF\xFF ",
        ] {
            assert_eq!(pax_path(records), None, "{records:?}");
        }
    }
}
