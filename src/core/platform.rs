//! What differs between operating systems, so that the rest of the code does not have to care.
//!
//! The parts with rules of their own take the system as a parameter, which lets the tests check
//! the rules of Windows everywhere.

use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf, is_separator};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Name of the packages with programs for this computer, at Open VSX as well as in npm.
pub const PACKAGES: &str = match (
    cfg!(windows),
    cfg!(target_os = "macos"),
    cfg!(target_arch = "aarch64"),
) {
    (true, _, false) => "win32-x64",
    (true, _, true) => "win32-arm64",
    (_, true, false) => "darwin-x64",
    (_, true, true) => "darwin-arm64",
    (.., false) => "linux-x64",
    (.., true) => "linux-arm64",
};

/// The interpreter in the folder of a virtual environment of Python.
pub const VENV_PYTHON: &str = if cfg!(windows) {
    r"Scripts\python.exe"
} else {
    "bin/python"
};

/// What the command that opens a folder outside of Delta is called.
pub const REVEAL: &str = if cfg!(windows) {
    "Reveal in File Explorer"
} else {
    "Reveal in File Manager"
};

/// Whether Wayland shows the windows, by the rules of winit, which opens them.
pub fn is_wayland() -> bool {
    let is_set = |name| std::env::var(name).is_ok_and(|value| !value.is_empty());
    cfg!(all(unix, not(target_os = "macos")))
        && (is_set("WAYLAND_DISPLAY") || is_set("WAYLAND_SOCKET"))
}

// ----- paths ------------------------------------------------------------------------------------

/// The absolute path with all links resolved, in the form that people and programs expect.
pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    let path = fs::canonicalize(path)?;
    let plain = path.to_str().and_then(without_prefix);
    Ok(plain.map_or(path, PathBuf::from))
}

/// Windows answers with paths such as `\\?\C:\dir`, which shells and language servers do not
/// understand. Returns the usual form if there is one that means the same.
fn without_prefix(path: &str) -> Option<String> {
    /// Longer paths only work with the prefix.
    const MAX: usize = 259;
    let rest = path.strip_prefix(r"\\?\")?;
    let plain = match rest.strip_prefix(r"UNC\") {
        Some(share) => format!(r"\\{share}"),
        None if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        None => return None,
    };
    // Without the prefix, Windows changes some names or takes them for devices.
    let is_plain = plain.encode_utf16().count() <= MAX
        && plain
            .split('\\')
            .all(|name| !name.ends_with([' ', '.']) && !is_device(name));
    is_plain.then_some(plain)
}

/// Whether Windows reserves a file name, which it does with any extension.
fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_ascii_uppercase();
    let numbered = stem.strip_prefix("COM").or(stem.strip_prefix("LPT"));
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || numbered.is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
}

/// Whether a file or folder can have this name.
pub fn is_file_name(name: &str) -> bool {
    is_name(name, cfg!(windows))
}

fn is_name(name: &str, windows: bool) -> bool {
    let is_bad = |c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c);
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\0'])
        && !(windows && (name.contains(is_bad) || name.ends_with([' ', '.']) || is_device(name)))
}

/// A path from a program that writes `/` on all systems, such as git.
pub fn native(path: &str) -> PathBuf {
    if cfg!(windows) {
        path.replace('/', r"\").into()
    } else {
        path.into()
    }
}

/// A relative path with `/` on all systems, for patterns and for git.
pub fn slashed(path: &str) -> String {
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    }
}

/// Creates a folder that nobody else can look into. On Windows, the folders of a user are private
/// anyway.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Renames a file or folder. On Windows this fails while somebody has it open, which virus scanners
/// do right after it was written and programs until they have ended, so it is tried for a moment.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    const PATIENCE: Duration = Duration::from_secs(2);
    let start = Instant::now();
    loop {
        match fs::rename(from, to) {
            Err(e) if is_in_use(&e) && start.elapsed() < PATIENCE => {
                thread::sleep(Duration::from_millis(20));
            }
            result => return result,
        }
    }
}

fn is_in_use(error: &io::Error) -> bool {
    // Access denied, sharing violation and lock violation.
    cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

// ----- programs ---------------------------------------------------------------------------------

/// All programs with a name in the folders of the `PATH` and then in `more`. A name that is a path
/// stands for itself.
pub fn programs(name: &str, more: Vec<PathBuf>) -> impl Iterator<Item = PathBuf> + use<> {
    let folders: Vec<PathBuf> = if name.contains(is_separator) {
        vec![PathBuf::new()]
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path).chain(more).collect()
    };
    let names = program_files(name, cfg!(windows));
    folders
        .into_iter()
        .flat_map(move |dir| names.clone().into_iter().map(move |name| dir.join(name)))
        .filter(|file| is_executable(file))
}

/// The files that can be meant by the name of a program. Windows leaves out the extension, and npm
/// installs scripts there.
fn program_files(name: &str, windows: bool) -> Vec<String> {
    const EXTENSIONS: [&str; 4] = [".exe", ".com", ".cmd", ".bat"];
    let lower = name.to_ascii_lowercase();
    if windows && !EXTENSIONS.iter().any(|e| lower.ends_with(e)) {
        EXTENSIONS.map(|e| format!("{name}{e}")).to_vec()
    } else {
        vec![name.to_owned()]
    }
}

#[cfg(unix)]
pub fn is_executable(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
pub fn is_executable(file: &Path) -> bool {
    file.is_file()
}

#[cfg(unix)]
pub fn make_executable(file: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(file, fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
pub fn make_executable(_file: &Path) -> io::Result<()> {
    Ok(())
}

/// For programs that work in the background: Windows would open a console window for each.
#[cfg(windows)]
pub fn without_window(command: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW)
}

#[cfg(not(windows))]
pub fn without_window(command: &mut Command) -> &mut Command {
    command
}

/// What a small program prints, unless it fails or takes longer than `patience`.
pub fn output(command: &mut Command, patience: Duration) -> Option<Vec<u8>> {
    const LONGEST: u64 = 16 * 1024;
    let start = Instant::now();
    let mut child = without_window(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let status = loop {
        if let Some(status) = child.try_wait().ok()? {
            break status;
        }
        if start.elapsed() > patience {
            // It may have ended by itself in the meantime.
            drop(child.kill());
            drop(child.wait());
            return None;
        }
        thread::sleep(Duration::from_millis(3));
    };
    let mut text = Vec::new();
    let printed = child.stdout.take()?;
    printed.take(LONGEST).read_to_end(&mut text).ok()?;
    status.success().then_some(text)
}

// ----- processes --------------------------------------------------------------------------------

/// Whether the process `pid` is still there. If that cannot be found out, it counts as running.
#[cfg(not(windows))]
pub fn is_running(pid: u32) -> bool {
    let processes = Path::new("/proc");
    !processes.join("self").exists() || processes.join(pid.to_string()).exists()
}

#[cfg(windows)]
pub fn is_running(pid: u32) -> bool {
    processes().process(sysinfo::Pid::from_u32(pid)).is_some()
}

/// Whether a shell runs a program at the moment. Windows does not tell what a terminal has in the
/// foreground, but every program that a shell starts is a child of it.
#[cfg(windows)]
pub fn has_children(pid: u32) -> bool {
    let parent = Some(sysinfo::Pid::from_u32(pid));
    processes()
        .processes()
        .values()
        .any(|process| process.parent() == parent)
}

#[cfg(windows)]
fn processes() -> sysinfo::System {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new();
    let nothing_else = ProcessRefreshKind::nothing();
    system.refresh_processes_specifics(ProcessesToUpdate::All, false, nothing_else);
    system
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_paths_lose_their_prefix() {
        let plain = |path| without_prefix(path);
        assert_eq!(plain(r"\\?\C:\a b\c.rs").as_deref(), Some(r"C:\a b\c.rs"));
        assert_eq!(plain(r"\\?\D:\").as_deref(), Some(r"D:\"));
        assert_eq!(
            plain(r"\\?\UNC\server\share\x").as_deref(),
            Some(r"\\server\share\x")
        );
        // These would mean something else.
        let long = format!(r"\\?\C:\{}", "x".repeat(300));
        for path in [
            r"\\?\Volume{1}\x",
            r"\\?\C:\a\nul.txt",
            r"\\?\C:\a.\b",
            &long,
        ] {
            assert_eq!(plain(path), None, "{path}");
        }
        assert_eq!(plain(r"C:\a"), None);
        assert_eq!(plain("/a"), None);
    }

    #[test]
    fn canonical_paths_are_usable() {
        let dir = tempfile::tempdir().unwrap();
        let path = canonicalize(&dir.path().join(".")).unwrap();
        assert!(path.is_dir() && !path.to_str().unwrap().starts_with(r"\\?\"));
        assert!(canonicalize(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn names_that_files_can_have() {
        for name in ["a.txt", ".gitignore", "com", "COM10", "é b", "console.rs"] {
            assert!(is_name(name, true) && is_name(name, false), "{name}");
        }
        for name in [
            "a:b", "a?", "a\\b", "x.", "x ", "con", "Aux.txt", "lpt1", "a\tb",
        ] {
            assert!(!is_name(name, true) && is_name(name, false), "{name}");
        }
        for name in ["", ".", "..", "a/b"] {
            assert!(!is_name(name, true) && !is_name(name, false), "{name}");
        }
    }

    #[test]
    fn programs_are_found_by_name_and_path() {
        assert_eq!(program_files("git", false), ["git"]);
        assert_eq!(
            program_files("git", true),
            ["git.exe", "git.com", "git.cmd", "git.bat"]
        );
        assert_eq!(program_files("a.CMD", true), ["a.CMD"]);

        let dir = tempfile::tempdir().unwrap();
        let file = format!("delta-test{}", std::env::consts::EXE_SUFFIX);
        let file = dir.path().join(file);
        fs::write(&file, "").unwrap();
        make_executable(&file).unwrap();
        let by_name = programs("delta-test", vec![dir.path().to_path_buf()]);
        assert!(by_name.eq([file.clone()]));
        let by_path = programs(dir.path().join("delta-test").to_str().unwrap(), Vec::new());
        assert!(by_path.eq([file]));
        assert_eq!(programs("", vec![dir.path().to_path_buf()]).count(), 0);
    }

    #[test]
    fn processes_are_known() {
        assert!(is_running(std::process::id()));
        // Too large for a process on any system.
        assert!(!is_running(u32::MAX - 6));
    }

    #[test]
    fn renaming_reports_errors() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a"), dir.path().join("b"));
        assert!(rename(&from, &to).is_err());
        fs::write(&from, "new").unwrap();
        fs::write(&to, "old").unwrap();
        rename(&from, &to).unwrap();
        assert_eq!(fs::read_to_string(&to).unwrap(), "new");
    }
}
