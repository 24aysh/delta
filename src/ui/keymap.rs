//! Keybindings: VS Code's defaults for the system, and the user's own from `keybindings.json`.

use egui::{Key, Modifiers};
use serde_json::Value;

use super::commands::{Cmd, DEFAULTS, ON_WINDOWS};
use crate::core::settings::strip_jsonc;

/// Where a keybinding applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    /// Everywhere, even while a terminal has the keyboard.
    Always,
    /// Everywhere except in a terminal, where the shell gets the key.
    Workbench,
    /// Only while a text editor has the keyboard.
    Editor,
    /// Only while the editor of a Markdown file has the keyboard.
    Markdown,
    /// Only while a terminal has the keyboard.
    Terminal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stroke {
    pub mods: Modifiers,
    pub key: Key,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub command: Cmd,
    /// First half of a chord such as Ctrl+K Ctrl+T.
    pub prefix: Option<Stroke>,
    pub stroke: Stroke,
    pub when: When,
}

pub const TEMPLATE: &str = r#"// Your own keybindings, in the format of VS Code. They win over the defaults.
// "Preferences: Open Default Keyboard Shortcuts (JSON)" lists all commands with their keys.
// A minus in front of a command takes its default key away.
[
    // { "key": "ctrl+k ctrl+f", "command": "editor.action.formatDocument" },
    // { "key": "ctrl+q", "command": "-workbench.action.quit" }
]
"#;

/// Names of keys in `keybindings.json` and what menus call them.
const KEYS: &[(&str, Key, &str)] = &[
    ("up", Key::ArrowUp, "UpArrow"),
    ("down", Key::ArrowDown, "DownArrow"),
    ("left", Key::ArrowLeft, "LeftArrow"),
    ("right", Key::ArrowRight, "RightArrow"),
    ("pageup", Key::PageUp, "PageUp"),
    ("pagedown", Key::PageDown, "PageDown"),
    ("home", Key::Home, "Home"),
    ("end", Key::End, "End"),
    ("insert", Key::Insert, "Insert"),
    ("delete", Key::Delete, "Delete"),
    ("backspace", Key::Backspace, "Backspace"),
    ("enter", Key::Enter, "Enter"),
    ("escape", Key::Escape, "Escape"),
    ("space", Key::Space, "Space"),
    ("tab", Key::Tab, "Tab"),
    ("`", Key::Backtick, "`"),
    ("-", Key::Minus, "-"),
    ("=", Key::Equals, "="),
    ("+", Key::Plus, "+"),
    ("[", Key::OpenBracket, "["),
    ("]", Key::CloseBracket, "]"),
    ("\\", Key::Backslash, "\\"),
    (";", Key::Semicolon, ";"),
    ("'", Key::Quote, "'"),
    (",", Key::Comma, ","),
    (".", Key::Period, "."),
    ("/", Key::Slash, "/"),
];

impl Stroke {
    /// Parses "ctrl+shift+p".
    fn parse(text: &str) -> Option<Self> {
        let mut rest = text.trim();
        let mut mods = Modifiers::NONE;
        while let Some((name, tail)) = rest.split_once('+').filter(|(_, tail)| !tail.is_empty()) {
            match name {
                "ctrl" => mods.ctrl = true,
                "shift" => mods.shift = true,
                "alt" => mods.alt = true,
                _ => return None,
            }
            rest = tail;
        }
        let key = match KEYS.iter().find(|(name, ..)| *name == rest) {
            Some((_, key, _)) => *key,
            // Letters, digits and function keys.
            None => Key::from_name(&rest.to_uppercase())?,
        };
        Some(Self { mods, key })
    }

    fn write(self, modifiers: [&str; 3], key: impl Fn(Key) -> String) -> String {
        let on = [self.mods.ctrl, self.mods.shift, self.mods.alt];
        let mods = modifiers
            .iter()
            .zip(on)
            .filter(|(_, on)| *on)
            .map(|(name, _)| *name);
        mods.collect::<String>() + &key(self.key)
    }

    /// As menus show it.
    pub fn label(self) -> String {
        self.write(["Ctrl+", "Shift+", "Alt+"], |key| {
            let named = KEYS.iter().find(|(_, k, _)| *k == key);
            named.map_or(key.name(), |(.., label)| label).to_owned()
        })
    }

    /// As `keybindings.json` has it.
    fn code(self) -> String {
        self.write(["ctrl+", "shift+", "alt+"], |key| {
            let named = KEYS.iter().find(|(_, k, _)| *k == key);
            named.map_or_else(
                || key.name().to_lowercase(),
                |(name, ..)| (*name).to_owned(),
            )
        })
    }

    /// Whether a key press is this stroke. Punctuation also matches by physical position, because
    /// Shift changes the character it produces.
    pub fn matches(self, key: Key, physical: Option<Key>, mods: Modifiers) -> bool {
        let same_mods = (mods.ctrl || mods.command) == self.mods.ctrl
            && mods.shift == self.mods.shift
            && mods.alt == self.mods.alt;
        let positional = matches!(
            self.key,
            Key::Backtick
                | Key::Backslash
                | Key::Slash
                | Key::Minus
                | Key::Equals
                | Key::Comma
                | Key::Period
                | Key::Semicolon
                | Key::Quote
                | Key::OpenBracket
                | Key::CloseBracket
                | Key::Num0
                | Key::Num5
        );
        same_mods && (key == self.key || (positional && physical == Some(self.key)))
    }
}

impl Binding {
    fn join(&self, part: impl Fn(Stroke) -> String) -> String {
        match self.prefix {
            Some(prefix) => format!("{} {}", part(prefix), part(self.stroke)),
            None => part(self.stroke),
        }
    }

    pub fn label(&self) -> String {
        self.join(Stroke::label)
    }

    pub fn code(&self) -> String {
        self.join(Stroke::code)
    }
}

fn parse_keys(text: &str) -> Option<(Option<Stroke>, Stroke)> {
    let text = text.to_lowercase();
    let mut parts = text.split_whitespace().map(Stroke::parse);
    match (parts.next(), parts.next(), parts.next()) {
        (Some(only), None, _) => Some((None, only?)),
        (Some(first), Some(second), None) => Some((Some(first?), second?)),
        _ => None,
    }
}

/// All keybindings, the ones that win first.
#[derive(Clone, Debug)]
pub struct Keymap {
    bindings: Vec<Binding>,
}

fn defaults(windows: bool) -> Vec<Binding> {
    let own = if windows { ON_WINDOWS } else { &[] };
    let is_replaced = |b: &&Binding| own.iter().any(|o| o.command == b.command);
    let others = DEFAULTS.iter().filter(|b| !is_replaced(b));
    own.iter().chain(others).cloned().collect()
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            bindings: defaults(cfg!(windows)),
        }
    }
}

impl Keymap {
    /// The defaults with the user's changes on top, and what is wrong with those.
    pub fn with_user(text: &str) -> (Self, Vec<String>) {
        let mut map = Self::default();
        let mut problems = Vec::new();
        let clean = strip_jsonc(text);
        if clean.trim().is_empty() {
            return (map, problems);
        }
        let rules: Vec<Value> = match serde_json::from_str(&clean) {
            Ok(rules) => rules,
            Err(e) => return (map, vec![format!("keybindings.json is not valid: {e}")]),
        };
        for rule in rules {
            let text = |name: &str| rule.get(name).and_then(Value::as_str);
            let Some(id) = text("command") else { continue };
            let (removes, id) = match id.strip_prefix('-') {
                Some(id) => (true, id),
                None => (false, id),
            };
            let Some(command) = Cmd::by_id(id) else {
                problems.push(format!("keybindings.json: Delta has no command {id}"));
                continue;
            };
            let keys = text("key").map(parse_keys);
            if removes {
                map.bindings.retain(|b| {
                    let same_key = keys.is_none_or(|k| k == Some((b.prefix, b.stroke)));
                    b.command != command || !same_key
                });
                continue;
            }
            let Some(Some((prefix, stroke))) = keys else {
                let key = text("key").unwrap_or_default();
                problems.push(format!("keybindings.json: \"{key}\" is not a key"));
                continue;
            };
            let usual = map
                .bindings
                .iter()
                .find(|b| b.command == command)
                .map(|b| b.when);
            let when = match text("when") {
                Some(when) if when.contains("!terminalFocus") => When::Workbench,
                Some(when) if when.contains("terminalFocus") => When::Terminal,
                Some(when) if when.contains("editorLangId") && when.contains("markdown") => {
                    When::Markdown
                }
                Some(when) if when.contains("editorTextFocus") || when.contains("editorFocus") => {
                    When::Editor
                }
                _ => usual.unwrap_or(When::Workbench),
            };
            // The key does not do its old job any longer, so menus should not show it there.
            map.bindings
                .retain(|b| (b.prefix, b.stroke) != (prefix, stroke) || b.when != when);
            let binding = Binding {
                command,
                prefix,
                stroke,
                when,
            };
            map.bindings.insert(0, binding);
        }
        (map, problems)
    }

    /// The key of a command as shown in menus, or an empty string.
    pub fn label(&self, command: Cmd) -> String {
        match command {
            // These arrive as clipboard events, not as keys.
            Cmd::Cut => return "Ctrl+X".into(),
            Cmd::Copy => return "Ctrl+C".into(),
            Cmd::Paste => return "Ctrl+V".into(),
            _ => {}
        }
        self.binding(command)
            .map(Binding::label)
            .unwrap_or_default()
    }

    pub fn binding(&self, command: Cmd) -> Option<&Binding> {
        self.bindings.iter().find(|b| b.command == command)
    }

    /// The command for a key press, which may be the second half of a chord.
    pub fn find(
        &self,
        prefix: Option<Stroke>,
        pressed: impl Fn(Stroke) -> bool,
        allowed: impl Fn(When) -> bool,
    ) -> Option<Cmd> {
        let general = |b: &&Binding| matches!(b.when, When::Always | When::Workbench);
        let mut hits = self
            .bindings
            .iter()
            .filter(|b| b.prefix == prefix && pressed(b.stroke) && allowed(b.when));
        // What a key does in the editor or terminal goes before what it does everywhere.
        let first = hits.clone().find(|b| !general(b)).or_else(|| hits.next());
        first.map(|b| b.command)
    }

    /// The chord that a key press begins.
    pub fn chord(&self, pressed: impl Fn(Stroke) -> bool) -> Option<Stroke> {
        self.bindings
            .iter()
            .filter_map(|b| b.prefix)
            .find(|p| pressed(*p))
    }

    /// Every command with its keys, in the format of `keybindings.json`.
    pub fn listing() -> String {
        let defaults = defaults(cfg!(windows));
        let mut out = String::from("// The default keybindings of Delta\n[\n");
        for binding in &defaults {
            let when = match binding.when {
                When::Always => "",
                When::Workbench => r#", "when": "!terminalFocus""#,
                When::Editor => r#", "when": "editorTextFocus""#,
                When::Markdown => r#", "when": "editorLangId == 'markdown'""#,
                When::Terminal => r#", "when": "terminalFocus""#,
            };
            let key = Value::from(binding.code());
            let id = Value::from(binding.command.id());
            out.push_str(&format!(
                "    {{ \"key\": {key}, \"command\": {id}{when} }},\n"
            ));
        }
        out.push_str("]\n\n// Commands without a key:\n");
        for command in Cmd::ALL {
            if !defaults.iter().any(|b| b.command == *command) {
                out.push_str(&format!("// - {}\n", command.id()));
            }
        }
        out
    }
}

/// Adds a rule to the text of `keybindings.json`, ready to be changed.
pub fn add_rule(text: &str, key: &str, command: Cmd) -> String {
    let (key, id) = (Value::from(key), Value::from(command.id()));
    let rule = format!("    {{ \"key\": {key}, \"command\": {id} }}");
    // The last bracket outside of comments closes the list.
    let clean = strip_jsonc(text);
    let close = text.rfind(']').filter(|_| clean.trim_end().ends_with(']'));
    let Some(close) = close else {
        return format!("[\n{rule}\n]\n");
    };
    let before = text[..close].trim_end();
    let empty = clean.trim() == "[]" || clean.split_whitespace().collect::<String>() == "[]";
    // A comma may not follow a comment, so it goes on its own line if there is one.
    let last = before.lines().last().unwrap_or_default();
    let comma = match (empty, last.contains("//")) {
        (true, _) => "",
        (false, true) => "\n    ,",
        (false, false) if last.ends_with(',') => "",
        (false, false) => ",",
    };
    format!("{before}{comma}\n{rule}\n{}", &text[close..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(mods: Modifiers, key: Key) -> impl Fn(Stroke) -> bool {
        move |s| s.matches(key, None, mods)
    }

    #[test]
    fn defaults_do_not_clash() {
        let overlap = |a: When, b: When| match (a, b) {
            (When::Terminal, When::Workbench | When::Editor | When::Markdown)
            | (When::Workbench | When::Editor | When::Markdown, When::Terminal) => false,
            // The terminal gets its own meaning of a key that works everywhere else.
            (When::Terminal, When::Always) | (When::Always, When::Terminal) => false,
            _ => true,
        };
        for bindings in [defaults(false), defaults(true)] {
            for (i, a) in bindings.iter().enumerate() {
                for b in &bindings[i + 1..] {
                    assert!(
                        (a.prefix, a.stroke) != (b.prefix, b.stroke) || !overlap(a.when, b.when),
                        "{:?} and {:?} share {}",
                        a.command,
                        b.command,
                        a.label()
                    );
                }
            }
        }
        let key_of = |windows| {
            let all = defaults(windows);
            let format = all.iter().find(|b| b.command == Cmd::Format).unwrap();
            format.label()
        };
        assert_eq!(
            (key_of(false), key_of(true)),
            ("Ctrl+Shift+I".into(), "Shift+Alt+F".into())
        );
    }

    #[test]
    fn labels_and_codes_read_like_vs_code() {
        let map = Keymap::default();
        assert_eq!(map.label(Cmd::CommandPalette), "Ctrl+Shift+P");
        assert_eq!(map.label(Cmd::ColorTheme), "Ctrl+K Ctrl+T");
        assert_eq!(map.label(Cmd::ToggleTerminal), "Ctrl+`");
        assert_eq!(map.label(Cmd::ToggleAutoSave), "");
        for binding in &map.bindings {
            let parsed = parse_keys(&binding.code());
            assert_eq!(
                parsed,
                Some((binding.prefix, binding.stroke)),
                "{}",
                binding.code()
            );
        }
    }

    #[test]
    fn folder_chords_work() {
        let map = Keymap::default();
        let ctrl_k = map.chord(press(Modifiers::CTRL, Key::K));
        assert!(ctrl_k.is_some());
        let second = |mods, key| map.find(ctrl_k, press(mods, key), |_| true);
        assert_eq!(second(Modifiers::CTRL, Key::O), Some(Cmd::OpenFolder));
        assert_eq!(second(Modifiers::CTRL, Key::F), Some(Cmd::CloseFolder));
        assert_eq!(second(Modifiers::NONE, Key::F), Some(Cmd::CloseFolder));
    }

    #[test]
    fn shifted_punctuation_matches_by_position() {
        let new_terminal = Stroke {
            mods: Modifiers::CTRL | Modifiers::SHIFT,
            key: Key::Backtick,
        };
        let mods = Modifiers {
            ctrl: true,
            shift: true,
            command: true,
            ..Default::default()
        };
        assert!(new_terminal.matches(Key::Questionmark, Some(Key::Backtick), mods));
        assert!(!new_terminal.matches(Key::Backtick, None, Modifiers::CTRL));
    }

    #[test]
    fn user_rules_win() {
        let text = r#"[ // mine
            { "key": "ctrl+k ctrl+f", "command": "workbench.action.quickOpen" },
            { "key": "ctrl+shift+/", "command": "workbench.action.files.save", "when": "terminalFocus" },
            { "command": "-workbench.action.quit" },
            { "key": "ctrl+what", "command": "undo" },
            { "key": "ctrl+u", "command": "no.such.command" },
        ]"#;
        let (map, problems) = Keymap::with_user(text);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert_eq!(map.label(Cmd::QuickOpen), "Ctrl+K Ctrl+F");
        assert_eq!(map.label(Cmd::Quit), "");
        let ctrl_k = map.chord(press(Modifiers::CTRL, Key::K));
        let found = map.find(ctrl_k, press(Modifiers::CTRL, Key::F), |_| true);
        assert_eq!(found, Some(Cmd::QuickOpen));
        assert!(Keymap::with_user("{").1.len() == 1 && Keymap::with_user(TEMPLATE).1.is_empty());
        assert!(Keymap::with_user(&Keymap::listing()).1.is_empty());
    }

    #[test]
    fn rules_are_added_to_the_file() {
        let mut text = String::new();
        for start in [
            "",
            "[]",
            TEMPLATE,
            "[\n    { \"key\": \"f7\", \"command\": \"undo\" } // x\n]",
        ] {
            text = start.to_owned();
            for key in ["f8", "f9"] {
                text = add_rule(&text, key, Cmd::Save);
            }
            let (map, problems) = Keymap::with_user(&text);
            assert!(problems.is_empty(), "{problems:?}\n{text}");
            assert_eq!(map.label(Cmd::Save), "F9", "{text}");
        }
        assert!(text.contains("undo"));
    }
}
