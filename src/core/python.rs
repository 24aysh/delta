//! Finds Python interpreters and the virtual environments they belong to.
//!
//! Nothing inside of an opened folder is started for that: what there is to know about an
//! environment is read from its files.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf, is_separator};
use std::process::Command;
use std::thread;
use std::time::Duration;

use super::platform::{self, VENV_PYTHON};
use super::shell::Dialect;

/// Names of environments that are used without being selected.
const USUAL: [&str; 3] = [".venv", "venv", "env"];

/// The name of the system's interpreter.
pub const SYSTEM: &str = if cfg!(windows) { "python" } else { "python3" };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Venv,
    Conda,
}

/// A folder with an interpreter and packages of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Environment {
    pub folder: PathBuf,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interpreter {
    pub path: PathBuf,
    /// Such as "3.12.4", or empty if that is not known.
    pub version: String,
    pub environment: Option<Environment>,
}

impl Environment {
    /// The one that an interpreter belongs to.
    pub fn of(python: &Path) -> Option<Self> {
        let folder = python.parent()?;
        // On Windows, Conda puts the interpreter right into the folder of the environment.
        [folder.parent(), Some(folder)]
            .into_iter()
            .flatten()
            .find_map(|dir| {
                let kind = if dir.join("pyvenv.cfg").is_file() {
                    Kind::Venv
                } else if dir.join("conda-meta").is_dir() {
                    Kind::Conda
                } else {
                    return None;
                };
                Some(Self {
                    folder: dir.to_path_buf(),
                    kind,
                })
            })
    }

    pub fn name(&self) -> String {
        let is_base = self.kind == Kind::Conda && self.folder.join("envs").is_dir();
        match self.folder.file_name() {
            Some(name) if !is_base => name.to_string_lossy().into_owned(),
            _ => "base".to_owned(),
        }
    }

    fn version(&self) -> Option<String> {
        match self.kind {
            Kind::Venv => {
                let text = fs::read_to_string(self.folder.join("pyvenv.cfg")).ok()?;
                text.lines()
                    .filter_map(|line| line.split_once('='))
                    .filter(|(key, _)| matches!(key.trim(), "version" | "version_info"))
                    .find_map(|(_, value)| version_in(value))
            }
            // There is a file for every package.
            Kind::Conda => entries(&self.folder.join("conda-meta")).find_map(|file| {
                let name = file.file_name()?.to_str()?;
                version_in(name.strip_prefix("python-")?.split('-').next()?)
            }),
        }
    }
}

/// The folder that an interpreter is installed in, which Python calls `sys.prefix`.
pub fn prefix(python: &Path) -> Option<PathBuf> {
    if let Some(environment) = Environment::of(python) {
        return Some(environment.folder);
    }
    let folder = python.parent()?;
    let is_inside = folder.ends_with("bin") || folder.ends_with("Scripts");
    let prefix = if is_inside { folder.parent()? } else { folder };
    Some(prefix.to_path_buf())
}

impl Interpreter {
    /// What the files around an interpreter tell about it.
    fn read(path: PathBuf) -> Self {
        let environment = Environment::of(&path);
        let version = match &environment {
            Some(environment) => environment.version(),
            None => version_of_folder(&path),
        };
        Self {
            path,
            version: version.unwrap_or_default(),
            environment,
        }
    }

    /// Like `read`, but asks the interpreter for its version if no file has it. `None` if it is none.
    pub fn ask(path: PathBuf) -> Option<Self> {
        let mut this = Self::read(path);
        if this.version.is_empty() {
            this.version = ask_version(&this.path)?;
        }
        Some(this)
    }

    /// Such as "3.12.4 ('.venv': venv)".
    pub fn label(&self) -> String {
        let environment = self.environment.as_ref().map(|environment| {
            let kind = match environment.kind {
                Kind::Venv => "venv",
                Kind::Conda => "conda",
            };
            format!("('{}': {kind})", environment.name())
        });
        let parts = [Some(self.version.clone()), environment];
        let parts: Vec<String> = parts
            .into_iter()
            .flatten()
            .filter(|p| !p.is_empty())
            .collect();
        parts.join(" ")
    }
}

/// The numbers that a version begins with, if there are at least two.
fn version_in(text: &str) -> Option<String> {
    let is_number = |part: &&str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = text
        .trim()
        .split('.')
        .take(3)
        .take_while(is_number)
        .collect();
    (parts.len() >= 2).then(|| parts.join("."))
}

/// Tools that install several versions name the folders after them, such as `3.12.4` or
/// `cpython-3.12.4-linux-x86_64-gnu`.
fn version_of_folder(python: &Path) -> Option<String> {
    let python = platform::canonicalize(python).ok()?;
    let folder = python.parent()?;
    let mut names = [folder.parent(), Some(folder)]
        .into_iter()
        .flatten()
        .filter_map(|dir| dir.file_name()?.to_str());
    names.find_map(|name| {
        name.split('-')
            .filter_map(version_in)
            // Shorter ones are not exact.
            .find(|version| version.matches('.').count() == 2)
    })
}

fn ask_version(python: &Path) -> Option<String> {
    const PATIENCE: Duration = Duration::from_secs(3);
    let output = platform::output(Command::new(python).arg("--version"), PATIENCE)?;
    version_in(String::from_utf8(output).ok()?.strip_prefix("Python ")?)
}

// ----- looking for interpreters -----------------------------------------------------------------

/// The interpreter of an environment.
pub fn inside(environment: &Path) -> Option<PathBuf> {
    let own = if cfg!(windows) {
        &[VENV_PYTHON, "python.exe"][..]
    } else {
        &[VENV_PYTHON]
    };
    own.iter()
        .map(|python| environment.join(python))
        .find(|python| python.is_file())
}

/// The interpreter of an environment in `dir` or a folder above it, not looking above `root`.
pub fn near(dir: &Path, root: Option<&Path>) -> Option<PathBuf> {
    let root = root.filter(|root| dir.starts_with(root));
    let home = std::env::home_dir();
    let is_inside = |dir: &&Path| match (root, &home) {
        (Some(root), _) => dir.starts_with(root),
        (None, Some(home)) => dir == home || !home.starts_with(dir),
        (None, None) => true,
    };
    dir.ancestors()
        .take_while(is_inside)
        .find_map(|dir| USUAL.iter().find_map(|name| inside(&dir.join(name))))
}

/// The interpreter for files in `dir`: the chosen one, else one near it, else that of the system.
pub fn used(chosen: Option<PathBuf>, dir: &Path, root: Option<&Path>) -> Option<Interpreter> {
    // One that came with the folder is not started without being asked for, also if a setting for
    // all folders leads there.
    if let Some(chosen) = chosen {
        let is_inside = root.is_some_and(|root| chosen.starts_with(root));
        return if is_inside {
            Some(Interpreter::read(chosen))
        } else {
            Interpreter::ask(chosen)
        };
    }
    let near = near(dir, root).map(Interpreter::read);
    near.or_else(|| platform::programs(SYSTEM, Vec::new()).find_map(Interpreter::ask))
}

/// Whether a file or folder decides which environments there are.
pub fn is_of_environment(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default();
    name == "pyvenv.cfg" || USUAL.iter().any(|usual| name == *usual)
}

/// The interpreter that a setting stands for: a path, an environment or the name of a program.
pub fn from_setting(setting: &str, root: Option<&Path>) -> Option<PathBuf> {
    let setting = setting.trim();
    // This is the default in VS Code, where it means the same as nothing.
    if matches!(setting, "" | "python") {
        return None;
    }
    if !setting.contains(is_separator) {
        return platform::programs(setting, Vec::new()).next();
    }
    let home = std::env::home_dir();
    let after = |start: &str, folder: Option<&Path>| {
        let rest = setting.strip_prefix(start)?;
        Some(folder?.join(rest.trim_start_matches(is_separator)))
    };
    let path = after("${workspaceFolder}", root)
        .or_else(|| after("${userHome}", home.as_deref()))
        .or_else(|| after("~", home.as_deref()))
        .unwrap_or_else(|| root.unwrap_or(Path::new("")).join(setting));
    if path.is_dir() {
        inside(&path)
    } else {
        path.is_file().then_some(path)
    }
}

/// The files in a folder, or nothing if it cannot be read.
fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    const MOST: usize = 2000;
    let mut all: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .take(MOST)
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    all.sort();
    all.into_iter()
}

/// Whether two paths lead to the same interpreter with the same packages.
pub fn is_same(a: &Path, b: &Path) -> bool {
    a == b || identity(a) == identity(b)
}

/// The interpreter in an environment is often a link to that of the system, but has other packages.
fn identity(python: &Path) -> PathBuf {
    let real = |path: &Path| platform::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    match Environment::of(python) {
        Some(environment) => real(&environment.folder),
        None => real(python),
    }
}

/// All interpreters that can be found, starting with those of the project. This reads many folders
/// and asks some interpreters for their version, so it takes a moment.
pub fn find(root: Option<&Path>, dir: Option<&Path>) -> Vec<Interpreter> {
    let own: Vec<PathBuf> = dir
        .and_then(|dir| near(dir, root))
        .into_iter()
        .chain(root.into_iter().flat_map(of_project))
        .collect();
    let mut seen = HashSet::new();
    let mut is_new = |python: &PathBuf| seen.insert(identity(python));
    let mut found: Vec<Interpreter> = own
        .into_iter()
        .filter(&mut is_new)
        .map(Interpreter::read)
        .collect();
    let (inside, outside): (Vec<_>, Vec<_>) = of_tools()
        .into_iter()
        .chain(of_system())
        .filter(is_new)
        .partition(|python| root.is_some_and(|root| python.starts_with(root)));
    found.extend(inside.into_iter().map(Interpreter::read));
    let mut others: Vec<Interpreter> = thread::scope(|scope| {
        let asked: Vec<_> = outside
            .into_iter()
            .map(|python| scope.spawn(|| Interpreter::ask(python)))
            .collect();
        let answers = asked.into_iter().filter_map(|thread| thread.join().ok());
        answers.flatten().collect()
    });
    let number = |interpreter: &Interpreter| -> Vec<u32> {
        let parts = interpreter.version.split('.');
        parts.filter_map(|part| part.parse().ok()).collect()
    };
    // Environments first, then the newest.
    others.sort_by(|a, b| {
        (a.environment.is_none().cmp(&b.environment.is_none()))
            .then_with(|| number(b).cmp(&number(a)))
    });
    found.extend(others);
    found
}

/// Environments in a folder and in the folders right below it.
fn of_project(root: &Path) -> Vec<PathBuf> {
    let is_environment = |dir: &Path| {
        // Without this, any folder with a program called python would count.
        let python = inside(dir)?;
        Environment::of(&python).map(|_| python)
    };
    let below = entries(root).filter(|path| path.is_dir());
    below
        .flat_map(|dir| {
            let nested = USUAL.map(|name| dir.join(name));
            [dir].into_iter().chain(nested)
        })
        .filter_map(|dir| is_environment(&dir))
        .collect()
}

/// Environments and interpreters in the folders where the common tools keep them.
fn of_tools() -> Vec<PathBuf> {
    let home = std::env::home_dir().unwrap_or_default();
    let variable = |name: &str| {
        let value = std::env::var_os(name).filter(|value| !value.is_empty())?;
        Some(PathBuf::from(value))
    };
    let shared = home.join(".local").join("share");
    // Folders whose subfolders are environments or installations.
    let mut parents: Vec<PathBuf> = [
        ".virtualenvs",
        ".venvs",
        ".pyenv/versions",
        ".pyenv/pyenv-win/versions",
        ".conda/envs",
    ]
    .map(|dir| home.join(platform::native(dir)))
    .into();
    parents.extend(variable("WORKON_HOME"));
    parents.extend(variable("PYENV_ROOT").map(|dir| dir.join("versions")));
    parents.push(shared.join("virtualenvs"));
    for data in dirs::data_dir().into_iter().chain([shared]) {
        parents.push(data.join("uv").join("python"));
    }
    if let Some(poetry) = dirs::cache_dir().map(|dir| dir.join("pypoetry")) {
        parents.push(poetry.join("virtualenvs"));
        parents.push(poetry.join("Cache").join("virtualenvs"));
    }

    // Conda writes down all environments that it creates, wherever they are.
    let list = fs::read_to_string(home.join(".conda").join("environments.txt"));
    let mut folders: Vec<PathBuf> = list
        .unwrap_or_default()
        .lines()
        .map(PathBuf::from)
        .collect();
    let names = ["miniforge3", "miniconda3", "anaconda3", "mambaforge"];
    let mut bases: Vec<PathBuf> = [home, PathBuf::from("/opt")]
        .iter()
        .flat_map(|dir| names.map(|name| dir.join(name)))
        .collect();
    let program = variable("CONDA_EXE");
    bases.extend(program.and_then(|conda| Some(conda.parent()?.parent()?.to_path_buf())));
    for base in bases {
        parents.push(base.join("envs"));
        folders.push(base);
    }

    folders.extend(parents.iter().flat_map(|dir| entries(dir)));
    folders.iter().filter_map(|dir| inside(dir)).collect()
}

/// Interpreters in the `PATH`, and where the installer for Windows puts them.
fn of_system() -> Vec<PathBuf> {
    const NEWEST: u32 = 25;
    let names = ["python3".to_owned(), "python".to_owned()]
        .into_iter()
        .chain((6..=NEWEST).rev().map(|minor| format!("python3.{minor}")));
    let names: Vec<String> = if cfg!(windows) {
        names.take(2).collect()
    } else {
        names.collect()
    };
    // Those of pyenv are scripts that start one of the interpreters that are listed anyway.
    let is_good = |python: &PathBuf| {
        python.is_absolute() && !python.components().any(|c| c.as_os_str() == "shims")
    };
    let mut found: Vec<PathBuf> = names
        .iter()
        .flat_map(|name| platform::programs(name, Vec::new()))
        .filter(is_good)
        .collect();
    if cfg!(windows) {
        let folders = [
            ("LOCALAPPDATA", r"Programs\Python"),
            ("ProgramFiles", ""),
            ("SystemDrive", r"\"),
        ];
        for (variable, dir) in folders {
            let Some(parent) = std::env::var_os(variable) else {
                continue;
            };
            let is_python = |dir: &PathBuf| {
                let name = dir.file_name().unwrap_or_default().to_string_lossy();
                name.starts_with("Python3")
            };
            let installed = entries(&PathBuf::from(parent).join(dir)).filter(is_python);
            found.extend(installed.filter_map(|dir| inside(&dir)));
        }
    }
    found
}

// ----- terminals --------------------------------------------------------------------------------

/// How a new terminal gets to use an environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Activation {
    /// A command for the shell. Unlike variables, it has the last word after the configuration of
    /// the shell, which often changes the `PATH`.
    Command(String),
    /// Variables to start the shell with. By default, PowerShell refuses to run scripts.
    Variables(Vec<(String, String)>),
}

/// `shell` is the name of the program, without its folder and extension.
pub fn activation(python: &Path, shell: &str) -> Option<Activation> {
    // The environment has programs for Windows, which Linux starts without its help.
    if Dialect::of(shell) == Dialect::Wsl {
        return None;
    }
    let environment = Environment::of(python)?;
    let quoted = |template: &str, values: &[(&'static str, String)]| {
        Some(Activation::Command(Dialect::Posix.fill(template, values)))
    };
    let show = |path: &Path| path.display().to_string();
    let script = |name: &str| {
        let script = match environment.kind {
            Kind::Venv => python.with_file_name(name),
            Kind::Conda => conda_base(&environment.folder)?.join("bin").join(name),
        };
        script.is_file().then(|| ("$script", show(&script)))
    };
    let command = match (environment.kind, shell) {
        (Kind::Venv, "zsh" | "bash") => {
            script("activate").and_then(|s| quoted("source $script", &[s]))
        }
        (Kind::Venv, "sh" | "dash" | "ksh") => {
            script("activate").and_then(|s| quoted(". $script", &[s]))
        }
        (Kind::Venv, "fish") => {
            script("activate.fish").and_then(|s| quoted("source $script", &[s]))
        }
        (Kind::Conda, "zsh" | "bash") => script("activate").and_then(|s| {
            let folder = ("$folder", show(&environment.folder));
            quoted("source $script $folder", &[s, folder])
        }),
        _ => None,
    };
    command.or_else(|| variables(&environment, shell).map(Activation::Variables))
}

/// The installation of Conda that an environment belongs to.
fn conda_base(environment: &Path) -> Option<PathBuf> {
    let above = environment
        .parent()
        .filter(|dir| dir.ends_with("envs"))
        .and_then(Path::parent);
    [Some(environment), above]
        .into_iter()
        .flatten()
        .find(|dir| dir.join("condabin").is_dir())
        .map(Path::to_path_buf)
}

/// What activating an environment changes.
fn variables(environment: &Environment, shell: &str) -> Option<Vec<(String, String)>> {
    let folder = &environment.folder;
    let programs = match (environment.kind, cfg!(windows)) {
        (Kind::Venv, true) => vec![folder.join("Scripts")],
        (Kind::Conda, true) => [
            "",
            r"Library\mingw-w64\bin",
            r"Library\usr\bin",
            r"Library\bin",
            "Scripts",
            "bin",
        ]
        .map(|dir| folder.join(dir))
        .into(),
        (_, false) => vec![folder.join("bin")],
    };
    let before = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(programs.into_iter().chain(std::env::split_paths(&before)));
    let path = path.ok()?.into_string().ok()?;
    let (name, own) = (environment.name(), folder.to_str()?.to_owned());
    let mut all = match environment.kind {
        Kind::Venv => vec![("VIRTUAL_ENV", own), ("VIRTUAL_ENV_PROMPT", name.clone())],
        Kind::Conda => vec![("CONDA_PREFIX", own), ("CONDA_DEFAULT_ENV", name.clone())],
    };
    all.push(("PATH", path));
    if shell == "cmd" {
        all.push(("PROMPT", format!("({name}) $P$G")));
    }
    let owned = all
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value));
    Some(owned.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        platform::make_executable(path).unwrap();
    }

    /// An environment as `python -m venv` creates it, as far as it matters here.
    fn venv(folder: &Path, config: &str) -> PathBuf {
        let python = folder.join(VENV_PYTHON);
        write(&python, "");
        write(&folder.join("pyvenv.cfg"), config);
        for script in ["activate", "activate.fish"] {
            write(&python.with_file_name(script), "");
        }
        python
    }

    #[test]
    fn versions_are_read() {
        for (text, version) in [
            (" 3.12.4", Some("3.12.4")),
            ("3.12.4.final.0", Some("3.12.4")),
            ("3.12", Some("3.12")),
            ("3.14.0rc1", Some("3.14")),
            ("3", None),
            ("x86_64", None),
            ("", None),
        ] {
            assert_eq!(version_in(text).as_deref(), version, "{text}");
        }
    }

    #[test]
    fn environments_describe_themselves() {
        let dir = tempfile::tempdir().unwrap();
        let top = platform::canonicalize(dir.path()).unwrap();
        let label = |python: PathBuf| Interpreter::read(python).label();

        let python = venv(&top.join(".venv"), "home = /usr/bin\nversion = 3.12.4\n");
        assert_eq!(label(python), "3.12.4 ('.venv': venv)");
        let python = venv(
            &top.join("uv"),
            "uv = 0.9.1\nversion_info = 3.13.1.final.0\n",
        );
        assert_eq!(label(python), "3.13.1 ('uv': venv)");
        let python = venv(&top.join("old"), "home = /usr/bin");
        assert_eq!(label(python), "('old': venv)");

        let base = top.join("conda");
        write(&base.join(VENV_PYTHON), "");
        write(
            &base.join("conda-meta/python-3.11.9-h95_0_cpython.json"),
            "",
        );
        write(&base.join("conda-meta/python-dateutil-2.9.0-py.json"), "");
        fs::create_dir_all(base.join("envs/science/conda-meta")).unwrap();
        write(&base.join("envs/science").join(VENV_PYTHON), "");
        assert_eq!(label(base.join(VENV_PYTHON)), "3.11.9 ('base': conda)");
        let science = base.join("envs/science").join(VENV_PYTHON);
        assert_eq!(label(science), "('science': conda)");

        let python = top
            .join("cpython-3.12.13-linux-x86_64-gnu")
            .join(VENV_PYTHON);
        write(&python, "");
        assert_eq!(label(python.clone()), "3.12.13");
        assert_eq!(
            prefix(&python).unwrap(),
            python.parent().unwrap().parent().unwrap()
        );
        assert_eq!(prefix(&top.join("python.exe")).as_ref(), Some(&top));
    }

    #[test]
    fn projects_have_environments() {
        let dir = tempfile::tempdir().unwrap();
        let top = &platform::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(top.join("api/src")).unwrap();
        assert_eq!(near(&top.join("api/src"), Some(top)), None);

        let config = "version = 3.12.4";
        let own = venv(&top.join(".venv"), config);
        let api = venv(&top.join("api/venv"), config);
        let named = venv(&top.join("tools"), config);
        // Neither is an environment.
        write(&top.join("scripts").join(VENV_PYTHON), "");
        write(&top.join("web/index.html"), "");

        assert_eq!(near(top, Some(top)).as_ref(), Some(&own));
        assert_eq!(near(&top.join("api/src"), Some(top)).as_ref(), Some(&api));
        assert_eq!(near(&top.join("web"), Some(&top.join("web"))), None);

        let found = find(Some(top), Some(&top.join("api/src")));
        let paths: Vec<&PathBuf> = found.iter().map(|i| &i.path).collect();
        assert_eq!(paths[..3], [&api, &own, &named]);
        assert!(paths[3..].iter().all(|path| !path.starts_with(top)));
    }

    #[test]
    fn settings_name_interpreters() {
        let dir = tempfile::tempdir().unwrap();
        let top = &platform::canonicalize(dir.path()).unwrap();
        let python = venv(&top.join("my env"), "version = 3.12.4");
        let own = Some(python.clone());
        for setting in [
            python.to_str().unwrap(),
            top.join("my env").to_str().unwrap(),
            "${workspaceFolder}/my env",
            "./my env",
        ] {
            let found = from_setting(setting, Some(top));
            assert!(found.is_some_and(|p| is_same(&p, &python)), "{setting}");
        }
        assert_eq!(from_setting("${workspaceFolder}/missing", Some(top)), None);
        for nothing in ["", "python", "no-such-program"] {
            assert_eq!(from_setting(nothing, Some(top)), None, "{nothing}");
        }
        assert_eq!(inside(&top.join("my env")), own);
    }

    #[cfg(unix)]
    #[test]
    fn interpreters_tell_their_version() {
        let dir = tempfile::tempdir().unwrap();
        let ask = |name: &str, script: &str| {
            let path = dir.path().join(name);
            write(&path, &format!("#!/bin/sh\n{script}\n"));
            Interpreter::ask(path).map(|i| i.label())
        };
        let good = ask("a", "[ \"$1\" = --version ] && echo Python 3.9.18");
        assert_eq!(good.as_deref(), Some("3.9.18"));
        assert_eq!(ask("b", "echo Something else"), None);
        assert_eq!(ask("c", "exit 1"), None);
        assert_eq!(Interpreter::ask(dir.path().join("missing")), None);
    }

    #[test]
    fn links_to_the_same_interpreter_are_shown_once() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        let (a, b) = (top.join("a"), top.join("b"));
        let config = "version = 3.12.4";
        let (a, b) = (venv(&a, config), venv(&b, config));
        assert!(!is_same(&a, &b) && is_same(&a, &a.with_file_name("python3")));
    }

    #[test]
    fn terminals_use_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        let top = platform::canonicalize(dir.path()).unwrap();
        let python = venv(&top.join("my env"), "version = 3.12.4");
        let script = |name: &str| python.with_file_name(name).display().to_string();
        let command = |shell: &str| match activation(&python, shell) {
            Some(Activation::Command(command)) => command,
            other => panic!("{shell}: {other:?}"),
        };
        assert_eq!(command("zsh"), format!("source '{}'", script("activate")));
        assert_eq!(command("dash"), format!(". '{}'", script("activate")));
        assert_eq!(
            command("fish"),
            format!("source '{}'", script("activate.fish"))
        );

        let Some(Activation::Variables(all)) = activation(&python, "cmd") else {
            panic!("a script for cmd");
        };
        let value = |name: &str| all.iter().find(|(n, _)| n == name).unwrap().1.clone();
        let path = std::env::split_paths(&value("PATH")).next().unwrap();
        assert_eq!(path, python.parent().unwrap());
        assert_eq!(value("VIRTUAL_ENV"), top.join("my env").to_str().unwrap());
        assert_eq!(value("PROMPT"), "(my env) $P$G");

        assert_eq!(activation(&python, "wsl"), None);

        // The interpreter of the system needs nothing.
        write(&top.join("usr").join(VENV_PYTHON), "");
        assert_eq!(activation(&top.join("usr").join(VENV_PYTHON), "zsh"), None);
    }

    #[test]
    fn conda_activates_its_environments() {
        let dir = tempfile::tempdir().unwrap();
        let base = platform::canonicalize(dir.path()).unwrap().join("conda");
        let folder = base.join("envs").join("science");
        let python = folder.join(VENV_PYTHON);
        write(&python, "");
        fs::create_dir_all(folder.join("conda-meta")).unwrap();
        let variables = |shell: &str| match activation(&python, shell) {
            Some(Activation::Variables(all)) => all,
            other => panic!("{shell}: {other:?}"),
        };
        let own =
            |(name, value): &(String, String)| name == "CONDA_PREFIX" && Path::new(value) == folder;
        assert!(variables("fish").iter().any(own) && variables("zsh").iter().any(own));

        fs::create_dir_all(base.join("condabin")).unwrap();
        let script = base.join("bin").join("activate");
        write(&script, "");
        let Some(Activation::Command(command)) = activation(&python, "zsh") else {
            panic!("no command");
        };
        assert!(command.starts_with("source ") && command.contains("activate"));
        assert!(command.trim_end_matches('\'').ends_with("science"));
    }

    #[cfg(unix)]
    #[test]
    fn an_interpreter_in_the_open_folder_is_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let python = dir.path().join("env").join("bin").join("python");
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        let ran = dir.path().join("ran");
        let script = format!("#!/bin/sh\ntouch '{}'\necho Python 3.9.1\n", ran.display());
        std::fs::write(&python, script).unwrap();
        platform::make_executable(&python).unwrap();
        let chosen = from_setting("${workspaceFolder}/env/bin/python", Some(dir.path()));
        assert_eq!(chosen.as_ref(), Some(&python));
        let found = used(chosen.clone(), dir.path(), Some(dir.path())).unwrap();
        assert_eq!((found.version.as_str(), ran.exists()), ("", false));
        assert_eq!(used(chosen, dir.path(), None).unwrap().version, "3.9.1");
    }
}
