//! Source control through the `git` command line tool. Every call blocks: use a worker thread.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context as _, Result, bail};

use super::platform;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileState {
    Ignored,
    Added,
    Untracked,
    Renamed,
    Modified,
    Deleted,
    Conflict,
}

impl FileState {
    /// The letter VS Code shows next to the file.
    pub fn letter(self) -> &'static str {
        match self {
            Self::Ignored => "",
            Self::Added => "A",
            Self::Untracked => "U",
            Self::Renamed => "R",
            Self::Modified => "M",
            Self::Deleted => "D",
            Self::Conflict => "!",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub state: FileState,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub root: PathBuf,
    pub branch: String,
    pub has_upstream: bool,
    pub ahead: usize,
    pub behind: usize,
    pub staged: Vec<Entry>,
    pub unstaged: Vec<Entry>,
    pub ignored: Vec<PathBuf>,
}

pub fn run(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = platform::without_window(&mut Command::new("git"))
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .output()
        .context("could not run git")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let message = if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        };
        bail!("{}", message.trim());
    }
    Ok(output.stdout)
}

/// Status of the repository containing `dir`; `None` when there is no repository.
pub fn status(dir: &Path) -> Result<Option<Status>> {
    let Ok(top) = run(dir, &["rev-parse", "--show-toplevel"]) else {
        return Ok(None);
    };
    let root = PathBuf::from(String::from_utf8_lossy(&top).trim_end_matches(['\n', '\r']));
    let out = run(
        &root,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--ignored=matching",
        ],
    )?;
    Ok(Some(parse_status(root, &String::from_utf8_lossy(&out))))
}

fn parse_status(root: PathBuf, text: &str) -> Status {
    let mut status = Status {
        root,
        ..Default::default()
    };
    let mut records = text.split('\0');
    let mut oid = "";
    while let Some(record) = records.next() {
        let Some((tag, rest)) = record.split_once(' ') else {
            continue;
        };
        let join = |path: &str| {
            status
                .root
                .join(platform::native(path.trim_end_matches('/')))
        };
        match tag {
            "#" => {
                if let Some(head) = rest.strip_prefix("branch.head ") {
                    status.branch = head.to_owned();
                } else if let Some(id) = rest.strip_prefix("branch.oid ") {
                    oid = id;
                } else if rest.starts_with("branch.upstream ") {
                    status.has_upstream = true;
                } else if let Some(ab) = rest.strip_prefix("branch.ab ") {
                    for part in ab.split(' ') {
                        let n = part.get(1..).and_then(|n| n.parse().ok()).unwrap_or(0);
                        if part.starts_with('+') {
                            status.ahead = n;
                        } else {
                            status.behind = n;
                        }
                    }
                }
            }
            "1" | "2" => {
                // XY sub mH mI mW hH hI [score] path
                let fields = if tag == "1" { 8 } else { 9 };
                let mut parts = rest.splitn(fields, ' ');
                let codes: Vec<char> = parts.next().unwrap_or("..").chars().collect();
                let Some(path) = parts.last().map(join) else {
                    continue;
                };
                if tag == "2" {
                    // The original path follows as its own record.
                    records.next();
                }
                let state = |code: char| match code {
                    'A' => Some(FileState::Added),
                    'D' => Some(FileState::Deleted),
                    'R' | 'C' => Some(FileState::Renamed),
                    'M' | 'T' => Some(FileState::Modified),
                    _ => None,
                };
                if let Some(state) = codes.first().copied().and_then(state) {
                    let path = path.clone();
                    status.staged.push(Entry { path, state });
                }
                if let Some(state) = codes.get(1).copied().and_then(state) {
                    status.unstaged.push(Entry { path, state });
                }
            }
            "u" => {
                if let Some(path) = rest.splitn(10, ' ').last().map(join) {
                    let state = FileState::Conflict;
                    status.unstaged.push(Entry { path, state });
                }
            }
            "?" => {
                let (path, state) = (join(rest), FileState::Untracked);
                status.unstaged.push(Entry { path, state });
            }
            "!" => {
                let path = join(rest);
                status.ignored.push(path);
            }
            _ => {}
        }
    }
    if status.branch == "(detached)" {
        status.branch = oid.chars().take(8).collect();
    }
    status.unstaged.sort_by(|a, b| a.path.cmp(&b.path));
    status
}

/// Contents of `path` at `rev` (`HEAD`, or an empty string for the index).
pub fn show(root: &Path, rev: &str, path: &Path) -> Result<String> {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let relative = platform::slashed(&relative.to_string_lossy());
    let bytes = run(root, &["show", &format!("{rev}:{relative}")])?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Runs git for some files, several times if there are too many for one command line.
fn with_paths(root: &Path, args: &[&str], paths: &[PathBuf]) -> Result<()> {
    // Windows allows 32,767 chars, Linux about two million bytes together with the environment.
    const ROOM: usize = if cfg!(windows) { 20_000 } else { 500_000 };
    let paths: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let mut rest = paths.as_slice();
    loop {
        let mut used = 0;
        let fitting = rest.iter().take_while(|path| {
            used += path.len() + 3;
            used <= ROOM
        });
        let (now, later) = rest.split_at(fitting.count().max(1).min(rest.len()));
        let mut all: Vec<&str> = vec!["--literal-pathspecs"];
        all.extend(args);
        all.push("--");
        all.extend(now.iter().map(String::as_str));
        run(root, &all)?;
        rest = later;
        if rest.is_empty() {
            return Ok(());
        }
    }
}

pub fn stage(root: &Path, paths: &[PathBuf]) -> Result<()> {
    with_paths(root, &["add", "-A"], paths)
}

pub fn unstage(root: &Path, paths: &[PathBuf]) -> Result<()> {
    if run(root, &["rev-parse", "--verify", "HEAD"]).is_ok() {
        with_paths(root, &["reset", "-q", "HEAD"], paths)
    } else {
        with_paths(root, &["rm", "-q", "-r", "--cached"], paths)
    }
}

/// Restores tracked files from the index.
pub fn discard(root: &Path, paths: &[PathBuf]) -> Result<()> {
    with_paths(root, &["checkout", "-q"], paths)
}

/// Stages these files and commits them, unless one of them still has a conflict: git would take
/// staging as the sign that it is resolved, and commit its markers.
pub fn commit_all(root: &Path, paths: &[PathBuf], message: &str) -> Result<()> {
    let conflicts = run(root, &["ls-files", "--unmerged", "-z"])?;
    if !conflicts.is_empty() {
        bail!("There are merge conflicts. Resolve them, stage the files with +, and then commit.");
    }
    stage(root, paths)?;
    commit(root, message)
}

pub fn commit(root: &Path, message: &str) -> Result<()> {
    run(root, &["commit", "-q", "-m", message]).map(drop)
}

pub fn branches(root: &Path) -> Result<Vec<String>> {
    let out = run(
        root,
        &[
            "branch",
            "--format=%(refname:short)",
            "--sort=-committerdate",
        ],
    )?;
    let text = String::from_utf8_lossy(&out);
    Ok(text
        .lines()
        .filter(|l| !l.starts_with('('))
        .map(str::to_owned)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_v2() {
        let text = "# branch.oid abcdef0123456789\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
            1 M. N... 100644 100644 100644 a b src/a file.rs\0\
            1 .D N... 100644 100644 000000 a b gone.rs\0\
            2 R. N... 100644 100644 100644 a b R100 new.rs\0old.rs\0\
            ? notes.txt\0! target/\0";
        let status = parse_status(PathBuf::from("/r"), text);
        assert_eq!(
            (status.branch.as_str(), status.ahead, status.behind),
            ("main", 2, 1)
        );
        assert_eq!(status.staged.len(), 2);
        assert_eq!(status.staged[0].path, Path::new("/r/src/a file.rs"));
        assert_eq!(status.staged[1].path, Path::new("/r/new.rs"));
        assert_eq!(status.staged[1].state, FileState::Renamed);
        assert_eq!(status.unstaged.len(), 2);
        assert_eq!(status.unstaged[1].state, FileState::Untracked);
        assert_eq!(status.ignored, vec![PathBuf::from("/r/target")]);
    }

    #[test]
    fn stage_commit_and_show() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        run(root, &["init", "-q", "-b", "main"])?;
        run(root, &["config", "user.email", "test@example.com"])?;
        run(root, &["config", "user.name", "Test"])?;
        run(root, &["config", "commit.gpgsign", "false"])?;
        run(root, &["config", "core.autocrlf", "false"])?;
        let file = root.join("a.txt");
        std::fs::write(&file, "one\n")?;
        stage(root, std::slice::from_ref(&file))?;
        assert_eq!(status(root)?.unwrap().staged.len(), 1);
        unstage(root, std::slice::from_ref(&file))?;
        assert_eq!(status(root)?.unwrap().staged.len(), 0);
        stage(root, std::slice::from_ref(&file))?;
        commit(root, "first")?;
        std::fs::write(&file, "two\n")?;
        let now = status(root)?.unwrap();
        assert_eq!(now.unstaged[0].state, FileState::Modified);
        assert_eq!(show(&now.root, "HEAD", &now.unstaged[0].path)?, "one\n");
        discard(root, std::slice::from_ref(&file))?;
        assert_eq!(std::fs::read_to_string(&file)?, "one\n");
        assert_eq!(branches(root)?, vec!["main"]);
        Ok(())
    }

    #[test]
    fn conflicts_are_not_committed_by_accident() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let git = |args: &str| run(root, &args.split(' ').collect::<Vec<_>>());
        for args in [
            "init -q -b main",
            "config user.email test@example.com",
            "config user.name Test",
            "config commit.gpgsign false",
            "config core.autocrlf false",
        ] {
            git(args)?;
        }
        let file = root.join("a.txt");
        let save = |text: &str| -> Result<()> {
            std::fs::write(&file, text)?;
            commit_all(root, std::slice::from_ref(&file), text)
        };
        save("one\n")?;
        git("checkout -q -b other")?;
        save("two\n")?;
        git("checkout -q main")?;
        save("three\n")?;
        assert!(git("merge -q other").is_err());

        let all = std::slice::from_ref(&file);
        assert_eq!(
            status(root)?.unwrap().unstaged[0].state,
            FileState::Conflict
        );
        assert!(commit_all(root, all, "merge").is_err());
        assert_eq!(
            status(root)?.unwrap().unstaged[0].state,
            FileState::Conflict
        );
        std::fs::write(&file, "both\n")?;
        stage(root, all)?;
        commit(root, "merge")?;
        assert_eq!(show(root, "HEAD", &file)?, "both\n");
        Ok(())
    }

    #[test]
    fn no_repository_is_not_an_error() -> Result<()> {
        let dir = tempfile::tempdir()?;
        assert_eq!(status(dir.path())?, None);
        Ok(())
    }
}
