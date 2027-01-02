//! User settings (`settings.json`, VS Code keys, comments allowed) and remembered session state.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::shell;

pub const DARK: &str = "Default Dark Modern";
pub const LIGHT: &str = "Default Light Modern";
/// Id of the file icon theme that is built in.
pub const SETI: &str = "vs-seti";
/// Setting with the commands of the code runner.
pub const EXECUTOR_MAP: &str = "code-runner.executorMap";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoSave {
    Off,
    AfterDelay,
    OnFocusChange,
}

/// What the user decided about a language server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerChoice {
    Off,
    On,
    /// The program and its arguments.
    Command(Vec<String>),
}

impl ServerChoice {
    fn read(value: &Value) -> Option<Self> {
        match value {
            Value::Bool(on) => Some(if *on { Self::On } else { Self::Off }),
            Value::String(program) => Some(Self::Command(vec![program.clone()])),
            Value::Array(parts) => {
                let parts: Option<Vec<String>> =
                    parts.iter().map(|p| Some(p.as_str()?.to_owned())).collect();
                parts.filter(|p| !p.is_empty()).map(Self::Command)
            }
            _ => None,
        }
    }
}

/// The cursor of a terminal, as long as no program in it wants another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorStyle {
    Line,
    Block,
    Underline,
}

/// What is left of the cursor in a terminal that does not get the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InactiveCursor {
    None,
    Outline,
    Style(CursorStyle),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub color_theme: String,
    /// Themes for switching between light and dark, by hand or along with the system.
    pub dark_theme: String,
    pub light_theme: String,
    pub detect_color_scheme: bool,
    /// Id of a file icon theme, empty for no icons.
    pub icon_theme: String,
    pub font_family: String,
    pub font_size: f32,
    pub font_weight: f32,
    pub font_ligatures: bool,
    /// Points if at least 8, else a multiple of the font size; 0 picks a default.
    pub line_height: f32,
    pub tab_size: usize,
    pub insert_spaces: bool,
    pub detect_indentation: bool,
    pub minimap: bool,
    /// Lines that are too long continue on the next row.
    pub word_wrap: bool,
    /// Glide on after a flick on the touchpad.
    pub inertial_scroll: bool,
    pub line_numbers: bool,
    pub cursor_blink: bool,
    pub auto_close: bool,
    pub quick_suggestions: bool,
    pub hover: bool,
    pub parameter_hints: bool,
    pub format_on_save: bool,
    /// Language servers by their name that the user turned on or off, whatever is installed.
    pub language_servers: BTreeMap<String, ServerChoice>,
    pub auto_save: AutoSave,
    pub auto_save_delay_ms: u64,
    pub trim_trailing_whitespace: bool,
    pub insert_final_newline: bool,
    pub terminal_font_family: String,
    pub terminal_font_size: f32,
    pub terminal_font_weight: f32,
    pub terminal_font_ligatures: bool,
    pub terminal_line_height: f32,
    pub terminal_cursor: CursorStyle,
    pub terminal_cursor_blink: bool,
    pub terminal_cursor_inactive: InactiveCursor,
    pub terminal_shell: String,
    pub terminal_scrollback: usize,
    /// Keys like Ctrl+K Ctrl+T work in the terminal too, instead of going to the shell.
    pub terminal_chords: bool,
    pub zoom_level: f32,
    pub native_title_bar: bool,
    /// Commands by language id that replace those of [`super::runner::default_command`].
    pub runner_commands: BTreeMap<String, String>,
    pub runner_saves_file: bool,
    pub runner_clears_terminal: bool,
    /// The editor keeps the keyboard when code runs.
    pub runner_keeps_focus: bool,
    /// The Python interpreter for folders where none was selected; empty to look for one.
    pub python_interpreter: String,
    /// New terminals use the virtual environment that was selected.
    pub python_activates_terminals: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            color_theme: DARK.to_owned(),
            detect_color_scheme: false,
            dark_theme: DARK.to_owned(),
            icon_theme: SETI.to_owned(),
            light_theme: LIGHT.to_owned(),
            font_family: "Lilex".to_owned(),
            font_size: 14.0,
            font_weight: 400.0,
            font_ligatures: true,
            line_height: 0.0,
            tab_size: 4,
            insert_spaces: true,
            detect_indentation: true,
            minimap: true,
            word_wrap: false,
            inertial_scroll: true,
            line_numbers: true,
            cursor_blink: true,
            auto_close: true,
            quick_suggestions: true,
            hover: true,
            parameter_hints: true,
            format_on_save: false,
            language_servers: BTreeMap::new(),
            auto_save: AutoSave::Off,
            auto_save_delay_ms: 1000,
            trim_trailing_whitespace: false,
            insert_final_newline: false,
            terminal_font_family: "JetBrains Mono".to_owned(),
            terminal_font_size: 14.0,
            terminal_font_weight: 400.0,
            terminal_font_ligatures: false,
            terminal_line_height: 0.0,
            terminal_cursor: CursorStyle::Line,
            terminal_cursor_blink: true,
            terminal_cursor_inactive: InactiveCursor::None,
            terminal_shell: shell::DEFAULT.to_owned(),
            terminal_scrollback: 10_000,
            terminal_chords: true,
            zoom_level: 0.0,
            native_title_bar: false,
            runner_commands: BTreeMap::new(),
            runner_saves_file: true,
            runner_clears_terminal: false,
            runner_keeps_focus: true,
            python_interpreter: String::new(),
            python_activates_terminals: true,
        }
    }
}

impl Settings {
    /// Parses the file; unknown keys are ignored and bad values fall back to the default.
    pub fn parse(text: &str) -> Result<Self> {
        let mut out = Self::default();
        let clean = strip_jsonc(text);
        if clean.trim().is_empty() {
            return Ok(out);
        }
        let map: serde_json::Map<String, Value> =
            serde_json::from_str(&clean).context("settings.json is not valid JSON")?;
        let string = |key: &str| map.get(key).and_then(Value::as_str).map(str::to_owned);
        let boolean = |key: &str| map.get(key).and_then(Value::as_bool);
        let number = |key: &str, min: f64, max: f64| {
            map.get(key)
                .and_then(Value::as_f64)
                .map(|n| n.clamp(min, max))
        };
        // Weights are numbers or, as in CSS, the words "normal" and "bold".
        let weight = |key: &str| match map.get(key)? {
            Value::String(s) if s == "normal" => Some(400.0),
            Value::String(s) if s == "bold" => Some(700.0),
            Value::String(s) => s.parse().ok().map(|n: f32| n.clamp(100.0, 900.0)),
            other => other.as_f64().map(|n| n.clamp(100.0, 900.0) as f32),
        };
        // VS Code also takes a string of OpenType features here; any but "'liga' off" means on.
        let ligatures = |key: &str| match map.get(key)? {
            Value::String(s) => Some(!s.contains("off") && !s.contains(" 0")),
            other => other.as_bool(),
        };
        macro_rules! set {
            ($field:ident, $value:expr) => {
                if let Some(value) = $value {
                    out.$field = value;
                }
            };
        }
        set!(color_theme, string("workbench.colorTheme"));
        set!(dark_theme, string("workbench.preferredDarkColorTheme"));
        set!(light_theme, string("workbench.preferredLightColorTheme"));
        set!(detect_color_scheme, boolean("window.autoDetectColorScheme"));
        set!(icon_theme, string("workbench.iconTheme"));
        if map.get("workbench.iconTheme").is_some_and(Value::is_null) {
            out.icon_theme.clear();
        }
        set!(font_family, string("editor.fontFamily"));
        set!(
            font_size,
            number("editor.fontSize", 6.0, 60.0).map(|n| n as f32)
        );
        set!(font_weight, weight("editor.fontWeight"));
        set!(font_ligatures, ligatures("editor.fontLigatures"));
        set!(
            line_height,
            number("editor.lineHeight", 0.0, 100.0).map(|n| n as f32)
        );
        set!(
            tab_size,
            number("editor.tabSize", 1.0, 16.0).map(|n| n as usize)
        );
        set!(insert_spaces, boolean("editor.insertSpaces"));
        set!(detect_indentation, boolean("editor.detectIndentation"));
        set!(minimap, boolean("editor.minimap.enabled"));
        // The other values of VS Code wrap too, but at a column of their own.
        set!(word_wrap, string("editor.wordWrap").map(|s| s != "off"));
        set!(inertial_scroll, boolean("editor.inertialScroll"));
        set!(
            line_numbers,
            string("editor.lineNumbers").map(|s| s != "off")
        );
        set!(
            cursor_blink,
            string("editor.cursorBlinking").map(|s| s != "solid")
        );
        set!(
            auto_close,
            string("editor.autoClosingBrackets").map(|s| s != "never")
        );
        set!(quick_suggestions, boolean("editor.quickSuggestions"));
        set!(hover, boolean("editor.hover.enabled"));
        set!(parameter_hints, boolean("editor.parameterHints.enabled"));
        set!(format_on_save, boolean("editor.formatOnSave"));
        if let Some(servers) = map.get("delta.languageServers").and_then(Value::as_object) {
            let choices = servers
                .iter()
                .filter_map(|(id, v)| Some((id.clone(), ServerChoice::read(v)?)));
            out.language_servers = choices.collect();
        }
        set!(
            auto_save,
            string("files.autoSave").map(|s| match s.as_str() {
                "afterDelay" => AutoSave::AfterDelay,
                "onFocusChange" | "onWindowChange" => AutoSave::OnFocusChange,
                _ => AutoSave::Off,
            })
        );
        set!(
            auto_save_delay_ms,
            number("files.autoSaveDelay", 50.0, 600_000.0).map(|n| n as u64)
        );
        set!(
            trim_trailing_whitespace,
            boolean("files.trimTrailingWhitespace")
        );
        set!(insert_final_newline, boolean("files.insertFinalNewline"));
        set!(
            terminal_font_family,
            string("terminal.integrated.fontFamily")
        );
        set!(
            terminal_font_size,
            number("terminal.integrated.fontSize", 6.0, 60.0).map(|n| n as f32)
        );
        set!(
            terminal_font_weight,
            weight("terminal.integrated.fontWeight")
        );
        set!(
            terminal_font_ligatures,
            ligatures("terminal.integrated.fontLigatures.enabled")
        );
        set!(
            terminal_line_height,
            number("terminal.integrated.lineHeight", 0.0, 100.0).map(|n| n as f32)
        );
        set!(
            terminal_cursor,
            string("terminal.integrated.cursorStyle").map(|s| match s.as_str() {
                "block" => CursorStyle::Block,
                "underline" => CursorStyle::Underline,
                _ => CursorStyle::Line,
            })
        );
        set!(
            terminal_cursor_blink,
            boolean("terminal.integrated.cursorBlinking")
        );
        set!(
            terminal_cursor_inactive,
            string("terminal.integrated.cursorStyleInactive").map(|s| match s.as_str() {
                "outline" => InactiveCursor::Outline,
                "block" => InactiveCursor::Style(CursorStyle::Block),
                "line" => InactiveCursor::Style(CursorStyle::Line),
                "underline" => InactiveCursor::Style(CursorStyle::Underline),
                _ => InactiveCursor::None,
            })
        );
        set!(terminal_shell, string("terminal.integrated.shell"));
        set!(
            terminal_scrollback,
            number("terminal.integrated.scrollback", 0.0, MAX_SCROLLBACK).map(|n| n as usize)
        );
        set!(terminal_chords, boolean("terminal.integrated.allowChords"));
        set!(
            zoom_level,
            number("window.zoomLevel", -5.0, 8.0).map(|n| n as f32)
        );
        set!(
            native_title_bar,
            string("window.titleBarStyle").map(|s| s == "native")
        );
        set!(runner_saves_file, boolean("code-runner.saveFileBeforeRun"));
        set!(
            runner_clears_terminal,
            boolean("code-runner.clearPreviousOutput")
        );
        set!(runner_keeps_focus, boolean("code-runner.preserveFocus"));
        set!(python_interpreter, string("python.defaultInterpreterPath"));
        set!(
            python_activates_terminals,
            boolean("python.terminal.activateEnvironment")
        );
        if let Some(commands) = map.get(EXECUTOR_MAP).and_then(Value::as_object) {
            out.runner_commands = commands
                .iter()
                .filter_map(|(lang, command)| Some((lang.clone(), command.as_str()?.to_owned())))
                .collect();
        }
        Ok(out)
    }
}

/// Each line of history takes some kilobytes, so a million of them would fill the memory.
const MAX_SCROLLBACK: f64 = 100_000.0;

const TEMPLATE: &str = r#"// Delta settings. Changes apply as soon as you save this file.
{
    "workbench.colorTheme": "Default Dark Modern",
    // "window.autoDetectColorScheme": false,
    // "workbench.iconTheme": "vs-seti",
    // "window.zoomLevel": 0,
    // "window.titleBarStyle": "custom",

    // Bundled: Lilex, JetBrains Mono and Cascadia Mono. Any installed font works too.
    "editor.fontFamily": "Lilex",
    "editor.fontSize": 14,
    // "editor.fontWeight": 400,
    // "editor.fontLigatures": true,
    // "editor.lineHeight": 0,
    "editor.tabSize": 4,
    "editor.insertSpaces": true,
    // "editor.detectIndentation": true,
    // "editor.minimap.enabled": true,
    // "editor.wordWrap": "off",
    // Glide on after a flick on the touchpad:
    // "editor.inertialScroll": true,
    // "editor.lineNumbers": "on",
    // "editor.cursorBlinking": "blink",
    // "editor.autoClosingBrackets": "always",
    // "editor.quickSuggestions": true,
    // "editor.hover.enabled": true,
    // "editor.parameterHints.enabled": true,
    // "editor.formatOnSave": false,

    // Language servers come with extensions. This turns one off, uses one that is installed on
    // the computer (true), or starts it with a command of your own.
    // "delta.languageServers": {
    //     "ruff": false,
    //     "clangd": ["clangd", "--background-index"]
    // },

    // "off", "afterDelay" or "onFocusChange"
    "files.autoSave": "off",
    // "files.autoSaveDelay": 1000,
    // "files.trimTrailingWhitespace": false,
    // "files.insertFinalNewline": false,

    "terminal.integrated.shell": "$shell",
    "terminal.integrated.fontFamily": "JetBrains Mono",
    "terminal.integrated.fontSize": 14,
    // "terminal.integrated.fontWeight": 400,
    // "line", "block" or "underline"
    // "terminal.integrated.cursorStyle": "line",
    // "terminal.integrated.cursorBlinking": true,
    // In a terminal that is not in use; also "outline", "line", "block" or "underline":
    // "terminal.integrated.cursorStyleInactive": "none",
    // "terminal.integrated.scrollback": 10000,
    // false gives Ctrl+K back to the shell:
    // "terminal.integrated.allowChords": true,

    // The run button. Variables: $dir, $fileName, $fileNameWithoutExt, $fullFileName,
    // $workspaceRoot, $exe (where to put a compiled program) and $python (the selected interpreter).
    // "code-runner.executorMap": {
    //     "python": "cd $dir && $python -u $fileName",
    //     "cpp": "cd $dir && g++ -std=c++20 -O2 $fileName -o $exe && $exe"
    // },
    // "code-runner.clearPreviousOutput": false,
    // "code-runner.preserveFocus": true,

    // "Python: Select Interpreter" chooses one for the open folder. This is for all others:
    // "python.defaultInterpreterPath": "~/envs/main/bin/python",
    // "python.terminal.activateEnvironment": true,

    "code-runner.saveFileBeforeRun": true
}
"#;

/// The settings file of a new installation.
pub fn template() -> String {
    TEMPLATE.replace("$shell", shell::DEFAULT)
}

/// Removes `//` and `/* */` comments and trailing commas, keeping string contents intact.
pub fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if c == '\\' {
                out.extend(chars.next());
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => while chars.next_if(|c| *c != '\n').is_some() {},
            ('/', Some('*')) => {
                chars.next();
                let mut previous = ' ';
                for c in chars.by_ref() {
                    if previous == '*' && c == '/' {
                        break;
                    }
                    previous = c;
                }
            }
            ('}' | ']', _) => {
                let kept = out.trim_end().len();
                if out[..kept].ends_with(',') {
                    out.truncate(kept - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// Sets one key in the settings text, leaving comments and formatting alone.
pub fn set_key(text: &str, key: &str, value: &Value) -> String {
    if let Some(found) = find_value(text, key) {
        return format!("{}{value}{}", &text[..found.start], &text[found.end..]);
    }
    // Objects span several lines, indented like everything else.
    let pretty = format!("{value:#}");
    let value: Vec<String> = pretty
        .lines()
        .map(|line| {
            let text = line.trim_start();
            // serde_json indents by two spaces.
            format!("{}{text}", "    ".repeat((line.len() - text.len()) / 2 + 1))
        })
        .collect();
    let value = value.join("\n");
    let value = value.trim_start();
    // Insert as the first key: a comma after it is valid whatever follows, as trailing commas
    // are allowed.
    let open = first_brace(text);
    match open {
        Some(at) => format!(
            "{}\n    \"{key}\": {value},{}",
            &text[..=at],
            &text[at + 1..]
        ),
        None => format!("{{\n    \"{key}\": {value}\n}}\n"),
    }
}

/// Adds the run command of one language to the settings text.
pub fn add_runner_command(text: &str, lang: &str, command: &str) -> Option<String> {
    let entry = format!("\n        \"{lang}\": {},", Value::from(command));
    let map = find_value(text, EXECUTOR_MAP).filter(|map| text[map.start..].starts_with('{'));
    let out = match map {
        Some(map) => {
            let (before, after) = text.split_at(map.start + 1);
            format!("{before}{entry}{after}")
        }
        None => {
            let command = Value::from(command);
            set_key(text, EXECUTOR_MAP, &serde_json::json!({ lang: command }))
        }
    };
    let added = Settings::parse(&out).ok()?;
    added.runner_commands.contains_key(lang).then_some(out)
}

/// Where the value of a key at the top level is. Of two equal keys the last one counts, as in the
/// parser.
fn find_value(text: &str, key: &str) -> Option<Range<usize>> {
    let quoted = Value::from(key).to_string();
    let (mut at, mut depth) = (0, 0_usize);
    let mut previous = "";
    let mut is_wanted = false;
    let mut start = None;
    let mut found = None;
    while at < text.len() {
        let token = &text[at..at + token_length(&text[at..])];
        let end = at + token.len();
        let is_comment = token.starts_with("//") || token.starts_with("/*");
        if token.trim().is_empty() || is_comment {
            at = end;
            continue;
        }
        if is_wanted {
            is_wanted = false;
            start = (!matches!(token, "," | "}" | "]")).then_some(at);
        }
        match token {
            "{" | "[" => depth += 1,
            "}" | "]" => depth = depth.saturating_sub(1),
            ":" => is_wanted = depth == 1 && previous == quoted,
            _ => {}
        }
        if depth == 1
            && let Some(start) = start.take()
        {
            found = Some(start..end);
        }
        previous = token;
        at = end;
    }
    found
}

/// Length of the string, comment, sign, word or space that a text starts with.
fn token_length(text: &str) -> usize {
    let is_sign = |c: char| "{}[]:,\"/".contains(c);
    let mut chars = text.char_indices();
    let Some((_, first)) = chars.next() else {
        return 0;
    };
    let end = match first {
        '"' => {
            let mut escaped = false;
            chars.find(|(_, c)| {
                let is_end = *c == '"' && !escaped;
                escaped = *c == '\\' && !escaped;
                is_end
            });
            chars.next().map(|(i, _)| i)
        }
        '/' if text.starts_with("//") => text.find('\n'),
        '/' if text.starts_with("/*") => text[2..].find("*/").map(|i| i + 4),
        c if is_sign(c) => Some(1),
        c if c.is_whitespace() => text.find(|c: char| !c.is_whitespace()),
        _ => text.find(|c: char| is_sign(c) || c.is_whitespace()),
    };
    end.unwrap_or(text.len())
}

/// Byte offset of the first `{` outside comments.
fn first_brace(text: &str) -> Option<usize> {
    let mut rest = 0;
    while let Some(found) = text[rest..].find(['{', '/']) {
        let at = rest + found;
        let tail = &text[at..];
        if tail.starts_with('{') {
            return Some(at);
        }
        rest = if tail.starts_with("//") {
            at + tail.find('\n')?
        } else if tail.starts_with("/*") {
            at + tail.find("*/")? + 2
        } else {
            at + 1
        };
    }
    None
}

/// Where settings and state live. Tests and `--user-data-dir` point it elsewhere.
#[derive(Clone, Debug)]
pub struct Paths {
    pub settings: PathBuf,
    pub keybindings: PathBuf,
    /// Folder with the user's snippets.
    pub snippets: PathBuf,
    pub extensions: PathBuf,
    /// Folder with the files that shells are started with.
    pub shell: PathBuf,
    pub state: PathBuf,
    /// Folder with copies of unsaved text.
    pub backups: PathBuf,
}

impl Paths {
    pub fn standard() -> Self {
        let fallback = || PathBuf::from(".");
        let config = dirs::config_dir().unwrap_or_else(fallback).join("delta");
        let data = dirs::data_local_dir()
            .unwrap_or_else(fallback)
            .join("delta");
        let state = dirs::state_dir()
            .or_else(dirs::data_local_dir)
            .unwrap_or_else(fallback);
        Self {
            settings: config.join("settings.json"),
            keybindings: config.join("keybindings.json"),
            snippets: config.join("snippets"),
            extensions: data.join("extensions"),
            shell: data.join("shell"),
            state: state.join("delta").join("state.json"),
            backups: state.join("delta").join("backups"),
        }
    }

    pub fn inside(dir: &Path) -> Self {
        Self {
            settings: dir.join("settings.json"),
            keybindings: dir.join("keybindings.json"),
            snippets: dir.join("snippets"),
            extensions: dir.join("extensions"),
            shell: dir.join("shell"),
            state: dir.join("state.json"),
            backups: dir.join("backups"),
        }
    }

    /// The text of `settings.json`, which is empty if there is no such file.
    pub fn read_settings(&self) -> Result<String> {
        match fs::read_to_string(&self.settings) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => bail!(
                "{} is not used because it has characters that are not UTF-8. Save it as UTF-8 \
                 with another program.",
                self.settings.display()
            ),
            text => text.with_context(|| format!("could not read {}", self.settings.display())),
        }
    }

    /// The text to change a setting in. A file that cannot be read is an error: writing it anew
    /// would throw away what the user has in it.
    pub fn settings_to_edit(&self) -> Result<String> {
        let text = self.read_settings()?;
        // The commented template shows what else there is.
        Ok(if text.trim().is_empty() {
            template()
        } else {
            text
        })
    }

    pub fn write_settings(&self, text: &str) -> Result<()> {
        write_with_parents(&self.settings, text)
    }
}

pub fn write_with_parents(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    }
    fs::write(path, text).with_context(|| format!("could not write {}", path.display()))
}

/// Files that were open in a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenFiles {
    pub files: Vec<PathBuf>,
    pub active: Option<PathBuf>,
}

/// Folders that are remembered.
const MAX_RECENT: usize = 15;

/// Things remembered between runs that are not settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub last_folder: Option<PathBuf>,
    pub recent: Vec<PathBuf>,
    pub sessions: BTreeMap<PathBuf, OpenFiles>,
    pub sidebar_width: Option<f32>,
    pub panel_height: Option<f32>,
    /// The Python interpreter that was selected for a folder. An empty path stands for no folder.
    pub interpreters: BTreeMap<PathBuf, PathBuf>,
    /// Publishers that may bring programs, as the user decided.
    pub trusted_publishers: Vec<String>,
    /// When newer versions of extensions were looked for last, in seconds since 1970.
    pub extensions_checked: u64,
    /// Newer versions that were found, by the id of the extension in lower case.
    pub extension_updates: BTreeMap<String, String>,
}

impl State {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_with_parents(path, &serde_json::to_string_pretty(self)?)
    }

    /// Takes in what other windows have saved since this one read or saved it, which was `before`.
    /// Only what this window has changed itself wins.
    pub fn merge(&mut self, before: &Self, saved: Self) {
        fn value<T: PartialEq>(own: &mut T, before: &T, saved: T) {
            if own == before {
                *own = saved;
            }
        }
        fn map<V: PartialEq + Clone>(
            own: &mut BTreeMap<PathBuf, V>,
            before: &BTreeMap<PathBuf, V>,
            saved: BTreeMap<PathBuf, V>,
        ) {
            own.retain(|key, value| before.get(key) != Some(value) || saved.contains_key(key));
            for (key, value) in saved {
                let was = before.get(&key);
                match own.get(&key) {
                    Some(own) if Some(own) != was => {}
                    // Removed here.
                    None if was.is_some() => {}
                    _ => drop(own.insert(key, value)),
                }
            }
        }
        value(
            &mut self.last_folder,
            &before.last_folder,
            saved.last_folder,
        );
        value(
            &mut self.sidebar_width,
            &before.sidebar_width,
            saved.sidebar_width,
        );
        value(
            &mut self.panel_height,
            &before.panel_height,
            saved.panel_height,
        );
        map(&mut self.sessions, &before.sessions, saved.sessions);
        map(
            &mut self.interpreters,
            &before.interpreters,
            saved.interpreters,
        );

        // What was opened here comes first, then what others have opened. Folders that are still in
        // the order from before are not among the former.
        let (mut opened, mut rest) = (self.recent.len(), before.recent.as_slice());
        while let Some(path) = self.recent[..opened].last()
            && let Some(at) = rest.iter().position(|p| p == path)
        {
            (opened, rest) = (opened - 1, &rest[..at]);
        }
        let mut recent = self.recent[..opened].to_vec();
        let is_removed = |p: &PathBuf| before.recent.contains(p) && !self.recent.contains(p);
        for path in saved.recent {
            if !recent.contains(&path) && !is_removed(&path) {
                recent.push(path);
            }
        }
        recent.truncate(MAX_RECENT);
        self.recent = recent;
        let recent = &self.recent;
        self.sessions.retain(|p, _| recent.contains(p));

        for publisher in saved.trusted_publishers {
            if !self.trusted_publishers.contains(&publisher) {
                self.trusted_publishers.push(publisher);
            }
        }
        // Whoever has looked last knows best.
        if saved.extensions_checked > self.extensions_checked {
            self.extensions_checked = saved.extensions_checked;
            self.extension_updates = saved.extension_updates;
        }
    }

    pub fn remember_folder(&mut self, folder: &Path) {
        self.last_folder = Some(folder.to_path_buf());
        self.recent.retain(|p| p != folder);
        self.recent.insert(0, folder.to_path_buf());
        self.recent.truncate(MAX_RECENT);
        let recent = &self.recent;
        self.sessions.retain(|p, _| recent.contains(p));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_is_valid_and_matches_defaults() {
        assert_eq!(Settings::parse(&template()).unwrap(), Settings::default());
    }

    #[test]
    fn jsonc_is_accepted() {
        let text = "{ // c\n \"editor.fontSize\": 18, /* x */ \"editor.fontFamily\": \"a//b\", }";
        let settings = Settings::parse(text).unwrap();
        assert_eq!(settings.font_size, 18.0);
        assert_eq!(settings.font_family, "a//b");
        assert!(Settings::parse("{ nope").is_err());
        assert_eq!(Settings::parse("").unwrap(), Settings::default());
    }

    #[test]
    fn values_are_clamped() {
        let settings =
            Settings::parse(r#"{"editor.fontSize": 9999, "editor.tabSize": 0}"#).unwrap();
        assert_eq!((settings.font_size, settings.tab_size), (60.0, 1));
        let text = r#"{"editor.fontWeight": "bold", "editor.fontLigatures": "'calt' off",
            "code-runner.executorMap": {"cpp": "make", "x": 1}}"#;
        let settings = Settings::parse(text).unwrap();
        assert_eq!(
            (settings.font_weight, settings.font_ligatures),
            (700.0, false)
        );
        assert_eq!(settings.runner_commands.len(), 1);
        assert!(settings.python_interpreter.is_empty() && settings.python_activates_terminals);
        let python = r#"{"python.defaultInterpreterPath": "~/a/bin/python",
            "python.terminal.activateEnvironment": false}"#;
        let python = Settings::parse(python).unwrap();
        assert_eq!(python.python_interpreter, "~/a/bin/python");
        let block = Settings::parse(r#"{"terminal.integrated.cursorStyle": "block"}"#).unwrap();
        let styles = [settings.terminal_cursor, block.terminal_cursor];
        assert_eq!(styles, [CursorStyle::Line, CursorStyle::Block]);
        assert!(settings.terminal_cursor_blink);
        assert_eq!(settings.terminal_cursor_inactive, InactiveCursor::None);
        let other = r#"{"terminal.integrated.cursorBlinking": false,
            "terminal.integrated.cursorStyleInactive": "outline"}"#;
        let other = Settings::parse(other).unwrap();
        assert!(!other.terminal_cursor_blink);
        assert_eq!(other.terminal_cursor_inactive, InactiveCursor::Outline);
        assert!(!python.python_activates_terminals);
    }

    #[test]
    fn set_key_replaces_in_place_or_inserts() {
        let light = Value::from(LIGHT);
        let text = set_key(&template(), "workbench.colorTheme", &light);
        assert_eq!(Settings::parse(&text).unwrap().color_theme, LIGHT);
        assert!(
            text.contains("// \"off\", \"afterDelay\""),
            "comments survive"
        );
        assert_eq!(text.matches("workbench.colorTheme").count(), 1);

        // A commented-out key must not be mistaken for the real one.
        let text = set_key(&template(), "window.zoomLevel", &Value::from(1));
        assert_eq!(Settings::parse(&text).unwrap().zoom_level, 1.0);

        // Files written by hand may have several keys on a line.
        let text = r#"{"editor.fontSize": 12, "workbench.colorTheme": "Mine"}"#;
        let text = set_key(text, "workbench.colorTheme", &light);
        let expected = format!(r#"{{"editor.fontSize": 12, "workbench.colorTheme": "{LIGHT}"}}"#);
        assert_eq!(text, expected);
        let text = set_key(&text, "editor.fontSize", &Value::from(13));
        assert_eq!(Settings::parse(&text).unwrap().font_size, 13.0);
        assert_eq!(text.matches("editor.fontSize").count(), 1);

        // A slash in a string starts no comment.
        let text = r#"{"terminal.integrated.shell": "/bin/zsh", "workbench.colorTheme": "Mine"}"#;
        let text = set_key(text, "workbench.colorTheme", &light);
        assert_eq!(text.matches("workbench.colorTheme").count(), 1);
        assert_eq!(Settings::parse(&text).unwrap().color_theme, LIGHT);

        for start in ["", "{}", "{\n}", "// {\n{\n  \"a\": 1\n}"] {
            let text = set_key(start, "editor.fontSize", &Value::from(20));
            assert_eq!(Settings::parse(&text).unwrap().font_size, 20.0, "{start:?}");
        }
    }

    #[test]
    fn set_key_leaves_nested_keys_alone() {
        for nested in [
            r#""[markdown]": {"editor.fontSize": 20}"#,
            "\"[markdown]\": {\n        \"editor.fontSize\": 20\n    }",
            r#""list": [{"editor.fontSize": 20}], "x": "\\" /* "editor.fontSize": 1 */"#,
        ] {
            let text = format!("{{\n    {nested},\n    \"editor.fontSize\": 14\n}}");
            let set = set_key(&text, "editor.fontSize", &Value::from(16));
            assert_eq!(set, text.replace(": 14", ": 16"));

            let set = set_key(
                &format!("{{{nested}}}"),
                "editor.fontSize",
                &Value::from(16),
            );
            assert_eq!(Settings::parse(&set).unwrap().font_size, 16.0);
            assert!(set.contains(nested), "{set}");
        }
        let text = r#"{"a": {"b": [1]}, "a": {"b": 2}} "#;
        assert_eq!(
            set_key(text, "a", &Value::from(3)),
            r#"{"a": {"b": [1]}, "a": 3} "#
        );
        for broken in ["{\"a\":", "{\"a\": }", "{\"a", "/*", "\"", "é: /"] {
            set_key(broken, "a", &Value::from(1));
        }
    }

    #[test]
    fn runner_commands_are_added() {
        let one = add_runner_command(&template(), "cpp", "g++ \"$fileName\"").unwrap();
        let two = add_runner_command(&one, "python", "py").unwrap();
        let settings = Settings::parse(&two).unwrap();
        assert_eq!(settings.runner_commands["cpp"], "g++ \"$fileName\"");
        assert_eq!(settings.runner_commands["python"], "py");
        assert!(two.contains("// The run button."));
    }

    #[test]
    fn state_round_trips_and_limits_recents() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("nested/state.json");
        let mut state = State::default();
        for i in 0..20 {
            state.remember_folder(Path::new(&format!("/p{i}")));
        }
        state.remember_folder(Path::new("/p10"));
        assert_eq!(state.recent.len(), 15);
        assert_eq!(state.recent[0], Path::new("/p10"));
        state.save(&path)?;
        assert_eq!(State::load(&path), state);
        assert_eq!(State::load(Path::new("/does/not/exist")), State::default());
        Ok(())
    }

    #[test]
    fn windows_do_not_overwrite_what_others_remember() {
        let mut before = State::default();
        before.remember_folder(Path::new("/old"));
        before.remember_folder(Path::new("/removed"));
        let session = |file: &str| OpenFiles {
            files: vec![file.into()],
            active: None,
        };
        before.sessions.insert("/old".into(), session("a"));

        let mut saved = before.clone();
        saved.remember_folder(Path::new("/theirs"));
        saved.sessions.insert("/theirs".into(), session("b"));
        saved.trusted_publishers.push("them".into());
        saved.panel_height = Some(1.0);

        let mut own = before.clone();
        own.recent.retain(|p| p != Path::new("/removed"));
        own.remember_folder(Path::new("/mine"));
        own.sessions.insert("/old".into(), session("c"));
        own.trusted_publishers.push("me".into());
        own.merge(&before, saved.clone());

        let recent: Vec<_> = own.recent.iter().filter_map(|p| p.to_str()).collect();
        assert_eq!(recent, ["/mine", "/theirs", "/old"]);
        assert_eq!(own.last_folder.as_deref(), Some(Path::new("/mine")));
        assert_eq!(own.sessions[Path::new("/old")], session("c"));
        assert_eq!(own.sessions[Path::new("/theirs")], session("b"));
        assert_eq!(own.trusted_publishers, ["me", "them"]);
        assert_eq!(own.panel_height, Some(1.0));

        // Nothing was done here, so everything is as the others left it.
        let mut idle = before.clone();
        idle.merge(&before, saved.clone());
        assert_eq!(idle, saved);
    }
}
