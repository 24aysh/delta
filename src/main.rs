//! Command line entry point.

// Without this, Windows opens a console window next to the editor. Debug builds keep it for messages.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use delta_editor::core::platform;
use delta_editor::core::settings::{Paths, Settings};
use delta_editor::ui::{App, Launch, open_window};

const HELP: &str = "\
Delta, a native code editor

Usage: delta [options] [folder] [file[:line[:column]]...]

Without arguments, Delta reopens the last folder.

Options:
  -n, --new-window         Start with an empty window
      --user-data-dir DIR  Keep settings and state in DIR
  -h, --help               Print this help
  -v, --version            Print the version";

/// Splits `file:line:column` unless a file with that exact name exists.
fn parse_file(arg: &str) -> (PathBuf, Option<(usize, usize)>) {
    if Path::new(arg).exists() {
        return (arg.into(), None);
    }
    let mut parts = arg.rsplitn(3, ':');
    let last = parts.next().and_then(|p| p.parse().ok());
    let middle: Option<&str> = parts.next();
    let first = parts.next();
    match (first, middle, last) {
        (Some(file), Some(line), Some(column)) if line.parse::<usize>().is_ok() => {
            (file.into(), Some((line.parse().unwrap_or(1), column)))
        }
        (Some(drive), Some(file), Some(line)) => {
            (format!("{drive}:{file}").into(), Some((line, 1)))
        }
        (None, Some(file), Some(line)) => (file.into(), Some((line, 1))),
        _ => (arg.into(), None),
    }
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Option<Launch>, String> {
    let mut launch = Launch {
        folder: None,
        files: Vec::new(),
        fresh: false,
        paths: Paths::standard(),
    };
    let mut args = args;
    let mut only_paths = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--" if !only_paths => only_paths = true,
            "-h" | "--help" if !only_paths => {
                say(HELP, false);
                return Ok(None);
            }
            "-v" | "--version" if !only_paths => {
                say(concat!("delta ", env!("CARGO_PKG_VERSION")), false);
                return Ok(None);
            }
            "-n" | "--new-window" if !only_paths => launch.fresh = true,
            "--user-data-dir" if !only_paths => {
                let dir = args.next().ok_or("--user-data-dir needs a folder")?;
                launch.paths = Paths::inside(&absolute(Path::new(&dir))?);
            }
            flag if flag.starts_with('-') && !only_paths => {
                return Err(format!("unknown option {flag}\n\n{HELP}"));
            }
            path => {
                let (file, position) = parse_file(path);
                let file = absolute(&file)?;
                if file.is_dir() {
                    launch.folder = Some(file);
                } else {
                    launch.files.push((file, position));
                }
            }
        }
    }
    Ok(Some(launch))
}

/// Absolute path without `.` and `..`, resolving links in folders only when the path exists.
fn absolute(path: &Path) -> Result<PathBuf, String> {
    platform::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Prints a message, or shows it in a window if there is nothing to print to. On Windows, that is so
/// whenever Delta was not started by another program that reads its output.
fn say(message: &str, is_error: bool) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle as _;
        if std::io::stdout().as_raw_handle().is_null() {
            let level = if is_error {
                rfd::MessageLevel::Error
            } else {
                rfd::MessageLevel::Info
            };
            let dialog = rfd::MessageDialog::new().set_title("Delta");
            dialog.set_level(level).set_description(message).show();
            return;
        }
    }
    if is_error {
        eprintln!("{message}");
    } else {
        println!("{message}");
    }
}

fn main() -> ExitCode {
    let launch = match parse_args(std::env::args().skip(1)) {
        Ok(Some(launch)) => launch,
        Ok(None) => return ExitCode::SUCCESS,
        Err(message) => {
            say(&format!("delta: {message}"), true);
            return ExitCode::from(2);
        }
    };
    let settings = launch
        .paths
        .read_settings()
        .and_then(|text| Settings::parse(&text));
    // What is wrong with them is said in the window.
    let settings = settings.unwrap_or_default();
    let icon = egui::IconData {
        rgba: include_bytes!("../assets/delta-64.rgba").to_vec(),
        width: 64,
        height: 64,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Delta")
            .with_app_id("delta")
            .with_icon(icon)
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([480.0, 320.0])
            .with_decorations(settings.native_title_bar),
        ..Default::default()
    };
    let result = open_window(
        "Delta",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(&cc.egui_ctx, launch)))),
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let hint = if cfg!(windows) {
                "\n\nDelta draws with OpenGL 2 or newer. A driver of the graphics card has it; remote \
                 desktops and virtual machines often do not."
            } else {
                ""
            };
            say(&format!("delta: could not open a window: {e}{hint}"), true);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_after_file_names() {
        assert_eq!(parse_file("a.rs"), ("a.rs".into(), None));
        assert_eq!(parse_file("a.rs:12"), ("a.rs".into(), Some((12, 1))));
        assert_eq!(parse_file("a.rs:12:5"), ("a.rs".into(), Some((12, 5))));
        assert_eq!(parse_file("a:b"), ("a:b".into(), None));
        assert_eq!(parse_file(r"Z:\a.rs"), (r"Z:\a.rs".into(), None));
        let at = |position| (r"Z:\a.rs".into(), Some(position));
        assert_eq!(parse_file(r"Z:\a.rs:12"), at((12, 1)));
        assert_eq!(parse_file(r"Z:\a.rs:12:5"), at((12, 5)));
    }

    #[test]
    fn arguments() {
        let parse = |args: &[&str]| parse_args(args.iter().map(|s| (*s).to_owned()));
        let folder = platform::canonicalize(&std::env::temp_dir()).unwrap();
        let path = folder.to_str().unwrap();
        let launch = parse(&[path, "-n", "no-such-file:3"]).unwrap().unwrap();
        assert_eq!(launch.folder, Some(folder));
        assert!(launch.fresh);
        assert_eq!(launch.files[0].1, Some((3, 1)));
        assert!(parse(&["--bogus"]).is_err());
        assert!(parse(&["--version"]).unwrap().is_none());
    }
}
