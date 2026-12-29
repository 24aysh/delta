//! VS Code extensions as data. Delta cannot run their code, but it uses their themes, icons and
//! snippets, and starts the language servers that it knows.

use std::cmp::Reverse;
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::SystemTime;

use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use zip::ZipArchive;

use super::{files, lang, platform};

const MAX_FILES: usize = 50_000;
/// Limit for everything in a package together, and so for each file too.
pub(super) const MAX_UNPACKED: u64 = 1536 * 1024 * 1024;
const MAX_MANIFEST: u64 = 8 * 1024 * 1024;

const INDEX: &str = "extensions.json";
/// Raise it when [`Manifest::parse`] learns something new, so that old indexes are rebuilt.
const FORMAT: u32 = 1;
/// Start of the names of folders that are being written or deleted.
const SCRATCH: &str = ".tmp-";

// ----- manifest ---------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeFile {
    /// Value of the `workbench.colorTheme` setting.
    pub name: String,
    pub label: String,
    pub dark: bool,
    pub path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IconThemeFile {
    /// Value of the `workbench.iconTheme` setting.
    pub id: String,
    pub label: String,
    pub path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetFile {
    /// Empty for `.code-snippets` files, whose entries say themselves where they apply.
    pub language: String,
    pub path: String,
}

/// What Delta needs to know from the `package.json` of an extension. All paths are relative to the
/// extension's folder and stay inside it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Manifest {
    /// "publisher.name", in upper and lower case as the author wrote it.
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub description: String,
    pub icon: Option<String>,
    pub themes: Vec<ThemeFile>,
    pub icon_themes: Vec<IconThemeFile>,
    pub snippets: Vec<SnippetFile>,
    pub languages: Vec<String>,
    /// Extensions that are installed along with it.
    pub pack: Vec<String>,
    /// Extensions that it does not work without.
    pub needs: Vec<String>,
    pub has_code: bool,
    pub has_debugger: bool,
    pub categories: Vec<String>,
}

/// How much of an extension works in Delta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    Full,
    /// Some of it works, but not everything it is made for.
    Partial,
    /// It only bundles other extensions.
    Pack,
    None,
}

/// Replaces a `%key%` by its text. `None` if there is no such text.
fn translate<'a>(texts: &'a Map<String, Value>, text: &'a str) -> Option<&'a str> {
    let Some(key) = text.strip_prefix('%').and_then(|t| t.strip_suffix('%')) else {
        return Some(text);
    };
    let value = texts.get(key)?;
    value.as_str().or_else(|| value.get("message")?.as_str())
}

/// Brings a path from a manifest into its plain form, unless it leaves the extension.
fn inside(path: &str) -> Option<String> {
    let mut out = String::with_capacity(path.len());
    for part in Path::new(path).components() {
        match part {
            Component::Normal(name) => {
                if !out.is_empty() {
                    out.push('/');
                }
                out.push_str(name.to_str()?);
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Whether a part of an extension's id or its version can be used in a file name and a URL.
pub(super) fn is_plain(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('.')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c))
}

fn strings(value: &Value) -> Vec<String> {
    let items = value.as_array().into_iter().flatten();
    items.filter_map(Value::as_str).map(str::to_owned).collect()
}

fn is_json(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".json")
}

fn knows_language(id: &str) -> bool {
    lang::LANGUAGES.iter().any(|l| l.id == id)
}

impl Manifest {
    /// Reads a `package.json`. `nls` is the `package.nls.json` with its English texts.
    pub fn parse(package_json: &str, nls: Option<&str>) -> Result<Self> {
        let read = |text: &str| serde_json::from_str::<Value>(text.trim_start_matches('\u{FEFF}'));
        let root = read(package_json).context("The package.json of the extension is not valid")?;
        let texts = match nls.map(read) {
            Some(Ok(Value::Object(texts))) => texts,
            _ => Map::new(),
        };
        let text = |value: &Value| {
            let text = value.as_str().and_then(|s| translate(&texts, s.trim()));
            text.filter(|t| !t.is_empty()).map(str::to_owned)
        };
        let id_part = |key: &str| {
            let part = root[key].as_str().unwrap_or_default();
            ensure!(is_plain(part), "The package.json has no valid {key}");
            Ok(part.to_owned())
        };
        let (publisher, short_name) = (id_part("publisher")?, id_part("name")?);

        let contributed = &root["contributes"];
        let list = |key: &str| contributed[key].as_array().into_iter().flatten();
        let path = |entry: &Value| entry["path"].as_str().and_then(inside);
        let themes = list("themes").filter_map(|entry| {
            // The old TextMate themes are in another format, which Delta does not read.
            let path = path(entry).filter(|p| is_json(p))?;
            let id = text(&entry["id"]);
            let label = text(&entry["label"]).or_else(|| id.clone());
            let label = label.unwrap_or_else(|| path.clone());
            Some(ThemeFile {
                name: id.unwrap_or_else(|| label.clone()),
                label,
                dark: !matches!(entry["uiTheme"].as_str(), Some("vs" | "hc-light")),
                path,
            })
        });
        let icon_themes = list("iconThemes").filter_map(|entry| {
            let id = text(&entry["id"])?;
            Some(IconThemeFile {
                label: text(&entry["label"]).unwrap_or_else(|| id.clone()),
                path: path(entry)?,
                id,
            })
        });
        let snippets = list("snippets").filter_map(|entry| {
            let language = entry["language"].as_str().unwrap_or_default().to_owned();
            let path = path(entry)?;
            // Without a language, only this format tells where the snippets belong.
            let is_clear = !language.is_empty() || path.ends_with(".code-snippets");
            is_clear.then_some(SnippetFile { language, path })
        });
        let is_code = |key: &str| root[key].as_str().is_some_and(|s| !s.is_empty());
        Ok(Self {
            id: format!("{publisher}.{short_name}"),
            name: text(&root["displayName"]).unwrap_or(short_name),
            publisher,
            version: id_part("version")?,
            description: text(&root["description"]).unwrap_or_default(),
            icon: root["icon"].as_str().and_then(inside),
            themes: themes.collect(),
            icon_themes: icon_themes.collect(),
            snippets: snippets.collect(),
            languages: list("languages")
                .filter_map(|entry| Some(entry["id"].as_str()?.to_owned()))
                .collect(),
            pack: strings(&root["extensionPack"]),
            needs: strings(&root["extensionDependencies"]),
            has_code: is_code("main") || is_code("browser"),
            has_debugger: list("debuggers").next().is_some(),
            categories: strings(&root["categories"]),
        })
    }

    /// Leaves out what the package forgot to bring along, so that nobody can choose it.
    fn only_existing(mut self, dir: &Path) -> Self {
        let exists = |path: &str| dir.join(path).is_file();
        self.themes.retain(|t| exists(&t.path));
        self.icon_themes.retain(|t| exists(&t.path));
        self.snippets.retain(|s| exists(&s.path));
        self
    }

    /// How much of it works. `known_server` tells whether Delta can start its language server.
    pub fn support(&self, known_server: bool) -> Support {
        let has_data = self.has_themes() || self.has_snippets();
        let has_rest = !self.languages.is_empty() || self.has_debugger;
        if known_server {
            // Debugging is too important to call an extension without it complete.
            if self.has_debugger {
                Support::Partial
            } else {
                Support::Full
            }
        } else if has_data {
            let is_complete = !has_rest && (!self.has_code || self.code_is_extra());
            if is_complete {
                Support::Full
            } else {
                Support::Partial
            }
        } else if !has_rest && self.is_pack() {
            Support::Pack
        } else {
            Support::None
        }
    }

    /// Short texts for what works, such as "3 color themes".
    pub fn features(&self, known_server: bool) -> Vec<String> {
        let mut out = Vec::new();
        if known_server {
            out.push("Language server".to_owned());
        }
        match self.themes.len() {
            0 => {}
            1 => out.push("Color theme".to_owned()),
            n => out.push(format!("{n} color themes")),
        }
        if !self.icon_themes.is_empty() {
            out.push("File icons".to_owned());
        }
        if self.has_snippets() {
            out.push(self.snippet_languages());
        }
        if self.support(known_server) == Support::Pack {
            out.push(match self.pack.len().max(self.needs.len()) {
                1 => "1 other extension".to_owned(),
                n => format!("{n} other extensions"),
            });
        }
        out
    }

    fn has_themes(&self) -> bool {
        !self.themes.is_empty() || !self.icon_themes.is_empty()
    }

    /// Snippets for languages that Delta does not have could never be used.
    fn has_snippets(&self) -> bool {
        self.snippets
            .iter()
            .any(|s| s.language.is_empty() || knows_language(&s.language))
    }

    /// Whether themes or snippets are what the extension is about, going by its categories. The code
    /// of such extensions adds settings or commands that they are fine without.
    fn code_is_extra(&self) -> bool {
        let mut is_named = false;
        let fits = self
            .categories
            .iter()
            .all(|category| match category.as_str() {
                "Themes" => {
                    is_named = true;
                    self.has_themes()
                }
                "Snippets" => {
                    is_named = true;
                    self.has_snippets()
                }
                "Other" => true,
                _ => false,
            });
        fits && is_named
    }

    fn is_pack(&self) -> bool {
        let says_so = || self.categories.iter().any(|c| c == "Extension Packs");
        if self.has_code {
            !self.pack.is_empty() && says_so()
        } else {
            !self.pack.is_empty() || !self.needs.is_empty()
        }
    }

    fn snippet_languages(&self) -> String {
        const SHOWN: usize = 3;
        let mut names: Vec<&str> = Vec::new();
        for snippet in self.snippets.iter().filter(|s| knows_language(&s.language)) {
            let name = lang::by_id(&snippet.language).name;
            if !names.contains(&name) {
                names.push(name);
            }
        }
        match names.len() {
            0 => "Snippets".to_owned(),
            n if n > SHOWN + 1 => {
                format!(
                    "Snippets for {} and {} more",
                    names[..SHOWN].join(", "),
                    n - SHOWN
                )
            }
            _ => format!("Snippets for {}", names.join(", ")),
        }
    }
}

// ----- unpacking --------------------------------------------------------------------------------

/// A new name in `parent` for something unfinished or unwanted. It tells which process uses it.
fn scratch(parent: &Path) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    parent.join(format!("{SCRATCH}{}-{n}", std::process::id()))
}

/// Whether the process that made this name with [`scratch`] is gone.
fn is_leftover(name: &str) -> bool {
    let process = name
        .strip_prefix(SCRATCH)
        .and_then(|rest| rest.split('-').next()?.parse().ok());
    process.is_some_and(|id| !platform::is_running(id))
}

/// Deletes without making anyone wait: some extensions have thousands of files.
fn delete_later(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for path in paths {
            // What is left is tried again when the extensions are read the next time.
            drop(fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path)));
        }
    });
}

/// Makes a folder disappear without waiting for it.
pub fn discard_later(dir: PathBuf) {
    // If that fails, the older folder is found and dropped at the next start.
    let discard = move || drop(discard(&dir));
    if cfg!(windows) {
        std::thread::spawn(discard);
    } else {
        // Nobody has to be waited for.
        discard();
    }
}

/// Makes a folder disappear at once. On Windows that can take a moment while programs in it run.
pub fn discard(dir: &Path) -> io::Result<()> {
    let trash = scratch(dir.parent().unwrap_or(dir));
    platform::rename(dir, &trash)?;
    delete_later(vec![trash]);
    Ok(())
}

/// A folder that gets its real name only when it is complete.
pub(super) struct Unpacker {
    dir: PathBuf,
    files: usize,
    bytes: u64,
}

impl Unpacker {
    pub(super) fn new(parent: &Path) -> Result<Self> {
        let dir = scratch(parent);
        fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
        Ok(Self {
            dir,
            files: 0,
            bytes: 0,
        })
    }

    /// Writes one file of a package. `path` comes from the package and is not trusted.
    pub(super) fn add(&mut self, path: &Path, contents: impl Read, executable: bool) -> Result<()> {
        // On Windows, a colon in a name leads to a hidden part of another file.
        let is_hidden = cfg!(windows) && path.to_string_lossy().contains(':');
        let is_safe = !is_hidden && path.components().all(|c| matches!(c, Component::Normal(_)));
        ensure!(
            is_safe,
            "The package has a file outside of its folder: {}",
            path.display()
        );
        self.files += 1;
        ensure!(self.files <= MAX_FILES, "The package has too many files");
        let target = self.dir.join(path);
        let (size, start) = write_file(&target, contents, MAX_UNPACKED - self.bytes)
            .with_context(|| format!("could not unpack {}", path.display()))?;
        self.bytes += size;
        ensure!(self.bytes < MAX_UNPACKED, "The package is too large");
        if executable || is_program(path, &start) {
            platform::make_executable(&target)
                .with_context(|| format!("could not unpack {}", path.display()))?;
        }
        Ok(())
    }

    /// Moves the folder to its place. One that is there already is replaced.
    pub(super) fn finish(self, to: &Path) -> Result<()> {
        if to.exists() {
            discard(to).with_context(|| format!("could not replace {}", to.display()))?;
        }
        platform::rename(&self.dir, to)
            .with_context(|| format!("could not create {}", to.display()))
    }
}

impl Drop for Unpacker {
    fn drop(&mut self) {
        // Nothing is left here after `finish`.
        if self.dir.exists() {
            delete_later(vec![self.dir.clone()]);
        }
    }
}

/// Returns the size and the first bytes.
fn write_file(target: &Path, mut contents: impl Read, limit: u64) -> io::Result<(u64, Vec<u8>)> {
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir)?;
    }
    // The same name a second time, perhaps spelled differently, would replace what was checked.
    let mut file = File::create_new(target)?;
    let mut start = Vec::new();
    contents.by_ref().take(4).read_to_end(&mut start)?;
    file.write_all(&start)?;
    let rest = limit.saturating_sub(start.len() as u64);
    let size = start.len() as u64 + io::copy(&mut contents.take(rest), &mut file)?;
    Ok((size, start))
}

/// Packages made on Windows do not tell which files are programs.
fn is_program(path: &Path, start: &[u8]) -> bool {
    start.starts_with(b"\x7FELF") || start.starts_with(b"#!") && is_in_program_folder(path)
}

fn is_in_program_folder(path: &Path) -> bool {
    let folders = path.parent().into_iter().flat_map(Path::components);
    folders.filter_map(|c| c.as_os_str().to_str()).any(|name| {
        matches!(
            name,
            "bin" | "server" | "servers" | "libexec" | "language-server" | "lsp"
        )
    })
}

/// Unpacks a package (the contents of a `.vsix` file) into a folder of its own inside `into`, the
/// folder of the [`Store`]. Takes a while: call it on a worker thread, then give the result to
/// [`Store::add`].
///
/// `complete` can refuse the package or add to its folder, which has a temporary name until then:
/// the store never sees an extension without its parts, whatever happens on the way.
pub fn unpack(
    vsix: &[u8],
    into: &Path,
    complete: impl FnOnce(&Manifest, &Path) -> Result<()>,
) -> Result<Installed> {
    let mut zip = ZipArchive::new(Cursor::new(vsix)).context("This is not an extension package")?;
    ensure!(zip.len() <= MAX_FILES, "The package has too many files");
    // Sizes can be missing or wrong, so they are checked again while writing.
    let size = zip.decompressed_size();
    ensure!(
        size.is_none_or(|n| n < u128::from(MAX_UNPACKED)),
        "The package is too large"
    );
    let read = |zip: &mut ZipArchive<_>, name: &str| -> Result<String> {
        let mut bytes = Vec::new();
        zip.by_name(name)?
            .take(MAX_MANIFEST)
            .read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    let package = read(&mut zip, "extension/package.json")
        .context("This is not an extension package: it has no readable package.json")?;
    let nls = read(&mut zip, "extension/package.nls.json").ok();
    let manifest = Manifest::parse(&package, nls.as_deref())?;

    let mut unpacker = Unpacker::new(into)?;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).context("The package is damaged")?;
        let Some(path) = entry.enclosed_name() else {
            bail!("The package has a file outside of its folder");
        };
        let Ok(path) = path.strip_prefix("extension") else {
            continue;
        };
        // Source maps only help to debug the extension, and links have no place in a package.
        let is_wanted = entry.is_file() && path.extension().is_none_or(|e| e != "map");
        if is_wanted {
            let executable = entry.unix_mode().is_some_and(|mode| mode & 0o111 != 0);
            unpacker.add(path, entry, executable)?;
        }
    }
    complete(&manifest, &unpacker.dir)?;
    let folder = format!("{}-{}", manifest.id, manifest.version).to_lowercase();
    let dir = into.join(folder);
    unpacker.finish(&dir)?;
    Ok(Installed {
        manifest: manifest.only_existing(&dir),
        dir,
        enabled: true,
    })
}

// ----- installed extensions ---------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub manifest: Manifest,
    pub dir: PathBuf,
    pub enabled: bool,
}

/// The installed extensions. An index saves reading all of their manifests at every start.
#[derive(Debug)]
pub struct Store {
    dir: PathBuf,
    installed: Vec<Installed>,
    /// When the index was written last, as far as this window knows.
    seen: Option<SystemTime>,
}

#[derive(Default, Serialize, Deserialize)]
struct Index {
    format: u32,
    extensions: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    folder: String,
    enabled: bool,
    manifest: Manifest,
}

impl Store {
    /// Reads what is installed in `dir`. The folder does not have to exist yet.
    pub fn open(dir: &Path) -> Self {
        let mut store = Self {
            dir: dir.to_path_buf(),
            installed: Vec::new(),
            seen: None,
        };
        if store.reload() {
            // Without the index, starting takes a little longer.
            drop(store.save());
        }
        store
    }

    /// Whether another window of Delta has written the index since.
    pub fn is_outdated(&self) -> bool {
        files::modified(&self.dir.join(INDEX)) != self.seen
    }

    /// All extensions, sorted by name.
    pub fn all(&self) -> &[Installed] {
        &self.installed
    }

    pub fn get(&self, id: &str) -> Option<&Installed> {
        self.position(id).map(|i| &self.installed[i])
    }

    /// Takes in what [`unpack`] returned. It replaces another version of the same extension and, like
    /// that one, may be switched off.
    pub fn add(&mut self, installed: Installed) -> Result<()> {
        self.reload();
        self.insert(installed);
        self.save()
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        self.reload();
        if let Some(i) = self.position(id) {
            let dir = &self.installed[i].dir;
            if dir.exists() {
                discard(dir).with_context(|| format!("could not delete {}", dir.display()))?;
            }
            self.installed.remove(i);
        }
        self.save()
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<()> {
        self.reload();
        if let Some(i) = self.position(id) {
            self.installed[i].enabled = enabled;
        }
        self.save()
    }

    fn position(&self, id: &str) -> Option<usize> {
        self.installed
            .iter()
            .position(|e| e.manifest.id.eq_ignore_ascii_case(id))
    }

    fn insert(&mut self, mut new: Installed) {
        if let Some(i) = self.position(&new.manifest.id) {
            let old = self.installed.remove(i);
            new.enabled = old.enabled;
            if old.dir != new.dir {
                discard_later(old.dir);
            }
        }
        let key = |e: &Installed| e.manifest.name.to_lowercase();
        let at = self.installed.partition_point(|e| key(e) <= key(&new));
        self.installed.insert(at, new);
    }

    /// Reads the index and compares it with the folders, which other windows of Delta may have
    /// changed. Returns whether the index has to be written again.
    fn reload(&mut self) -> bool {
        self.installed.clear();
        self.seen = files::modified(&self.dir.join(INDEX));
        let index = fs::read(self.dir.join(INDEX)).ok();
        let index = index.and_then(|text| serde_json::from_slice::<Index>(&text).ok());
        let mut index = index.unwrap_or_default();
        let is_current = index.format == FORMAT;

        let mut found = Vec::new();
        let mut leftovers = Vec::new();
        for item in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let file_name = item.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if is_leftover(name) {
                leftovers.push(item.path());
                continue;
            }
            let meta = item.metadata().ok().filter(fs::Metadata::is_dir);
            let Some(meta) = meta.filter(|_| !name.starts_with('.')) else {
                continue;
            };
            let known = index.extensions.iter().position(|e| e.folder == name);
            let known = known.map(|i| index.extensions.swap_remove(i));
            let enabled = known.as_ref().is_none_or(|e| e.enabled);
            let (listed, manifest) = match known {
                Some(entry) if is_current => (true, Some(entry.manifest)),
                _ => (false, read_manifest(&item.path())),
            };
            if let Some(manifest) = manifest {
                let installed = Installed {
                    manifest,
                    dir: item.path(),
                    enabled,
                };
                found.push((
                    meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    listed,
                    installed,
                ));
            }
        }
        delete_later(leftovers);
        let is_complete = index.extensions.is_empty() && found.iter().all(|(_, listed, _)| *listed);
        // If there are two versions, the one that was unpacked last replaces the other.
        found.sort_by_key(|(time, listed, _)| (*time, Reverse(*listed)));
        for (_, _, installed) in found {
            self.insert(installed);
        }
        !is_complete
    }

    /// Writes through a temporary file, so that a crash cannot truncate the index.
    fn save(&mut self) -> Result<()> {
        let extensions = self.installed.iter().filter_map(|e| {
            Some(Entry {
                folder: e.dir.file_name()?.to_str()?.to_owned(),
                enabled: e.enabled,
                manifest: e.manifest.clone(),
            })
        });
        let index = Index {
            format: FORMAT,
            extensions: extensions.collect(),
        };
        let text = serde_json::to_vec(&index)?;
        let write = || {
            fs::create_dir_all(&self.dir)?;
            let temp = scratch(&self.dir);
            fs::write(&temp, text)?;
            platform::rename(&temp, &self.dir.join(INDEX))
        };
        write().context("could not save the list of extensions")?;
        self.seen = files::modified(&self.dir.join(INDEX));
        Ok(())
    }
}

fn read_manifest(dir: &Path) -> Option<Manifest> {
    let read = |name: &str| {
        let mut text = String::new();
        let file = File::open(dir.join(name)).ok()?;
        file.take(MAX_MANIFEST).read_to_string(&mut text).ok()?;
        Some(text)
    };
    let manifest = Manifest::parse(&read("package.json")?, read("package.nls.json").as_deref());
    Some(manifest.ok()?.only_existing(dir))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;

    const PACKAGE: &str = r#"{"name": "Theme", "publisher": "Me", "version": "1.0.0",
        "displayName": "%name%", "contributes": {"themes": [{"label": "A", "path": "./a.json"}]}}"#;

    fn manifest(rest: &str) -> Manifest {
        let text = format!(r#"{{"name": "x", "publisher": "p", "version": "1.0.0", {rest}}}"#);
        Manifest::parse(&text, None).unwrap()
    }

    fn package(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(contents).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn unpack(vsix: &[u8], into: &Path) -> Result<Installed> {
        super::unpack(vsix, into, |_, _| Ok(()))
    }

    fn versioned(version: &str) -> Vec<u8> {
        package(&[(
            "extension/package.json",
            PACKAGE.replace("1.0.0", version).as_bytes(),
        )])
    }

    fn names(dir: &Path) -> Vec<String> {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        let mut out: Vec<String> = entries
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        out.retain(|name| !name.starts_with(SCRATCH));
        out.sort();
        out
    }

    #[test]
    fn manifests_are_read_leniently() {
        let text = r#"{"name": "t", "publisher": "P", "version": "1.2.3",
            "displayName": "%name%", "description": "%gone%", "icon": "../../icon.png",
            "main": "./out/main", "extensionPack": ["a.b", 3], "categories": "Themes",
            "contributes": {
                "themes": [
                    {"id": "One", "label": "%gone%", "uiTheme": "vs", "path": "./themes/./1.json"},
                    {"label": "Two", "path": "themes/2.json"},
                    {"label": "Outside", "path": "../3.json"},
                    {"label": "Absolute", "path": "/3.json"},
                    {"label": "Old", "path": "themes/4.tmTheme"},
                    null
                ],
                "iconThemes": {"id": "not a list"},
                "snippets": [
                    {"language": "python", "path": "p.json"},
                    {"path": "all.code-snippets"},
                    {"path": "unclear.json"}
                ]
            }}"#;
        let nls = r#"{"name": {"message": "Nice", "comment": []}}"#;
        let m = Manifest::parse(&format!("\u{FEFF}{text}"), Some(nls)).unwrap();
        assert_eq!(
            (m.id.as_str(), m.name.as_str(), m.description.as_str()),
            ("P.t", "Nice", "")
        );
        let themes: Vec<_> = m
            .themes
            .iter()
            .map(|t| (&*t.name, &*t.label, t.dark, &*t.path))
            .collect();
        let expected = [
            ("One", "One", false, "themes/1.json"),
            ("Two", "Two", true, "themes/2.json"),
        ];
        assert_eq!(themes, expected);
        assert_eq!((m.icon, m.pack.len(), m.has_code), (None, 1, true));
        let languages: Vec<_> = m.snippets.iter().map(|s| s.language.as_str()).collect();
        assert_eq!(languages, ["python", ""]);

        for bad in [
            "",
            "[]",
            "{}",
            r#"{"name": "../x", "publisher": "p", "version": "1"}"#,
        ] {
            assert!(Manifest::parse(bad, None).is_err(), "{bad}");
        }
    }

    #[test]
    fn support_is_told_honestly() {
        let theme = r#""themes": [{"label": "A", "path": "a.json"}]"#;
        let python = r#""snippets": [{"language": "python", "path": "a.json"}]"#;
        let unknown = r#""snippets": [{"language": "klingon", "path": "a.json"}]"#;
        let check = |rest: String, known, expected, features: &[&str]| {
            let m = manifest(&rest);
            assert_eq!(m.support(known), expected, "{rest}");
            assert_eq!(m.features(known), features, "{rest}");
        };
        let of = |data: &str| format!(r#""contributes": {{{data}}}"#);
        let code = |categories: &str, data: &str| {
            format!(r#""main": "x", "categories": [{categories}], {}"#, of(data))
        };
        check(of(theme), false, Support::Full, &["Color theme"]);
        check(of(python), false, Support::Full, &["Snippets for Python"]);
        check(of(unknown), false, Support::None, &[]);
        // The code of a theme only adds settings.
        check(
            code(r#""Themes", "Other""#, theme),
            false,
            Support::Full,
            &["Color theme"],
        );
        check(
            code(r#""Snippets""#, python),
            false,
            Support::Full,
            &["Snippets for Python"],
        );
        // Here the code is what people want it for.
        let mixed = code(r#""Programming Languages", "Snippets""#, python);
        check(mixed, false, Support::Partial, &["Snippets for Python"]);
        check(code(r#""Themes""#, ""), false, Support::None, &[]);
        check(code("", ""), true, Support::Full, &["Language server"]);
        let debugger = code("", r#""debuggers": [{"type": "x"}]"#);
        check(debugger, true, Support::Partial, &["Language server"]);

        let pack = r#""extensionPack": ["a.b", "c.d"]"#;
        check(
            pack.to_owned(),
            false,
            Support::Pack,
            &["2 other extensions"],
        );
        let with_code = format!(r#"{pack}, "main": "x""#);
        check(with_code.clone(), false, Support::None, &[]);
        let bundle = format!(r#"{with_code}, "categories": ["Extension Packs"]"#);
        check(bundle, false, Support::Pack, &["2 other extensions"]);
        let translations = of(r#""localizations": [{"languageId": "de"}]"#);
        check(translations, false, Support::None, &[]);
    }

    #[test]
    fn long_language_lists_are_shortened() {
        let of = |ids: &[&str]| {
            let entry = |id: &&str| format!(r#"{{"language": "{id}", "path": "a.json"}}"#);
            let all: Vec<_> = ids.iter().map(entry).collect();
            manifest(&format!(
                r#""contributes": {{"snippets": [{}]}}"#,
                all.join(",")
            ))
            .features(false)
        };
        assert_eq!(of(&["c", "cpp", "c"]), ["Snippets for C, C++"]);
        assert_eq!(
            of(&["c", "cpp", "go", "rust", "java"]),
            ["Snippets for C, C++, Go and 2 more"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn unpacks_what_is_needed() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let vsix = package(&[
            ("extension.vsixmanifest", b"x"),
            ("extension/package.json", PACKAGE.as_bytes()),
            ("extension/package.nls.json", br#"{"name": "Nice"}"#),
            ("extension/main.js.map", b"x"),
            ("extension/server/run", b"#!/bin/sh\n"),
            ("extension/server/tool", b"\x7FELF..."),
            ("extension/notes", b"#!"),
        ]);
        let installed = unpack(&vsix, &dir.path().join("new")).unwrap();
        assert_eq!(installed.dir, dir.path().join("new/me.theme-1.0.0"));
        assert_eq!(installed.manifest.name, "Nice");
        assert!(
            installed.manifest.themes.is_empty(),
            "a.json is not in the package"
        );
        let files = names(&installed.dir);
        assert_eq!(
            files,
            ["notes", "package.json", "package.nls.json", "server"]
        );
        let mode = |file: &str| {
            fs::metadata(installed.dir.join(file))
                .unwrap()
                .permissions()
                .mode()
                & 0o111
        };
        assert_eq!(
            (mode("server/run"), mode("server/tool"), mode("notes")),
            (0o111, 0o111, 0)
        );
        assert_eq!(
            fs::read(installed.dir.join("server/run")).unwrap(),
            b"#!/bin/sh\n"
        );
        // A second time replaces the first.
        fs::write(installed.dir.join("old"), "").unwrap();
        assert_eq!(
            names(&unpack(&vsix, &dir.path().join("new")).unwrap().dir),
            files
        );
    }

    #[test]
    fn hostile_packages_do_no_harm() {
        let dir = tempfile::tempdir().unwrap();
        let into = dir.path().join("a/store");
        let own = ("extension/package.json", PACKAGE.as_bytes());

        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(own.0, SimpleFileOptions::default()).unwrap();
        zip.write_all(own.1).unwrap();
        zip.add_symlink(
            "extension/link",
            "/etc/passwd",
            SimpleFileOptions::default(),
        )
        .unwrap();
        let installed = unpack(&zip.finish().unwrap().into_inner(), &into).unwrap();
        assert_eq!(
            names(&installed.dir),
            ["package.json"],
            "links are left out"
        );
        fs::remove_dir_all(&installed.dir).unwrap();

        // Leaves the folder, or is a file and a folder at once.
        for bad in [
            &["extension/../../../x"][..],
            &["../x"],
            &["extension/a", "extension/a/b"],
            &["extension/./package.json"],
        ] {
            let mut files = vec![own];
            files.extend(bad.iter().map(|name| (*name, &b"x"[..])));
            assert!(unpack(&package(&files), &into).is_err(), "{bad:?}");
        }
        // These end up outside of "extension", where nothing is unpacked from.
        let ignored = package(&[own, ("/etc/x", b"x"), ("extension/../x", b"x")]);
        assert_eq!(
            names(&unpack(&ignored, &into).unwrap().dir),
            ["package.json"]
        );
        fs::remove_dir_all(into.join("me.theme-1.0.0")).unwrap();

        let escaping = PACKAGE.replace("1.0.0", "../../1");
        assert!(unpack(&package(&[(own.0, escaping.as_bytes())]), &into).is_err());
        assert!(unpack(&package(&[("extension/readme.md", b"x")]), &into).is_err());
        assert!(unpack(b"not a zip", &into).is_err());
        let mut damaged = versioned("1.0.0");
        damaged[60] ^= 0xFF;
        assert!(unpack(&damaged, &into).is_err());

        assert!(names(&into).is_empty());
        assert_eq!(names(dir.path()), ["a"]);
        assert_eq!(names(&dir.path().join("a")), ["store"]);
    }

    #[test]
    fn bombs_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        // Tells its real size, so nothing has to be written to refuse it.
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("extension/package.json", stored).unwrap();
        zip.write_all(PACKAGE.as_bytes()).unwrap();
        let mut bomb = zip.finish().unwrap().into_inner();
        let entry = bomb.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        bomb[entry + 24..entry + 28].copy_from_slice(&0xF000_0000_u32.to_le_bytes());
        let error = unpack(&bomb, dir.path()).unwrap_err().to_string();
        assert_eq!(error, "The package is too large");

        // Lies about its size: only so much is written.
        let mut unpacker = Unpacker::new(dir.path()).unwrap();
        unpacker.bytes = MAX_UNPACKED - 10;
        assert!(unpacker.add(Path::new("a"), io::repeat(0), false).is_err());
        assert_eq!(fs::metadata(unpacker.dir.join("a")).unwrap().len(), 10);
        unpacker.bytes = 0;
        unpacker.files = MAX_FILES;
        assert!(unpacker.add(Path::new("b"), io::empty(), false).is_err());
        drop(unpacker);
        assert!(names(dir.path()).is_empty());
    }

    #[test]
    fn store_remembers_replaces_and_removes() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("extensions");
        let mut store = Store::open(&dir);
        assert!(store.all().is_empty() && !dir.exists());

        store
            .add(unpack(&versioned("1.0.0"), &dir).unwrap())
            .unwrap();
        store.set_enabled("me.theme", false).unwrap();
        store
            .add(unpack(&versioned("1.1.0"), &dir).unwrap())
            .unwrap();
        assert_eq!(names(&dir), [INDEX, "me.theme-1.1.0"]);
        let installed = store.get("ME.theme").unwrap();
        assert_eq!(
            (installed.manifest.version.as_str(), installed.enabled),
            ("1.1.0", false)
        );
        assert_eq!(Store::open(&dir).all(), store.all());

        store.remove("Me.Theme").unwrap();
        assert_eq!(names(&dir), [INDEX]);
        assert!(store.all().is_empty() && Store::open(&dir).all().is_empty());
        store.remove("not.there").unwrap();
    }

    #[test]
    fn an_extension_is_hidden_until_it_is_complete() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut store = Store::open(dir);
        store
            .add(unpack(&versioned("1.0.0"), dir).unwrap())
            .unwrap();
        // Something else changes while the second part of an update is on its way.
        let refused = super::unpack(&versioned("2.0.0"), dir, |manifest, folder| {
            assert_eq!(manifest.version, "2.0.0");
            fs::write(folder.join("part"), "").unwrap();
            store.set_enabled("me.theme", true).unwrap();
            bail!("canceled")
        });
        assert!(refused.is_err());
        for store in [store, Store::open(dir)] {
            let installed = store.get("me.theme").unwrap();
            assert_eq!(installed.manifest.version, "1.0.0");
            assert!(installed.dir.is_dir());
        }
        let done = super::unpack(&versioned("2.0.0"), dir, |_, folder| {
            Ok(fs::write(folder.join("part"), "")?)
        });
        assert!(done.unwrap().dir.join("part").exists());
    }

    #[test]
    fn store_recovers_from_crashes_and_other_windows() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut store = Store::open(dir);
        store
            .add(unpack(&versioned("1.0.0"), dir).unwrap())
            .unwrap();
        // The crash came after unpacking, before the index was written.
        unpack(&versioned("1.1.0"), dir).unwrap();
        // No process can have this number.
        fs::create_dir(dir.join(".tmp-99999999-0")).unwrap();
        fs::create_dir(dir.join("something else")).unwrap();
        let reopened = Store::open(dir);
        assert_eq!(reopened.all().len(), 1);
        assert_eq!(reopened.all()[0].manifest.version, "1.1.0");
        assert_eq!(names(dir), [INDEX, "me.theme-1.1.0", "something else"]);

        for index in ["", "{", r#"{"format": 0, "extensions": []}"#] {
            fs::write(dir.join(INDEX), index).unwrap();
            assert_eq!(Store::open(dir).all(), reopened.all(), "{index}");
        }

        // The other window installs something, which this one must not forget.
        let other = PACKAGE.replace("Theme", "Other");
        let other = package(&[("extension/package.json", other.as_bytes())]);
        Store::open(dir).add(unpack(&other, dir).unwrap()).unwrap();
        store.set_enabled("Me.Theme", false).unwrap();
        assert_eq!(store.all().len(), 2);
        assert!(!Store::open(dir).get("Me.Theme").unwrap().enabled);
        fs::remove_dir_all(dir.join("me.other-1.0.0")).unwrap();
        assert_eq!(Store::open(dir).all().len(), 1);
    }
}
