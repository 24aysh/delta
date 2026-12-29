//! The language servers that Delta knows: where they are, how to start them and what to tell them.

use std::env::consts::EXE_SUFFIX;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::client::{Launch, merge};
use super::protocol::uri;
use crate::core::platform::{self, is_executable};
use crate::core::python;

/// Lets Node.js servers that only talk to a parent Node.js process use plain pipes.
const IPC_SHIM: &str = include_str!("ipc.js");
/// Loose Rust files that are loaded at most, as each becomes a crate of its own.
const MAX_LOOSE: usize = 20;

pub struct Spec {
    pub id: &'static str,
    pub name: &'static str,
    /// Extensions that bring the server or ask for it, in lower case.
    pub extensions: &'static [&'static str],
    /// Ids of [`crate::core::lang`].
    pub languages: &'static [&'static str],
    /// The npm package to unpack into `server` in the extension's folder, if the extension comes
    /// without a server. There is one for each system, see [`Spec::npm_package`].
    npm: Option<&'static str>,
    /// Places in the extension where the server can be. Windows adds `.exe` to native ones.
    bundled: &'static [&'static str],
    runs: Runs,
    /// Arguments for the server of the extension.
    args: &'static [&'static str],
    /// The program to look for if there is none in the extension, with its arguments.
    system: (&'static str, &'static [&'static str]),
    /// Files at the top of a project.
    markers: &'static [&'static str],
    /// Takes the folder of the extension.
    options: fn(Option<&Path>) -> Value,
    settings: fn() -> Value,
    adapt: fn(&mut Launch, &Path),
    /// Wants to know the Python interpreter.
    pub uses_python: bool,
    /// How to get the server.
    help: &'static str,
}

/// What it takes to run the server of an extension.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Runs {
    Natively,
    InNode,
    /// In Node.js, with [`IPC_SHIM`].
    InNodeIpc,
}

impl Spec {
    /// The npm package that has the server for this computer.
    pub fn npm_package(&self) -> Option<String> {
        Some(format!("{}-{}", self.npm?, platform::PACKAGES))
    }
}

const BASE: Spec = Spec {
    id: "",
    name: "",
    extensions: &[],
    languages: &[],
    npm: None,
    bundled: &[],
    runs: Runs::Natively,
    args: &[],
    system: ("", &[]),
    markers: &[],
    options: |_| Value::Null,
    settings: || json!({}),
    adapt: |_, _| {},
    uses_python: false,
    help: "",
};

pub static SPECS: &[Spec] = &[
    Spec {
        id: "rust-analyzer",
        name: "rust-analyzer",
        extensions: &["rust-lang.rust-analyzer"],
        languages: &["rust"],
        bundled: &["server/rust-analyzer"],
        system: ("rust-analyzer", &[]),
        markers: &["Cargo.toml", "rust-project.json"],
        settings: || {
            json!({ "rust-analyzer": {
                // Would analyze all dependencies right away, which takes a lot of memory.
                "cachePriming": {"enable": false},
                "checkOnSave": true,
                "procMacro": {"processes": 1},
                "notifications": {"cargoTomlNotFound": false},
            }})
        },
        adapt: adapt_rust,
        help: "rust-analyzer is not installed. Install the extension rust-analyzer, or run: \
               rustup component add rust-analyzer",
        ..BASE
    },
    Spec {
        id: "basedpyright",
        name: "BasedPyright",
        extensions: &["detachhead.basedpyright"],
        languages: &["python"],
        bundled: &["dist/server.js"],
        runs: Runs::InNode,
        args: &["--stdio"],
        system: ("basedpyright-langserver", &["--stdio"]),
        markers: PYTHON,
        settings: || {
            json!({ "basedpyright": {"analysis": {
                "diagnosticMode": "openFilesOnly",
                // By default it complains about everything without a type.
                "typeCheckingMode": "standard",
            }}})
        },
        uses_python: true,
        help: "BasedPyright is not installed. Install the extension BasedPyright.",
        ..BASE
    },
    Spec {
        id: "pyright",
        name: "Pyright",
        extensions: &["ms-pyright.pyright"],
        languages: &["python"],
        bundled: &["dist/server.js"],
        runs: Runs::InNode,
        args: &["--stdio"],
        system: ("pyright-langserver", &["--stdio"]),
        markers: PYTHON,
        settings: || json!({ "python": {"analysis": {"diagnosticMode": "openFilesOnly"}} }),
        uses_python: true,
        help: "Pyright is not installed. Install the extension Pyright, or run: \
               sudo pacman -S pyright",
        ..BASE
    },
    Spec {
        id: "ruff",
        name: "Ruff",
        extensions: &["charliermarsh.ruff"],
        languages: &["python"],
        bundled: &["bundled/libs/bin/ruff"],
        args: &["server"],
        system: ("ruff", &["server"]),
        markers: PYTHON,
        help: "Ruff is not installed. Install the extension Ruff, or run: sudo pacman -S ruff",
        ..BASE
    },
    Spec {
        id: "ty",
        name: "ty",
        extensions: &["astral-sh.ty"],
        languages: &["python"],
        bundled: &["bundled/libs/bin/ty"],
        args: &["server"],
        system: ("ty", &["server"]),
        markers: PYTHON,
        uses_python: true,
        help: "ty is not installed. Install the extension ty, or run: sudo pacman -S ty",
        ..BASE
    },
    Spec {
        id: "clangd",
        name: "clangd",
        extensions: &["llvm-vs-code-extensions.vscode-clangd"],
        languages: &["c", "cpp", "objective-c"],
        system: ("clangd", &[]),
        markers: &["compile_commands.json", "compile_flags.txt", ".clangd"],
        adapt: adapt_clang,
        help: "clangd is not installed. Get it with: sudo pacman -S clang",
        ..BASE
    },
    Spec {
        id: "lua",
        name: "Lua",
        extensions: &["sumneko.lua"],
        languages: &["lua"],
        bundled: &["server/bin/lua-language-server"],
        system: ("lua-language-server", &[]),
        markers: &[".luarc.json", ".luarc.jsonc"],
        settings: || {
            json!({ "Lua": {
                "telemetry": {"enable": false},
                // Would ask whether to set up a library whenever a file looks like it uses one.
                "workspace": {"checkThirdParty": false},
            }})
        },
        help: "The Lua language server is not installed. Install the extension Lua, or run: \
               sudo pacman -S lua-language-server",
        ..BASE
    },
    Spec {
        id: "css",
        name: "CSS",
        extensions: &["vscode.css-language-features"],
        languages: &["css", "scss", "less"],
        bundled: &["server/dist/node/cssServerMain.js"],
        runs: Runs::InNode,
        args: &["--stdio"],
        system: ("vscode-css-language-server", &["--stdio"]),
        options: |_| json!({ "provideFormatter": true }),
        settings: || json!({ "css": {"validate": true}, "scss": {"validate": true}, "less": {"validate": true} }),
        help: "The CSS language server is not installed. Install the extension CSS Language \
               Features, or run: sudo pacman -S vscode-css-languageserver",
        ..BASE
    },
    Spec {
        id: "html",
        name: "HTML",
        extensions: &["vscode.html-language-features"],
        languages: &["html"],
        bundled: &["server/dist/node/htmlServerMain.js"],
        runs: Runs::InNode,
        args: &["--stdio"],
        system: ("vscode-html-language-server", &["--stdio"]),
        options: |_| json!({ "provideFormatter": true }),
        // It fails to check pages with styles in them if there are no settings for CSS.
        settings: || json!({ "html": {}, "css": {"lint": {}}, "javascript": {} }),
        help: "The HTML language server is not installed. Install the extension HTML Language \
               Features, or run: sudo pacman -S vscode-html-languageserver",
        ..BASE
    },
    Spec {
        id: "json",
        name: "JSON",
        extensions: &["vscode.json-language-features"],
        languages: &["json", "jsonc"],
        bundled: &["server/dist/node/jsonServerMain.js"],
        runs: Runs::InNode,
        args: &["--stdio"],
        system: ("vscode-json-language-server", &["--stdio"]),
        options: |_| json!({ "provideFormatter": true }),
        settings: || json!({ "json": {"validate": {"enable": true}, "format": {"enable": true}} }),
        help: "The JSON language server is not installed. Install the extension JSON Language \
               Features, or run: sudo pacman -S vscode-json-languageserver",
        ..BASE
    },
    Spec {
        id: "yaml",
        name: "YAML",
        extensions: &["redhat.vscode-yaml"],
        languages: &["yaml"],
        bundled: &["dist/languageserver.js"],
        runs: Runs::InNode,
        args: &["--stdio"],
        system: ("yaml-language-server", &["--stdio"]),
        // The bundled server does not start without its translations.
        options: |extension| match extension {
            Some(dir) => json!({ "l10nPath": dir.join("dist/l10n").to_string_lossy() }),
            None => Value::Null,
        },
        settings: || {
            json!({
                "yaml": {"validate": true, "hover": true, "completion": true, "format": {"enable": true}},
                "redhat": {"telemetry": {"enabled": false}},
            })
        },
        help: "The YAML language server is not installed. Install the extension YAML, or run: \
               sudo pacman -S yaml-language-server",
        ..BASE
    },
    Spec {
        id: "bash",
        name: "Bash",
        extensions: &["mads-hartmann.bash-ide-vscode"],
        languages: &["shellscript"],
        bundled: &["node_modules/bash-language-server/out/cli.js"],
        runs: Runs::InNode,
        args: &["start"],
        system: ("bash-language-server", &["start"]),
        settings: || json!({ "bashIde": {} }),
        help: "The Bash language server is not installed. Install the extension Bash IDE, or run: \
               sudo pacman -S bash-language-server",
        ..BASE
    },
    Spec {
        id: "toml",
        name: "TOML",
        extensions: &["tamasfe.even-better-toml"],
        languages: &["toml"],
        bundled: &["dist/server.js"],
        runs: Runs::InNodeIpc,
        system: ("taplo", &["lsp", "stdio"]),
        help: "The TOML language server is not installed. Install the extension Even Better TOML, \
               or run: sudo pacman -S taplo-cli",
        ..BASE
    },
    Spec {
        id: "typescript",
        name: "TypeScript",
        extensions: &["vscode.typescript-language-features"],
        languages: &[
            "typescript",
            "typescriptreact",
            "javascript",
            "javascriptreact",
        ],
        npm: Some("@typescript/typescript"),
        bundled: &["server/lib/tsc", "server/package/lib/tsc"],
        args: &["--lsp", "--stdio"],
        system: ("tsc", &["--lsp", "--stdio"]),
        markers: &["tsconfig.json", "jsconfig.json", "package.json"],
        // Would send the names of a project's dependencies to the npm registry.
        settings: || json!({ "js/ts": {"tsserver": {"automaticTypeAcquisition": {"enabled": false}}} }),
        help: "The TypeScript language server is not installed. Reinstall the extension \
               TypeScript Language Features, which downloads it.",
        ..BASE
    },
    Spec {
        id: "gopls",
        name: "gopls",
        extensions: &["golang.go"],
        languages: &["go"],
        system: ("gopls", &[]),
        markers: &["go.work", "go.mod"],
        help: "gopls, the Go language server, is not installed. Get it with: \
               sudo pacman -S go gopls",
        ..BASE
    },
    Spec {
        id: "zls",
        name: "zls",
        extensions: &["ziglang.vscode-zig"],
        languages: &["zig"],
        system: ("zls", &[]),
        markers: &["build.zig", "zls.json"],
        help: "zls, the Zig language server, is not installed. Get it with: \
               sudo pacman -S zig zls",
        ..BASE
    },
];

const PYTHON: &[&str] = &[
    "pyproject.toml",
    "pyrightconfig.json",
    "ty.toml",
    "ruff.toml",
    ".ruff.toml",
    "setup.py",
    "setup.cfg",
    "requirements.txt",
];

/// The server for an extension; `id` is in lower case.
pub fn for_extension(id: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|spec| spec.extensions.contains(&id))
}

pub fn for_language(lang: &str) -> impl Iterator<Item = &'static Spec> {
    SPECS
        .iter()
        .filter(move |spec| spec.languages.contains(&lang))
}

/// Finds the server: the user's own `command`, the one in the folder of the extension, or one that
/// is installed on the system. An error says what is missing and how to get it.
pub fn launch(
    spec: &Spec,
    extension: Option<&Path>,
    command: Option<&[String]>,
) -> Result<Launch, String> {
    let bundled = extension.and_then(|dir| {
        let suffix = match spec.runs {
            Runs::Natively => EXE_SUFFIX,
            Runs::InNode | Runs::InNodeIpc => "",
        };
        spec.bundled
            .iter()
            .map(|file| dir.join(platform::native(&format!("{file}{suffix}"))))
            .find(|file| file.is_file())
    });
    let (program, args) = match (command, bundled) {
        (Some([program, args @ ..]), _) => {
            let found = programs(program).next().ok_or_else(|| {
                format!(
                    "There is no program {program}. Check the command that is set for {}.",
                    spec.name
                )
            })?;
            (found, args.iter().map(OsString::from).collect())
        }
        (_, Some(server)) => match run_bundled(spec, server) {
            Ok(found) => found,
            Err(problem) => on_system(spec).ok_or(problem)?,
        },
        (_, None) => on_system(spec).ok_or_else(|| for_this_system(spec.help))?,
    };
    Ok(Launch {
        name: spec.name.to_owned(),
        program,
        args,
        env: Vec::new(),
        options: (spec.options)(extension),
        settings: (spec.settings)(),
    })
}

/// The program that the server of an extension needs, if this computer does not have it.
pub fn missing_program(spec: &Spec) -> Option<&'static str> {
    let (program, name) = match spec.runs {
        Runs::InNode | Runs::InNodeIpc => ("node", "Node.js"),
        Runs::Natively if spec.bundled.is_empty() => (spec.system.0, spec.system.0),
        Runs::Natively => return None,
    };
    let is_there = programs(program).next().is_some() || on_system(spec).is_some();
    (!is_there).then_some(name)
}

/// The folder that a server for `file` should work in: the closest project around it, else the
/// workspace, else the folder of the file.
pub fn root(spec: &Spec, file: &Path, workspace: Option<&Path>) -> PathBuf {
    let folder = file.parent().unwrap_or(file);
    let workspace = workspace.filter(|w| file.starts_with(w));
    let home = std::env::home_dir();
    let inside = |dir: &&Path| match workspace {
        Some(workspace) => dir.starts_with(workspace),
        // Stray project files in the home folder do not make it a project.
        None => home.as_ref().is_none_or(|home| !home.starts_with(dir)),
    };
    let projects = || {
        folder
            .ancestors()
            .take_while(inside)
            .filter(|dir| spec.markers.iter().any(|marker| dir.join(marker).is_file()))
    };
    // One server can then do all the packages of a Cargo workspace.
    let found = projects()
        .find(|dir| is_cargo_workspace(dir))
        .or_else(|| projects().next());
    found.or(workspace).unwrap_or(folder).to_path_buf()
}

fn is_cargo_workspace(dir: &Path) -> bool {
    let manifest = fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
    manifest
        .lines()
        .any(|line| line.trim_start().starts_with("[workspace"))
}

// ----- programs ---------------------------------------------------------------------------------

type Program = (PathBuf, Vec<OsString>);

fn run_bundled(spec: &Spec, server: PathBuf) -> Result<Program, String> {
    let mut args = Vec::new();
    let program = if spec.runs == Runs::Natively {
        make_executable(&server).map_err(|e| format!("{} cannot be started: {e}.", spec.name))?;
        server
    } else {
        if spec.runs == Runs::InNodeIpc {
            args.extend(["-e", IPC_SHIM].map(OsString::from));
        }
        args.push(server.into());
        programs("node").next().ok_or_else(|| {
            for_this_system(&format!(
                "{} needs Node.js, which is not installed. Get it with: sudo pacman -S nodejs",
                spec.name
            ))
        })?
    };
    args.extend(spec.args.iter().map(OsString::from));
    Ok((program, args))
}

fn on_system(spec: &Spec) -> Option<Program> {
    let (name, args) = spec.system;
    let program = programs(name).find_map(|program| match spec.id {
        "rust-analyzer" => behind_rustup(program),
        "typescript" => is_new_typescript(&program).then_some(program),
        _ => Some(program),
    })?;
    Some((program, args.iter().map(OsString::from).collect()))
}

/// All programs with a name, or the one with that path.
fn programs(name: &str) -> impl Iterator<Item = PathBuf> + use<> {
    // Often only known to the shell, not to programs that are started from a menu.
    let home = std::env::home_dir().into_iter();
    let mut more: Vec<PathBuf> = home
        .flat_map(|home| [".cargo/bin", ".local/bin", "go/bin"].map(|dir| home.join(dir)))
        .collect();
    if cfg!(windows) {
        // Where npm and the installers of LLVM and Node.js put programs.
        let folders = [
            ("APPDATA", "npm"),
            ("ProgramFiles", r"LLVM\bin"),
            ("ProgramFiles", "nodejs"),
        ];
        let folder = |(variable, dir)| Some(PathBuf::from(std::env::var_os(variable)?).join(dir));
        more.extend(folders.into_iter().filter_map(folder));
    }
    platform::programs(name, more)
}

/// Archives of extensions do not always say which files are programs.
fn make_executable(file: &Path) -> io::Result<()> {
    if is_executable(file) {
        return Ok(());
    }
    platform::make_executable(file)
}

/// The texts name the packages of Arch Linux.
fn for_this_system(help: &str) -> String {
    if cfg!(windows) {
        for_windows(help)
    } else {
        help.to_owned()
    }
}

fn for_windows(help: &str) -> String {
    let installed_by = [
        ("sudo pacman -S clang", "winget install LLVM.LLVM"),
        ("sudo pacman -S nodejs", "winget install OpenJS.NodeJS.LTS"),
        ("sudo pacman -S ruff", "winget install astral-sh.ruff"),
        ("sudo pacman -S ty", "winget install astral-sh.ty"),
        ("sudo pacman -S pyright", "npm install -g pyright"),
        (
            "sudo pacman -S lua-language-server",
            "winget install LuaLS.lua-language-server",
        ),
        (
            "sudo pacman -S vscode-css-languageserver",
            "npm install -g vscode-langservers-extracted",
        ),
        (
            "sudo pacman -S vscode-html-languageserver",
            "npm install -g vscode-langservers-extracted",
        ),
        (
            "sudo pacman -S vscode-json-languageserver",
            "npm install -g vscode-langservers-extracted",
        ),
        (
            "sudo pacman -S yaml-language-server",
            "npm install -g yaml-language-server",
        ),
        (
            "sudo pacman -S bash-language-server",
            "npm install -g bash-language-server",
        ),
        ("sudo pacman -S taplo-cli", "winget install tamasfe.taplo"),
        (
            "sudo pacman -S go gopls",
            "go install golang.org/x/tools/gopls@latest",
        ),
        ("sudo pacman -S zig zls", "winget install zigtools.zls"),
    ];
    let found = installed_by.iter().find(|(arch, _)| help.ends_with(arch));
    match found {
        Some((arch, command)) => help.replace(arch, command),
        None => help.to_owned(),
    }
}

/// Rustup puts a stand-in for rust-analyzer into the path even if the real one is not installed.
/// Returns the real one.
fn behind_rustup(program: PathBuf) -> Option<PathBuf> {
    let target = platform::canonicalize(&program).ok()?;
    // On Windows it is a second name of the same file, which only its size gives away.
    let size = |file: &Path| fs::metadata(file).map(|m| m.len()).ok();
    let rustup = program.with_file_name("rustup.exe");
    let is_same = cfg!(windows) && size(&rustup).is_some_and(|n| size(&program) == Some(n));
    if target.file_stem()? != "rustup" && !is_same {
        return Some(program);
    }
    let home = std::env::var_os("RUSTUP_HOME").map(PathBuf::from);
    let home = home.or_else(|| Some(std::env::home_dir()?.join(".rustup")))?;
    let settings = fs::read_to_string(home.join("settings.toml")).unwrap_or_default();
    let default = settings
        .lines()
        .find_map(|line| line.strip_prefix("default_toolchain = "));
    let tool = home
        .join("toolchains")
        .join(default?.trim().trim_matches('"'))
        .join("bin")
        .join(format!("rust-analyzer{EXE_SUFFIX}"));
    is_executable(&tool).then_some(tool)
}

/// The compiler contains the language server since version 7.
fn is_new_typescript(program: &Path) -> bool {
    let version = || {
        let program = platform::canonicalize(program).ok()?;
        let package = fs::read_to_string(program.parent()?.parent()?.join("package.json")).ok()?;
        let package: Value = serde_json::from_str(&package).ok()?;
        package
            .get("version")?
            .as_str()?
            .split('.')
            .next()?
            .parse::<u32>()
            .ok()
    };
    version().is_some_and(|major| major >= 7)
}

// ----- projects ---------------------------------------------------------------------------------

/// Adds what depends on the folder that the server is going to work in.
pub(super) fn adapt(launch: &mut Launch, root: &Path) {
    if let Some(spec) = SPECS.iter().find(|spec| spec.name == launch.name) {
        (spec.adapt)(launch, root);
    }
}

/// Names of the files in a folder.
fn files(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
}

fn has_extension(file: &Path, extension: &str) -> bool {
    file.extension().is_some_and(|e| e == extension)
}

fn adapt_rust(launch: &mut Launch, root: &Path) {
    let is_project =
        |dir: &Path| dir.join("Cargo.toml").is_file() || dir.join("rust-project.json").is_file();
    // The server looks in the same places.
    let own = !launch.settings["rust-analyzer"]["linkedProjects"].is_null();
    if !own && !root.ancestors().any(is_project) && !files(root).any(|dir| is_project(&dir)) {
        let mut loose: Vec<PathBuf> = files(root).filter(|f| has_extension(f, "rs")).collect();
        loose.sort();
        let loose: Vec<_> = loose
            .iter()
            .take(MAX_LOOSE)
            .map(|f| f.to_string_lossy())
            .collect();
        // There is nothing that Cargo could check.
        let settings = json!({ "linkedProjects": loose, "checkOnSave": false });
        merge(&mut launch.settings, json!({ "rust-analyzer": settings }));
    }
    launch.options = launch.settings["rust-analyzer"].clone();
}

/// Tells a server the interpreter whose packages it should know.
pub fn use_python(launch: &mut Launch, python: &Path) {
    let path = json!({ "pythonPath": python.to_string_lossy() });
    // This is how ty gets it from the Python extension of VS Code.
    let prefix = python::prefix(python).unwrap_or_default();
    let executable = json!({ "uri": uri(python), "sysPrefix": prefix.to_string_lossy() });
    let active = json!({ "activeEnvironment": { "executable": executable } });
    let settings = json!({ "python": path, "ty": { "pythonExtension": active } });
    merge(&mut launch.settings, settings);
}

/// Reads loose C++ files with the version of the language that the run button compiles them with.
fn adapt_clang(launch: &mut Launch, root: &Path) {
    let known = [
        "compile_commands.json",
        "build/compile_commands.json",
        "compile_flags.txt",
    ];
    let configured = root
        .ancestors()
        .any(|dir| known.iter().any(|name| dir.join(name).is_file()));
    // The flag is an error in C.
    if !configured && !files(root).any(|file| has_extension(&file, "c")) {
        launch.options = json!({ "fallbackFlags": ["-std=c++20"] });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::lang;

    fn spec(id: &str) -> &'static Spec {
        SPECS.iter().find(|s| s.id == id).unwrap()
    }

    /// A program that every computer has.
    const SHELL: &str = if cfg!(windows) { "cmd" } else { "sh" };

    fn touch(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn the_table_is_consistent() {
        for (i, spec) in SPECS.iter().enumerate() {
            assert!(
                SPECS[..i]
                    .iter()
                    .all(|s| s.id != spec.id && s.name != spec.name),
                "{}",
                spec.id
            );
            assert!(
                !spec.system.0.is_empty() && !spec.help.is_empty(),
                "{}",
                spec.id
            );
            for language in spec.languages {
                assert_eq!(lang::by_id(language).id, *language);
            }
            for extension in spec.extensions {
                assert_eq!(extension.to_lowercase(), *extension);
                assert_eq!(for_extension(extension).unwrap().id, spec.id);
            }
        }
        assert!(for_extension("no.such").is_none());
        let python: Vec<_> = for_language("python").map(|s| s.id).collect();
        assert_eq!(python, ["basedpyright", "pyright", "ruff", "ty"]);
    }

    #[test]
    fn every_system_gets_its_own_commands() {
        for spec in SPECS {
            let help = for_windows(spec.help);
            assert!(!help.contains("pacman"), "{help}");
        }
        let help = for_windows("Get it with: sudo pacman -S clang");
        assert_eq!(help, "Get it with: winget install LLVM.LLVM");
    }

    #[test]
    fn bundled_servers_come_first() {
        let dir = tempfile::tempdir().unwrap();
        let server = format!("server/rust-analyzer{EXE_SUFFIX}");
        let server = dir.path().join(server);
        touch(&server, "");
        let found = launch(spec("rust-analyzer"), Some(dir.path()), None).unwrap();
        assert_eq!(
            (found.program.as_path(), found.args.len()),
            (server.as_path(), 0)
        );
        assert!(is_executable(&server));
        assert_eq!(
            found.settings["rust-analyzer"]["cachePriming"]["enable"],
            false
        );
    }

    #[test]
    fn own_commands_replace_everything() {
        let command = [SHELL.to_owned(), "-c".to_owned()];
        let found = launch(spec("clangd"), None, Some(&command)).unwrap();
        assert_eq!(found.program.file_stem().unwrap(), SHELL);
        assert!(found.program.is_absolute());
        assert_eq!(found.args, ["-c"]);
        let error = launch(spec("clangd"), None, Some(&["/no/such".to_owned()])).unwrap_err();
        assert!(
            error.contains("/no/such") && error.contains("clangd"),
            "{error}"
        );
    }

    #[test]
    fn typescript_needs_version_seven() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("bin/tsc");
        touch(&program, "");
        assert!(!is_new_typescript(&program));
        for (version, new) in [
            ("5.9.2", false),
            ("7.0.0-beta", true),
            ("11.0.0", true),
            ("x", false),
        ] {
            touch(
                &dir.path().join("package.json"),
                &format!(r#"{{"version": "{version}"}}"#),
            );
            assert_eq!(is_new_typescript(&program), new, "{version}");
        }
    }

    #[test]
    fn roots_are_the_closest_project() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        for (name, text) in [
            ("Cargo.toml", "[package]\n"),
            ("w/Cargo.toml", "[workspace]\n"),
            ("w/a/Cargo.toml", "[package]\n"),
            ("w/a/src/main.rs", ""),
            ("w/py/requirements.txt", ""),
        ] {
            touch(&top.join(name), text);
        }
        let main = top.join("w/a/src/main.rs");
        let rust = |workspace: Option<&Path>| root(spec("rust-analyzer"), &main, workspace);
        assert_eq!(rust(Some(top)), top.join("w"));
        assert_eq!(rust(None), top.join("w"));
        assert_eq!(rust(Some(&top.join("w/a"))), top.join("w/a"));
        assert_eq!(rust(Some(Path::new("/elsewhere"))), top.join("w"));
        let python = |file: &str, workspace| root(spec("ruff"), &top.join(file), workspace);
        assert_eq!(python("w/py/x/y.py", Some(top)), top.join("w/py"));
        assert_eq!(python("w/a/y.py", Some(top)), top);
        assert_eq!(python("w/a/y.py", None), top.join("w/a"));
    }

    #[test]
    fn settings_follow_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        let adapted = |id: &str| {
            let command = [SHELL.to_owned()];
            let mut launch = launch(spec(id), None, Some(&command)).unwrap();
            adapt(&mut launch, top);
            launch
        };
        let python = top.join(".venv").join("bin").join("python");
        touch(&top.join(".venv").join("pyvenv.cfg"), "");
        let mut pyright = adapted("pyright");
        use_python(&mut pyright, &python);
        let settings = &pyright.settings["python"];
        assert_eq!(settings["pythonPath"], python.to_str().unwrap());
        assert_eq!(settings["analysis"]["diagnosticMode"], "openFilesOnly");
        let ty = &pyright.settings["ty"]["pythonExtension"]["activeEnvironment"]["executable"];
        assert_eq!(ty["sysPrefix"], top.join(".venv").to_str().unwrap());
        assert_eq!(ty["uri"], uri(&python));

        touch(&top.join("a.rs"), "");
        let loose = adapted("rust-analyzer").options;
        assert_eq!(
            loose["linkedProjects"],
            json!([top.join("a.rs").to_str().unwrap()])
        );
        touch(&top.join("p/Cargo.toml"), "");
        let project = adapted("rust-analyzer").options;
        assert_eq!(
            (&project["linkedProjects"], &project["checkOnSave"]),
            (&Value::Null, &json!(true))
        );

        assert_eq!(
            adapted("clangd").options["fallbackFlags"],
            json!(["-std=c++20"])
        );
        touch(&top.join("a.c"), "");
        assert_eq!(adapted("clangd").options, Value::Null);
    }
}
