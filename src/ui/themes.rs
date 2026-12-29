//! The color themes that can be chosen: the bundled ones and those of installed extensions.

use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::Value;

use super::app::{Action, App};
use super::extensions::{Filter, Request};
use super::quick::Quick;
use super::theme::{self, Info, Parts, THEMES, Theme};
use crate::core::extension::{Installed, ThemeFile};
use crate::core::platform;
use crate::core::settings::{DARK, LIGHT, strip_jsonc};

const MAX_SIZE: u64 = 8 * 1024 * 1024;
/// Theme files that include each other in a circle end here.
const MAX_INCLUDES: usize = 8;

/// A theme that is not loaded yet.
pub struct Choice {
    /// Value of the `workbench.colorTheme` setting.
    pub name: Arc<str>,
    label: Arc<str>,
    pub dark: bool,
    source: Source,
}

enum Source {
    Bundled(&'static Info),
    Extension {
        file: PathBuf,
        dir: PathBuf,
        extension: String,
    },
}

impl From<&'static Info> for Choice {
    fn from(info: &'static Info) -> Self {
        Self {
            name: info.name.into(),
            label: info.name.into(),
            dark: info.dark,
            source: Source::Bundled(info),
        }
    }
}

impl Choice {
    fn new(theme: &ThemeFile, extension: &Installed) -> Self {
        Self {
            name: theme.name.as_str().into(),
            label: theme.label.as_str().into(),
            dark: theme.dark,
            source: Source::Extension {
                file: extension.dir.join(&theme.path),
                dir: extension.dir.clone(),
                extension: extension.manifest.name.clone(),
            },
        }
    }

    fn load(&self) -> Result<Theme> {
        match &self.source {
            Source::Bundled(info) => Ok(Theme::load(info)),
            Source::Extension { file, dir, .. } => {
                let mut parts = Parts::new(self.dark);
                read(file, dir, 0, &mut parts)?;
                Ok(Theme::from_parts(Arc::clone(&self.name), parts))
            }
        }
    }

    /// The file it comes from, if it is not a bundled one.
    pub fn file(&self) -> Option<&Path> {
        match &self.source {
            Source::Bundled(_) => None,
            Source::Extension { file, .. } => Some(file),
        }
    }

    fn detail(&self) -> String {
        let kind = if self.dark { "dark" } else { "light" };
        match &self.source {
            Source::Bundled(_) => kind.to_owned(),
            Source::Extension { extension, .. } => format!("{kind}, {extension}"),
        }
    }
}

/// Reads a theme file from the folder of an extension, after the one that it builds on.
fn read(file: &Path, dir: &Path, depth: usize, parts: &mut Parts) -> Result<()> {
    ensure!(depth < MAX_INCLUDES, "its files include each other");
    let mut text = String::new();
    File::open(file)
        .and_then(|opened| opened.take(MAX_SIZE).read_to_string(&mut text))
        .with_context(|| format!("could not read {}", file.display()))?;
    let text = text.trim_start_matches('\u{FEFF}');
    // Removing comments costs more than reading a file that has none.
    let root: Value = serde_json::from_str(text)
        .or_else(|_| serde_json::from_str(&strip_jsonc(text)))
        .with_context(|| format!("{} is not valid", file.display()))?;
    if let Some(include) = root["include"].as_str() {
        let other = file.parent().unwrap_or(dir).join(include);
        let context = || format!("could not find {}", other.display());
        let other = platform::canonicalize(&other).with_context(context)?;
        let dir = platform::canonicalize(dir).with_context(context)?;
        ensure!(
            other.starts_with(&dir),
            "it includes a file outside of its extension"
        );
        read(&other, &dir, depth + 1, parts)?;
    }
    if let Some(file) = root["tokenColors"].as_str() {
        bail!("the colors for its code are in {file}, a format that Delta cannot read");
    }
    parts.add(&root);
    Ok(())
}

impl App {
    fn extension_themes(&self) -> impl Iterator<Item = Choice> {
        let enabled = self.extensions.store().all().iter().filter(|e| e.enabled);
        enabled.flat_map(|e| {
            e.manifest
                .themes
                .iter()
                .map(move |theme| Choice::new(theme, e))
        })
    }

    /// Looks a theme up by name, ignoring case. One that was installed goes before a bundled one.
    pub(super) fn find_theme(&self, name: &str) -> Option<Choice> {
        let name = name.trim().to_lowercase();
        let is_it = |c: &Choice| [&c.name, &c.label].iter().any(|n| n.to_lowercase() == name);
        self.extension_themes()
            .find(is_it)
            .or_else(|| theme::find(&name).map(Choice::from))
    }

    /// Loads a theme. If it cannot be used, tells why and takes the default.
    pub(super) fn load_theme(&mut self, name: &str) -> Theme {
        let choice = self.find_theme(name);
        self.extensions.theme_file = None;
        let Some(choice) = choice else {
            self.error(format!(
                "There is no color theme called \"{name}\". Its extension may be disabled or not \
                 installed."
            ));
            return Theme::load(&THEMES[0]);
        };
        match choice.load() {
            Ok(theme) => {
                self.extensions.theme_file = choice.file().map(Path::to_path_buf);
                theme
            }
            Err(e) => {
                self.error(format!("The color theme \"{name}\" cannot be used: {e:#}"));
                let default = THEMES.iter().find(|t| t.dark == choice.dark);
                Theme::load(default.unwrap_or(&THEMES[0]))
            }
        }
    }

    /// Opens the picker with all themes, or with those of one extension.
    pub(super) fn pick_theme(&mut self, extension: Option<&str>) {
        let mut choices: Vec<Choice> =
            match extension.and_then(|id| self.extensions.store().get(id)) {
                Some(e) => e
                    .manifest
                    .themes
                    .iter()
                    .map(|theme| Choice::new(theme, e))
                    .collect(),
                None => self.extension_themes().collect(),
            };
        if extension.is_none() {
            let is_new = |info: &&Info| choices.iter().all(|c| *c.name != *info.name);
            let bundled: Vec<Choice> = THEMES.iter().filter(is_new).map(Choice::from).collect();
            choices.extend(bundled);
            let is_default = |c: &Choice| [DARK, LIGHT].contains(&&*c.name);
            choices.sort_by_cached_key(|c| (!c.dark, !is_default(c), c.label.to_lowercase()));
        }
        let current = Arc::clone(&self.theme.name);
        let selected = choices.iter().position(|c| c.name == current).unwrap_or(0);
        let entries = choices
            .iter()
            .map(|c| {
                (
                    c.label.to_string(),
                    c.detail(),
                    Action::SetTheme(Arc::clone(&c.name)),
                )
            })
            .collect();
        let hint = "Select Color Theme (Up/Down Keys to Preview)";
        let mut quick = Quick::preview(hint, entries, selected, Action::SetTheme(current));
        if extension.is_none() {
            let browse = Action::Extension(Request::Browse(Filter::Themes));
            quick = quick.with_last("Browse Additional Color Themes...", browse);
        }
        self.quick = Some(quick);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Color32;

    fn load(files: &[(&str, &str)]) -> Result<Theme> {
        let dir = tempfile::tempdir()?;
        for (name, text) in files {
            let file = dir.path().join(name);
            std::fs::create_dir_all(file.parent().unwrap())?;
            std::fs::write(file, text)?;
        }
        let mut parts = Parts::new(true);
        read(&dir.path().join(files[0].0), dir.path(), 0, &mut parts)?;
        Ok(Theme::from_parts("Test".into(), parts))
    }

    #[test]
    fn files_of_extensions_are_read() {
        let theme = load(&[
            (
                "themes/child.json",
                r##"{ // The rest is in the other file.
                    "include": "../base.json",
                    "colors": {"editor.background": "#123", "foreground": null},
                    "tokenColors": [
                        {"scope": ["string", "comment, constant"], "settings": {"foreground": "#abc"}},
                        {"scope": "keyword", "settings": {"foreground": "#ffffff80"}},
                    ],
                }"##,
            ),
            (
                "base.json",
                r##"{
                    "colors": {
                        "editor.background": "#000000",
                        "editor.foreground": "#ff0000",
                        "foreground": "#00ff00",
                        "focusBorder": "#f00f"
                    },
                    "tokenColors": [
                        {"scope": "string", "settings": {"foreground": "#111111"}},
                        {"scope": "variable", "settings": {"foreground": "#222222"}}
                    ]
                }"##,
            ),
        ])
        .unwrap();
        assert_eq!(&*theme.name, "Test");
        assert_eq!(theme.editor_bg, Color32::from_rgb(0x11, 0x22, 0x33));
        assert_eq!(
            theme.foreground,
            Color32::RED,
            "a color that is taken away is derived again"
        );
        assert_eq!(theme.focus, Color32::RED);
        for scope in ["string", "comment", "constant"] {
            assert_eq!(theme.tokens.color_of(scope), [0xAA, 0xBB, 0xCC], "{scope}");
        }
        assert_eq!(theme.tokens.color_of("variable"), [0x22; 3]);
        let [r, g, b] = theme.tokens.color_of("keyword");
        assert!(
            r.abs_diff(0x88) < 3 && g.abs_diff(0x90) < 3 && b.abs_diff(0x99) < 3,
            "{r} {g} {b}"
        );
    }

    #[test]
    fn unusable_files_are_explained() {
        let problem = |files: &[(&str, &str)]| format!("{:#}", load(files).unwrap_err());
        assert!(problem(&[("a.json", "{ nope")]).contains("not valid"));
        assert!(problem(&[("a.json", r#"{"include": "b.json"}"#)]).contains("could not find"));
        assert!(problem(&[("a.json", r#"{"include": "a.json"}"#)]).contains("each other"));
        let other = std::env::current_exe().unwrap();
        let other = serde_json::json!({ "include": other }).to_string();
        assert!(problem(&[("a.json", &other)]).contains("outside"));
        let old = problem(&[("a.json", r#"{"tokenColors": "./old.tmTheme"}"#)]);
        assert!(old.contains("old.tmTheme"), "{old}");
    }
}
