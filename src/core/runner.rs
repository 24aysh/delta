//! Builds the shell command that runs a file, like the Code Runner extension of VS Code.
//!
//! Commands are templates per language, overridable with `code-runner.executorMap`.

use std::collections::BTreeMap;
use std::env::consts::EXE_SUFFIX;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{MAIN_SEPARATOR, Path, PathBuf, is_separator};

use super::lang::Language;
use super::python;
use super::shell::Dialect;

/// Default command for each language id, for all shells: [`Dialect::fill`] translates it.
///
/// `$exe` is a path in Delta's cache, so compiled programs do not end up next to the sources.
const DEFAULTS: &[(&str, &str)] = &[
    ("python", "cd $dir && $python -u $fileName"),
    (
        "cpp",
        "cd $dir && g++ -std=c++20 -Wall -Wextra -g $fileName -o $exe && $exe",
    ),
    (
        "c",
        "cd $dir && gcc -std=c17 -Wall -Wextra -g $fileName -o $exe -lm && $exe",
    ),
    ("rust", "cd $dir && rustc -g $fileName -o $exe && $exe"),
    ("go", "cd $dir && go run $fileName"),
    ("java", "cd $dir && java $fileName"),
    ("javascript", "cd $dir && node $fileName"),
    ("typescript", "cd $dir && node $fileName"),
    ("shellscript", "cd $dir && bash $fileName"),
    ("fish", "cd $dir && fish $fileName"),
    ("lua", "cd $dir && lua $fileName"),
    ("ruby", "cd $dir && ruby $fileName"),
    ("perl", "cd $dir && perl $fileName"),
    ("php", "cd $dir && php $fileName"),
    ("r", "cd $dir && Rscript $fileName"),
    ("julia", "cd $dir && julia $fileName"),
    ("haskell", "cd $dir && runghc $fileName"),
    ("ocaml", "cd $dir && ocaml $fileName"),
    ("elixir", "cd $dir && elixir $fileName"),
    ("dart", "cd $dir && dart run $fileName"),
    ("swift", "cd $dir && swift $fileName"),
    ("zig", "cd $dir && zig run $fileName"),
    ("scala", "cd $dir && scala $fileName"),
    (
        "kotlin",
        "cd $dir && kotlinc $fileName -include-runtime -d $exe.jar && java -jar $exe.jar",
    ),
    ("powershell", "cd $dir && pwsh -File $fileName"),
    ("makefile", "cd $dir && make -f $fileName"),
];

/// Commands that are different on Windows, which does not run scripts from everywhere.
const ON_WINDOWS: &[(&str, &str)] = &[
    (
        "powershell",
        "cd $dir && powershell.exe -ExecutionPolicy Bypass -File $fileName",
    ),
    ("bat", "cd $dir && cmd.exe /c $fileName"),
];

/// Git Bash would take the option for a path.
const BATCH_IN_GIT_BASH: &str = "cd $dir && cmd.exe //c $fileName";

/// The command for a language that has none in the settings.
pub fn default_command(lang: &str) -> Option<&'static str> {
    let own = if cfg!(windows) { ON_WINDOWS } else { &[] };
    let mut all = own.iter().chain(DEFAULTS);
    all.find(|(id, _)| *id == lang).map(|(_, command)| *command)
}

/// Used for Rust files that belong to a Cargo package.
const CARGO: &str = "cd $package && cargo run";

/// Everything a command can refer to.
#[derive(Clone, Debug)]
pub struct Target<'a> {
    pub file: &'a Path,
    pub root: Option<&'a Path>,
    /// Folder for compiled programs.
    pub build_dir: &'a Path,
    /// The Python interpreter that the user selected, if any.
    pub python: Option<&'a Path>,
    /// The language of the shell that gets the command.
    pub dialect: Dialect,
}

/// The command line for a file, or `None` if there is none for its language.
pub fn command(
    lang: &Language,
    custom: &BTreeMap<String, String>,
    target: &Target,
) -> Option<String> {
    let own = custom.get(lang.id).map(String::as_str);
    let package = (lang.id == "rust")
        .then(|| nearest(target.file, target.root, "Cargo.toml"))
        .flatten();
    let in_git_bash = cfg!(windows) && lang.id == "bat" && target.dialect == Dialect::Posix;
    let template = own
        .or(in_git_bash.then_some(BATCH_IN_GIT_BASH))
        .or(package.as_ref().map(|_| CARGO))
        .or_else(|| default_command(lang.id))
        .filter(|t| !t.trim().is_empty())?;
    Some(expand(template, target, package.as_deref()))
}

/// Closest folder at or above the file that contains `name`, not looking above `root`.
fn nearest(file: &Path, root: Option<&Path>, name: impl AsRef<Path>) -> Option<PathBuf> {
    let limit = root.filter(|r| file.starts_with(r));
    file.ancestors()
        .skip(1)
        .take_while(|dir| limit.is_none_or(|limit| dir.starts_with(limit)))
        .find(|dir| dir.join(&name).is_file())
        .map(Path::to_path_buf)
}

/// The selected interpreter, else that of a virtual environment near the file, else the system's.
fn interpreter(target: &Target) -> String {
    let near = || python::near(target.file.parent()?, target.root);
    let found = target.python.map(Path::to_path_buf).or_else(near);
    let system = match target.dialect {
        Dialect::Wsl => "python3",
        _ => python::SYSTEM,
    };
    found.map_or_else(|| system.to_owned(), |p| p.display().to_string())
}

/// Where the compiled program goes. Unique per source file, so equal names do not collide.
fn executable(target: &Target) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    target.file.hash(&mut hasher);
    let stem = target
        .file
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    let suffix = match target.dialect {
        Dialect::Wsl => "",
        _ => EXE_SUFFIX,
    };
    target
        .build_dir
        .join(format!("{stem}-{:08x}{suffix}", hasher.finish() as u32))
}

/// Replaces the variables, quoting their values for the shell.
fn expand(template: &str, target: &Target, package: Option<&Path>) -> String {
    let file = target.file;
    let dir = file.parent().unwrap_or(Path::new("/"));
    let show = |p: &Path| p.display().to_string();
    let name = |n: Option<&std::ffi::OsStr>| n.unwrap_or_default().to_string_lossy().into_owned();
    let plain_dir = show(dir);
    let slashed = format!(
        "{}{MAIN_SEPARATOR}",
        plain_dir.trim_end_matches(is_separator)
    );
    // Longer names come first, because some are prefixes of others.
    let variables = [
        ("$dirWithoutTrailingSlash", plain_dir),
        ("$fileNameWithoutExt", name(file.file_stem())),
        ("$fullFileName", show(file)),
        ("$workspaceRoot", show(target.root.unwrap_or(dir))),
        ("$fileName", name(file.file_name())),
        ("$package", show(package.unwrap_or(dir))),
        ("$python", interpreter(target)),
        ("$exe", show(&executable(target))),
        ("$dir", slashed),
    ];
    target.dialect.fill(template, &variables)
}

#[cfg(test)]
mod tests {
    use super::super::lang::by_id;
    use super::super::platform::VENV_PYTHON;
    use super::*;

    #[cfg(unix)]
    fn run(id: &str, file: &str, custom: &[(&str, &str)]) -> Option<String> {
        let custom = custom
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let target = Target {
            file: Path::new(file),
            root: Some(Path::new("/w")),
            build_dir: Path::new("/cache"),
            python: None,
            dialect: Dialect::Posix,
        };
        command(by_id(id), &custom, &target)
    }

    #[cfg(unix)]
    #[test]
    fn default_commands() {
        assert_eq!(
            run("python", "/w/a.py", &[]).unwrap(),
            "cd /w/ && python3 -u a.py"
        );
        let cpp = run("cpp", "/w/my app/a b.cpp", &[]).unwrap();
        assert!(cpp.starts_with("cd '/w/my app/' && g++ "), "{cpp}");
        assert!(cpp.contains("'a b.cpp' -o '/cache/a b-"), "{cpp}");
        assert_eq!(run("markdown", "/w/a.md", &[]), None);
    }

    #[cfg(windows)]
    #[test]
    fn default_commands() {
        let run = |id: &str, file: &str, dialect| {
            let target = Target {
                file: Path::new(file),
                root: None,
                build_dir: Path::new(r"C:\Users\me\run"),
                python: None,
                dialect,
            };
            command(by_id(id), &BTreeMap::new(), &target).unwrap()
        };
        let python = |dialect| run("python", r"C:\my app\a.py", dialect);
        assert_eq!(
            python(Dialect::PowerShell),
            r#"cd "C:\my app\"; if ($?) { python -u a.py }"#
        );
        assert_eq!(
            python(Dialect::Cmd),
            r#"cd /d "C:\my app\" && python -u a.py"#
        );
        let cpp = run("cpp", r"C:\x\a.cpp", Dialect::PowerShell);
        assert!(
            cpp.starts_with(r"cd C:\x\; if ($?) { g++ ")
                && cpp.contains(r"-o C:\Users\me\run\a-")
                && cpp.ends_with(".exe } }"),
            "{cpp}"
        );
        assert!(run("bat", r"C:\a.bat", Dialect::PowerShell).contains("cmd.exe /c a.bat"));
        assert!(run("bat", r"C:\a.bat", Dialect::Posix).contains("cmd.exe //c a.bat"));
        assert_eq!(
            run("python", r"C:\x\a.py", Dialect::Wsl),
            "cd /mnt/c/x/ && python3 -u a.py"
        );
        assert!(run("powershell", r"C:\a.ps1", Dialect::Cmd).contains("powershell.exe -Exec"));
    }

    #[test]
    fn default_commands_belong_to_languages() {
        for (id, _) in DEFAULTS.iter().chain(ON_WINDOWS) {
            assert_eq!(by_id(id).id, *id, "known language");
        }
    }

    #[cfg(unix)]
    #[test]
    fn custom_commands_and_quoting() {
        let one = |template| run("cpp", "/w/it's/x$y.cpp", &[("cpp", template)]).unwrap();
        assert_eq!(one("$dir$fileNameWithoutExt"), r"'/w/it'\''s/''x$y'");
        assert_eq!(one("\"$dir$fileName\""), r#""/w/it's/x\$y.cpp""#);
        assert_eq!(one("echo $HOME $workspaceRoot"), "echo $HOME /w");
        assert_eq!(one("echo $directory"), "echo $directory");
        assert_eq!(run("cpp", "/w/a.cpp", &[("cpp", "")]), None);
        assert_eq!(
            run("c", "/w/-x.c", &[("c", "cc $fileName")]).unwrap(),
            "cc ./-x.c"
        );
    }

    #[test]
    fn projects_are_recognised() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        let python = root.join(".venv").join(VENV_PYTHON);
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        std::fs::write(&python, "").unwrap();
        let run = |id, name: &str| {
            let file = root.join(name);
            let target = Target {
                file: &file,
                root: Some(root),
                build_dir: Path::new("/c"),
                python: None,
                dialect: Dialect::Posix,
            };
            command(by_id(id), &BTreeMap::new(), &target).unwrap()
        };
        assert!(run("rust", "src/main.rs").ends_with("&& cargo run"));
        let line = run("python", "src/a.py");
        assert!(line.contains(VENV_PYTHON) && line.ends_with(" -u a.py"));
    }

    /// Runs the real toolchains through real shells, with a path that needs all kinds of quotes.
    #[cfg(unix)]
    #[test]
    fn commands_work_in_a_shell() {
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("it's $a \"dir\" [x]");
        std::fs::create_dir_all(&folder).unwrap();
        let has = |tool: &str| Command::new(tool).arg("--version").output().is_ok();
        // The tests of a computer without PowerShell can be pointed to one.
        let powershell = std::env::var("DELTA_TEST_PWSH").unwrap_or_else(|_| "pwsh".to_owned());
        let shells = [
            ("sh", "-c", Dialect::Posix),
            (powershell.as_str(), "-Command", Dialect::PowerShell),
        ];
        for (id, tool, name, source) in [
            ("python", "python3", "a b.py", "print(6 * 7)"),
            (
                "cpp",
                "g++",
                "a b.cpp",
                "#include <iostream>\nint main() { std::cout << 6 * 7 << '\\n'; }",
            ),
            (
                "c",
                "gcc",
                "c.c",
                "#include <stdio.h>\nint main(void) { printf(\"%d\\n\", 6 * 7); }",
            ),
        ] {
            let file = folder.join(name);
            std::fs::write(&file, source).unwrap();
            for (shell, flag, dialect) in shells {
                if !has(tool) || !has(shell) {
                    continue;
                }
                let target = Target {
                    file: &file,
                    root: None,
                    build_dir: dir.path(),
                    python: None,
                    dialect,
                };
                let line = command(by_id(id), &BTreeMap::new(), &target).unwrap();
                let out = Command::new(shell).args([flag, &line]).output().unwrap();
                let text = String::from_utf8_lossy(&out.stdout);
                assert_eq!(text, "42\n", "{shell}: {line}\n{out:?}");
            }
        }
    }
}
