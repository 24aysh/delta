//! File system access: reading documents, listing folders and the explorer tree.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write as _};
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context as _, Result, bail};

use super::platform;

/// Files above this size are not opened.
pub const MAX_FILE_SIZE: u64 = 64 * 1024 * 1024;

pub enum Contents {
    Text(String),
    Binary,
}

pub fn read(path: &Path) -> Result<(Contents, Option<SystemTime>)> {
    let meta = fs::metadata(path).with_context(|| format!("could not open {}", path.display()))?;
    if meta.is_dir() {
        bail!("{} is a folder", path.display());
    }
    if meta.len() > MAX_FILE_SIZE {
        bail!("{} is too large to open (over 64 MB)", path.display());
    }
    let bytes = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
    let contents = match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => Contents::Text(text),
        _ => Contents::Binary,
    };
    Ok((contents, meta.modified().ok()))
}

pub fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Writes through a temporary file so that neither a crash nor a full disk can damage the original.
///
/// Symlinks are followed and permissions kept. Falls back to writing in place when the folder is
/// not writable or the file has other hard links.
pub fn write(path: &Path, text: &str) -> Result<()> {
    let target = platform::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let context = || format!("could not save {}", path.display());
    if let Some(dir) = target.parent()
        && !has_other_links(&target)
    {
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        let temp = dir.join(format!(".{name}.delta-{}", std::process::id()));
        if let Some(file) = create_beside(&temp, &target).with_context(context)? {
            let replaced = fill(file, text).and_then(|()| platform::rename(&temp, &target));
            let Err(e) = replaced else { return Ok(()) };
            // Cleaning up is best effort: the error is what matters.
            drop(fs::remove_file(&temp));
            // A single file that is mounted into a container can be written, but not replaced.
            if e.kind() != ErrorKind::ResourceBusy {
                return Err(e).with_context(context);
            }
        }
    }
    fs::write(&target, text).with_context(context)
}

/// Creates a temporary file with the permissions of `target`, or returns `None` where only `target`
/// itself can be written.
fn create_beside(temp: &Path, target: &Path) -> io::Result<Option<File>> {
    let permissions = fs::metadata(target).ok().map(|m| m.permissions());
    if permissions.as_ref().is_some_and(fs::Permissions::readonly) {
        return Ok(None);
    }
    let create = || OpenOptions::new().write(true).create_new(true).open(temp);
    let created = create().or_else(|e| {
        if e.kind() == ErrorKind::AlreadyExists {
            // An earlier process with the same number did not get to the end.
            fs::remove_file(temp)?;
            return create();
        }
        Err(e)
    });
    let file = match created {
        Ok(file) => file,
        // Writing in place would empty the file first, and then not have the room for the new text.
        Err(e) if matches!(e.kind(), ErrorKind::StorageFull | ErrorKind::QuotaExceeded) => {
            return Err(e);
        }
        Err(_) => return Ok(None),
    };
    if permissions.is_some_and(|p| file.set_permissions(p).is_err()) {
        drop(file);
        fs::remove_file(temp)?;
        return Ok(None);
    }
    Ok(Some(file))
}

fn fill(mut file: File, text: &str) -> io::Result<()> {
    file.write_all(text.as_bytes())?;
    match file.sync_all() {
        // Some file systems cannot do this.
        Err(e) if matches!(e.kind(), ErrorKind::InvalidInput | ErrorKind::Unsupported) => Ok(()),
        result => result,
    }
}

#[cfg(unix)]
fn has_other_links(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    fs::metadata(path).is_ok_and(|m| m.nlink() > 1)
}

#[cfg(not(unix))]
fn has_other_links(_path: &Path) -> bool {
    false
}

/// Folders first, then natural case-insensitive order (`file2` before `file10`).
fn compare(a: &Node, b: &Node) -> Ordering {
    b.is_dir
        .cmp(&a.is_dir)
        .then_with(|| natural(&a.name, &b.name))
        .then_with(|| a.name.cmp(&b.name))
}

fn natural(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |it: &mut std::iter::Peekable<std::str::Chars<'_>>| {
                    let mut digits = String::new();
                    while let Some(d) = it.next_if(char::is_ascii_digit) {
                        digits.push(d);
                    }
                    let trimmed = digits.trim_start_matches('0').to_owned();
                    (trimmed.len(), trimmed)
                };
                let order = number(&mut a).cmp(&number(&mut b));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                a.next();
                b.next();
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Node {
    name: String,
    path: PathBuf,
    is_dir: bool,
}

fn list(dir: &Path) -> std::io::Result<Vec<Node>> {
    let mut nodes: Vec<Node> = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|entry| Node {
            name: entry.file_name().to_string_lossy().into_owned(),
            path: entry.path(),
            is_dir: entry.path().is_dir(),
        })
        // The same folders VS Code hides through `files.exclude`.
        .filter(|n| !matches!(n.name.as_str(), ".git" | ".svn" | ".hg" | ".DS_Store"))
        .collect();
    nodes.sort_by(compare);
    Ok(nodes)
}

/// One visible row of the explorer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub expanded: bool,
    pub depth: usize,
}

/// The explorer tree. Only expanded folders are read.
#[derive(Debug, Default)]
pub struct Tree {
    root: PathBuf,
    expanded: HashSet<PathBuf>,
    children: HashMap<PathBuf, Vec<Node>>,
    rows: Vec<Row>,
}

impl Tree {
    pub fn new(root: PathBuf) -> Self {
        let mut tree = Self {
            root,
            ..Default::default()
        };
        tree.refresh();
        tree
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn is_expanded(&self, path: &Path) -> bool {
        self.expanded.contains(path)
    }

    pub fn set_expanded(&mut self, path: &Path, expanded: bool) {
        if expanded {
            self.expanded.insert(path.to_path_buf());
            self.load(path.to_path_buf());
        } else {
            self.expanded.remove(path);
            self.children.remove(path);
        }
        self.rebuild();
    }

    pub fn collapse_all(&mut self) {
        self.expanded.clear();
        self.refresh();
    }

    /// Expands every folder above `path` so that it becomes visible.
    pub fn reveal(&mut self, path: &Path) {
        let Ok(relative) = path.strip_prefix(&self.root) else {
            return;
        };
        let mut dir = self.root.clone();
        let mut changed = false;
        if let Some(parents) = relative.parent() {
            for part in parents.components() {
                dir.push(part);
                if self.expanded.insert(dir.clone()) {
                    self.load(dir.clone());
                    changed = true;
                }
            }
        }
        if changed {
            self.rebuild();
        }
    }

    /// Reads all expanded folders again.
    pub fn refresh(&mut self) {
        self.children.clear();
        self.expanded.retain(|p| p.is_dir());
        self.load(self.root.clone());
        for dir in self.expanded.clone() {
            self.load(dir);
        }
        self.rebuild();
    }

    fn load(&mut self, dir: PathBuf) {
        // An unreadable folder simply shows up empty, as in VS Code.
        let nodes = list(&dir).unwrap_or_default();
        self.children.insert(dir, nodes);
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::new();
        self.collect(&self.root, 0, &mut rows);
        self.rows = rows;
    }

    fn collect(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        for node in self.children.get(dir).into_iter().flatten() {
            let expanded = node.is_dir && self.expanded.contains(&node.path);
            rows.push(Row {
                name: node.name.clone(),
                path: node.path.clone(),
                is_dir: node.is_dir,
                expanded,
                depth,
            });
            if expanded {
                self.collect(&node.path, depth + 1, rows);
            }
        }
    }
}

/// Every file below `root` that is not ignored, relative to it. Used by quick open.
pub fn index(root: &Path) -> Vec<String> {
    const MAX_FILES: usize = 200_000;
    let mut files: Vec<String> = ignore::WalkBuilder::new(root)
        .hidden(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|e| {
            let path = e.path().strip_prefix(root).ok()?;
            Some(path.to_string_lossy().into_owned())
        })
        .take(MAX_FILES)
        .collect();
    files.sort_unstable();
    files
}

/// `path` with the home folder shortened to `~`.
pub fn tildify(path: &Path) -> String {
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~{MAIN_SEPARATOR}{}", rest.display()),
        None => path.display().to_string(),
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_sorts_expands_and_reveals() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir_all(root.join("src/deep"))?;
        fs::create_dir(root.join(".git"))?;
        for name in ["b10.txt", "b2.txt", "A.txt", "src/deep/x.rs"] {
            fs::write(root.join(name), "")?;
        }
        let mut tree = Tree::new(root.to_path_buf());
        let names = |t: &Tree| t.rows().iter().map(|r| r.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&tree), ["src", "A.txt", "b2.txt", "b10.txt"]);
        tree.reveal(&root.join("src/deep/x.rs"));
        assert_eq!(names(&tree)[..3], ["src", "deep", "x.rs"]);
        assert_eq!(tree.rows()[2].depth, 2);
        tree.set_expanded(&root.join("src"), false);
        assert_eq!(tree.rows().len(), 4);
        Ok(())
    }

    #[test]
    fn write_keeps_permissions_and_symlinks() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let real = dir.path().join("real.sh");
        fs::write(&real, "a")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&real, fs::Permissions::from_mode(0o755))?;
            let link = dir.path().join("link.sh");
            std::os::unix::fs::symlink(&real, &link)?;
            write(&link, "b")?;
            assert!(fs::symlink_metadata(&link)?.is_symlink());
            assert_eq!(fs::metadata(&real)?.permissions().mode() & 0o777, 0o755);
        }
        // What an interrupted attempt has left behind is no obstacle.
        let left = format!(".real.sh.delta-{}", std::process::id());
        fs::write(dir.path().join(left), "half")?;
        write(&real, "b")?;
        assert_eq!(fs::read_to_string(&real)?, "b");
        assert_eq!(
            index(dir.path())
                .iter()
                .filter(|f| f.contains("delta-"))
                .count(),
            0
        );
        Ok(())
    }

    #[test]
    fn read_only_files_are_not_replaced() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("ro.txt");
        fs::write(&path, "keep")?;
        let mut permissions = fs::metadata(&path)?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions)?;
        // Root may write anyway; everybody else must get an error and an intact file.
        if write(&path, "changed").is_err() {
            assert_eq!(fs::read_to_string(&path)?, "keep");
        }
        Ok(())
    }

    #[test]
    fn binary_files_are_detected() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("x.bin");
        fs::write(&path, [0u8, 159, 146])?;
        assert!(matches!(read(&path)?.0, Contents::Binary));
        assert!(read(dir.path()).is_err());
        Ok(())
    }
}
