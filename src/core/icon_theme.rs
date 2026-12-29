//! File icon themes in VS Code's format: which picture or glyph belongs to a file or folder.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs::File;
use std::io::Read as _;
use std::marker::PhantomData;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result, bail, ensure};
use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};

use super::settings::strip_jsonc;

const MAX_SIZE: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    /// An SVG or PNG file.
    Image(Arc<Path>),
    Glyph {
        /// Position in [`IconTheme::fonts`].
        font: usize,
        character: char,
        /// `None` takes the color of the text next to it.
        color: Option<[u8; 3]>,
    },
}

#[derive(Debug)]
pub struct IconTheme {
    icons: Vec<Icon>,
    /// Icons by the [`Key`] of a name. Themes have thousands of names, and keeping only their hashes
    /// saves most of the memory. With 64 bits, two names practically never share one.
    names: HashMap<u64, u32>,
    /// Font files of the glyphs. The path is empty for a web font, which no icon here uses.
    pub fonts: Vec<PathBuf>,
    /// The theme wants no arrows next to folders.
    pub hides_arrows: bool,
}

// ----- lookup -----------------------------------------------------------------------------------

/// The lists of a theme. The empty name stands for what is in none of them.
#[derive(Clone, Copy)]
enum List {
    File,
    Extension,
    Language,
    Folder,
    OpenFolder,
    RootFolder,
    OpenRootFolder,
}

/// Hash (FNV-1a) of a list and a name in lower case. It is made without building the name first.
#[derive(Clone, Copy)]
struct Key(u64);

impl Key {
    fn new(list: List, light: bool) -> Self {
        Self(0xCBF2_9CE4_8422_2325).byte(list as u8 * 2 + u8::from(light))
    }

    fn byte(self, byte: u8) -> Self {
        Self((self.0 ^ u64::from(byte)).wrapping_mul(0x100_0000_01B3))
    }

    fn text(self, text: &str) -> Self {
        text.chars().fold(self, |key, c| {
            if c.is_ascii() {
                return key.byte(c.to_ascii_lowercase() as u8);
            }
            let mut buffer = [0; 4];
            let lower = c.to_lowercase();
            lower.fold(key, |key, c| {
                c.encode_utf8(&mut buffer).bytes().fold(key, Self::byte)
            })
        })
    }
}

impl IconTheme {
    /// Icon of a file. `language` is its VS Code language id.
    pub fn file(&self, path: &Path, language: &str, light: bool) -> Option<&Icon> {
        let find = |list, name: &[&str]| self.find(list, light, name);
        let (parent, name) = last_names(path);
        // The longest extension first, so that "d.ts" wins over "ts".
        let extension = || {
            let extensions = name.match_indices('.').map(|(i, _)| &name[i + 1..]);
            extensions.filter(|e| !e.is_empty()).find_map(|extension| {
                find(List::Extension, &[&parent, "/", extension])
                    .or_else(|| find(List::Extension, &[extension]))
            })
        };
        find(List::File, &[&parent, "/", &name])
            .or_else(|| find(List::File, &[&name]))
            .or_else(extension)
            .or_else(|| find(List::Language, &[language]))
            .or_else(|| (language == "jsonc").then(|| find(List::Language, &["json"]))?)
            .or_else(|| find(List::File, &[]))
    }

    /// Icon of a folder. `root` is for the folders that are opened in the window.
    pub fn folder(&self, path: &Path, open: bool, root: bool, light: bool) -> Option<&Icon> {
        let lists: &[List] = match (root, open) {
            (false, false) => &[List::Folder],
            (false, true) => &[List::OpenFolder, List::Folder],
            (true, false) => &[List::RootFolder, List::Folder],
            (true, true) => &[
                List::OpenRootFolder,
                List::OpenFolder,
                List::RootFolder,
                List::Folder,
            ],
        };
        let find = |list, name: &[&str]| self.find(list, light, name);
        let (parent, name) = last_names(path);
        // The names of ordinary folders are not meant for the root.
        let is_named =
            |list: &&List| !root || matches!(list, List::RootFolder | List::OpenRootFolder);
        let mut named = lists.iter().filter(is_named).copied();
        named
            .find_map(|list| find(list, &[&parent, "/", &name]).or_else(|| find(list, &[&name])))
            .or_else(|| lists.iter().find_map(|list| find(*list, &[])))
    }

    /// What the theme says for light color themes goes first there.
    fn find(&self, list: List, light: bool, name: &[&str]) -> Option<&Icon> {
        let get = |light| {
            let key = name
                .iter()
                .fold(Key::new(list, light), |key, part| key.text(part));
            self.names.get(&key.0)
        };
        let icon = if light {
            get(true).or_else(|| get(false))
        } else {
            get(false)
        };
        self.icons.get(*icon? as usize)
    }
}

/// Names of the folder that something is in and of itself.
fn last_names(path: &Path) -> (Cow<'_, str>, Cow<'_, str>) {
    fn name(path: &Path) -> Option<Cow<'_, str>> {
        path.file_name().map(OsStr::to_string_lossy)
    }
    (
        path.parent().and_then(name).unwrap_or_default(),
        name(path).unwrap_or_default(),
    )
}

// ----- reading ----------------------------------------------------------------------------------

/// Text that is only copied out of the file if it contains escapes.
#[derive(Deserialize, PartialEq, Eq, Hash)]
#[serde(transparent)]
struct Text<'a>(#[serde(borrow)] Cow<'a, str>);

/// The entries of an object, which nothing is looked up in.
struct Entries<'a, T>(Vec<(Text<'a>, T)>);

impl<T> Default for Entries<'_, T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<'de: 'a, 'a, T: Deserialize<'de>> Deserialize<'de> for Entries<'a, T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Collect<'a, T>(PhantomData<(&'a (), T)>);
        impl<'de: 'a, 'a, T: Deserialize<'de>> Visitor<'de> for Collect<'a, T> {
            type Value = Entries<'a, T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    out.push(entry);
                }
                Ok(Entries(out))
            }
        }
        deserializer.deserialize_map(Collect(PhantomData))
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Raw<'a> {
    #[serde(borrow)]
    icon_definitions: Entries<'a, Definition<'a>>,
    fonts: Vec<Font>,
    hides_explorer_arrows: bool,
    light: Section<'a>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Definition<'a> {
    #[serde(borrow)]
    icon_path: Option<Text<'a>>,
    font_character: Option<String>,
    font_color: Option<String>,
    font_id: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Font {
    id: String,
    src: Vec<FontFile>,
}

#[derive(Deserialize)]
struct FontFile {
    path: String,
}

/// The names of definitions by what they are for: once for all color themes, and once more in
/// "light".
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Section<'a> {
    #[serde(borrow)]
    file: Option<Text<'a>>,
    folder: Option<Text<'a>>,
    folder_expanded: Option<Text<'a>>,
    root_folder: Option<Text<'a>>,
    root_folder_expanded: Option<Text<'a>>,
    file_names: Entries<'a, Text<'a>>,
    file_extensions: Entries<'a, Text<'a>>,
    language_ids: Entries<'a, Text<'a>>,
    folder_names: Entries<'a, Text<'a>>,
    folder_names_expanded: Entries<'a, Text<'a>>,
    root_folder_names: Entries<'a, Text<'a>>,
    root_folder_names_expanded: Entries<'a, Text<'a>>,
}

impl IconTheme {
    pub fn load(json: &Path) -> Result<Self> {
        let context = || format!("could not read {}", json.display());
        let mut text = String::new();
        let file = File::open(json).with_context(context)?;
        file.take(MAX_SIZE)
            .read_to_string(&mut text)
            .with_context(context)?;
        let folder = json.parent().unwrap_or(json);
        // Comments are allowed but rare, and removing them takes longer than all the rest.
        Self::parse(&text, folder)
            .or_else(|_| Self::parse(&strip_jsonc(&text), folder))
            .with_context(|| format!("could not use the icon theme {}", json.display()))
    }

    fn parse(text: &str, folder: &Path) -> Result<Self> {
        let text = text.trim_start_matches('\u{FEFF}');
        // Two passes, as reading both kinds of entries from one object would copy all of them.
        let raw: Raw<'_> = serde_json::from_str(text).context("not a valid file")?;
        let dark: Section<'_> = serde_json::from_str(text).context("not a valid file")?;

        let mut icons = Vec::with_capacity(raw.icon_definitions.0.len());
        let mut ids = HashMap::with_capacity(icons.capacity());
        for (id, definition) in &raw.icon_definitions.0 {
            if let Some(icon) = read_icon(definition, &raw.fonts, folder) {
                ids.insert(&*id.0, icons.len() as u32);
                icons.push(icon);
            }
        }
        if icons.is_empty() {
            let has_glyphs = raw
                .icon_definitions
                .0
                .iter()
                .any(|(_, d)| d.font_character.is_some());
            ensure!(
                !has_glyphs,
                "its icons are in a web font (WOFF), which Delta cannot read"
            );
            bail!("it has no icons that Delta can show");
        }

        let mut names = HashMap::with_capacity(dark.len() + raw.light.len());
        for (section, light) in [(&dark, false), (&raw.light, true)] {
            section.for_each(|list, name, id| {
                if let Some(icon) = ids.get(id) {
                    names.insert(Key::new(list, light).text(name).0, *icon);
                }
            });
        }
        let fonts = raw
            .fonts
            .iter()
            .map(|f| font_path(f, folder).unwrap_or_default());
        Ok(Self {
            icons,
            names,
            fonts: fonts.collect(),
            hides_arrows: raw.hides_explorer_arrows,
        })
    }
}

impl Section<'_> {
    fn lists(&self) -> [(List, &Entries<'_, Text<'_>>); 7] {
        [
            (List::File, &self.file_names),
            (List::Extension, &self.file_extensions),
            (List::Language, &self.language_ids),
            (List::Folder, &self.folder_names),
            (List::OpenFolder, &self.folder_names_expanded),
            (List::RootFolder, &self.root_folder_names),
            (List::OpenRootFolder, &self.root_folder_names_expanded),
        ]
    }

    fn len(&self) -> usize {
        self.lists()
            .iter()
            .map(|(_, entries)| entries.0.len())
            .sum()
    }

    fn for_each(&self, mut each: impl FnMut(List, &str, &str)) {
        for (list, entries) in self.lists() {
            for (name, id) in entries.0.iter().filter(|(name, _)| !name.0.is_empty()) {
                each(list, &name.0, &id.0);
            }
        }
        for (list, id) in [
            (List::File, &self.file),
            (List::Folder, &self.folder),
            (List::OpenFolder, &self.folder_expanded),
            (List::RootFolder, &self.root_folder),
            (List::OpenRootFolder, &self.root_folder_expanded),
        ] {
            if let Some(id) = id {
                each(list, "", &id.0);
            }
        }
    }
}

fn read_icon(definition: &Definition<'_>, fonts: &[Font], folder: &Path) -> Option<Icon> {
    if let Some(path) = &definition.icon_path {
        let path = resolve(folder, &path.0);
        return has_extension(&path, &["svg", "png"]).then(|| Icon::Image(path.into()));
    }
    let character = definition.font_character.as_deref()?;
    let font = match &definition.font_id {
        Some(id) => fonts.iter().position(|f| f.id == *id)?,
        None => 0,
    };
    font_path(fonts.get(font)?, folder)?;
    Some(Icon::Glyph {
        font,
        character: match character.strip_prefix('\\') {
            Some(hex) => char::from_u32(u32::from_str_radix(hex.trim(), 16).ok()?)?,
            None => character.chars().next()?,
        },
        color: definition.font_color.as_deref().and_then(parse_color),
    })
}

fn font_path(font: &Font, folder: &Path) -> Option<PathBuf> {
    let mut paths = font.src.iter().map(|file| resolve(folder, &file.path));
    paths.find(|path| has_extension(path, &["ttf", "otf"]))
}

fn has_extension(path: &Path, allowed: &[&str]) -> bool {
    let extension = path.extension().and_then(OsStr::to_str).unwrap_or_default();
    allowed.iter().any(|a| extension.eq_ignore_ascii_case(a))
}

/// Joins without "." and "..", so that one file always has the same path.
fn resolve(folder: &Path, relative: &str) -> PathBuf {
    let mut out = folder.to_path_buf();
    for part in Path::new(relative).components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    out
}

/// Reads "#rgb", "#rrggbb" or "#rrggbbaa".
fn parse_color(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#')?;
    let value = u32::from_str_radix(digits, 16).ok()?;
    let [_, r, g, b] = match digits.len() {
        3 => [value >> 8, value >> 4, value]
            .iter()
            .fold(0, |out, digit| (out << 8) | ((digit & 0xF) * 0x11)),
        6 => value,
        8 => value >> 8,
        _ => return None,
    }
    .to_be_bytes();
    Some([r, g, b])
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEME: &str = r##"{
        "iconDefinitions": {
            "file": {"iconPath": "./../icons/file.svg"}, "ts": {"iconPath": "ts.svg"},
            "dts": {"iconPath": "d\u002Ets.svg"}, "npm": {"iconPath": "npm.PNG"},
            "py": {"iconPath": "py.svg"}, "py_light": {"iconPath": "py_light.svg"},
            "flow": {"iconPath": "flow.svg"}, "json": {"iconPath": "json.svg"},
            "dir": {"iconPath": "dir.svg"}, "dir_open": {"iconPath": "dir_open.svg"},
            "src": {"iconPath": "src.svg"}, "src_open": {"iconPath": "src_open.svg"},
            "root": {"iconPath": "root.svg"}, "bad": {"iconPath": "/dev/zero"}
        },
        "file": "file", "folder": "dir", "folderExpanded": "dir_open", "rootFolder": "root",
        "fileNames": {"Package.json": "npm", "ÄÖ": "npm"},
        "fileExtensions": {"ts": "ts", "d.ts": "dts", "py": "py", "x": "missing", "bad": "bad"},
        "languageIds": {"typescript": "ts", "python": "py", "json": "json"},
        "folderNames": {"src": "src", ".github/workflows": "flow", "docs": "src"},
        "folderNamesExpanded": {"src": "src_open"},
        "light": {"fileExtensions": {"py": "py_light"}, "file": "json"},
        "hidesExplorerArrows": true
    }"##;

    fn name(icon: Option<&Icon>) -> &str {
        match icon {
            Some(Icon::Image(path)) => path.file_stem().unwrap().to_str().unwrap(),
            _ => "none",
        }
    }

    #[test]
    fn files_are_matched_like_in_vscode() {
        let theme = IconTheme::parse(THEME, Path::new("/t/dist")).unwrap();
        let dark = |path: &str, language: &str| name(theme.file(Path::new(path), language, false));
        assert_eq!(dark("/a/PACKAGE.JSON", "json"), "npm");
        assert_eq!(dark("/a/äö", "plaintext"), "npm");
        assert_eq!(dark("/a/lib.d.ts", "typescript"), "d.ts");
        assert_eq!(dark("/a/lib.es5.TS", "typescript"), "ts");
        assert_eq!(dark("SConstruct", "python"), "py");
        assert_eq!(dark("a.jsonc", "jsonc"), "json");
        assert_eq!(
            dark("a.x", "plaintext"),
            "file",
            "a missing definition is no match"
        );
        assert_eq!(dark("a.bad", "plaintext"), "file", "only pictures are used");
        assert_eq!(
            (dark("", ""), dark("..", ""), dark("a.", "")),
            ("file", "file", "file")
        );
        let light = |path: &str| name(theme.file(Path::new(path), "plaintext", true));
        assert_eq!(
            (light("a.py"), light("a.ts"), light("a")),
            ("py_light", "ts", "json")
        );
        let icon = theme.file(Path::new("a"), "", false);
        assert_eq!(
            icon,
            Some(&Icon::Image(Path::new("/t/icons/file.svg").into()))
        );
        assert!(theme.hides_arrows);
    }

    #[test]
    fn folders_are_matched_like_in_vscode() {
        let theme = IconTheme::parse(THEME, Path::new("/t")).unwrap();
        let of = |path: &str, open, root| name(theme.folder(Path::new(path), open, root, false));
        assert_eq!(
            (of("/a/src", false, false), of("/a/SRC", true, false)),
            ("src", "src_open")
        );
        assert_eq!(
            (of("/a/docs", true, false), of("/a/b", true, false)),
            ("src", "dir_open")
        );
        assert_eq!(
            (of("/a/b", false, false), of("/", false, false)),
            ("dir", "dir")
        );
        assert_eq!(of("/a/.github/workflows", false, false), "flow");
        assert_eq!(of("/a/workflows", false, false), "dir");
        assert_eq!(
            (of("/src", false, true), of("/src", true, true)),
            ("root", "dir_open")
        );
    }

    #[test]
    fn fonts_need_a_format_that_can_be_drawn() {
        let theme = |file: &str| {
            let text = format!(
                r##"{{ // Comments are fine.
                "fonts": [{{"id": "f", "src": [{{"path": "./{file}", "format": "x"}}]}}],
                "iconDefinitions": {{"a": {{"fontCharacter": "\\E001", "fontColor": "#1a2"}},
                    "b": {{"fontCharacter": "b", "fontId": "f", "fontColor": "#01020304"}},
                    "c": {{"fontCharacter": "\\zz"}}, "d": {{}}}},
                "file": "a", "folder": "b", }}"##
            );
            IconTheme::parse(&strip_jsonc(&text), Path::new("/t"))
        };
        let good = theme("f.ttf").unwrap();
        assert_eq!(good.fonts, [Path::new("/t/f.ttf")]);
        let glyph = |character, color| Icon::Glyph {
            font: 0,
            character,
            color: Some(color),
        };
        let file = good.file(Path::new("x"), "", false);
        assert_eq!(file, Some(&glyph('\u{E001}', [0x11, 0xAA, 0x22])));
        assert_eq!(
            good.folder(Path::new("x"), false, false, true),
            Some(&glyph('b', [1, 2, 3]))
        );
        assert!(theme("f.woff").unwrap_err().to_string().contains("WOFF"));
        for bad in ["", "[]", "{}", r#"{"iconDefinitions": 3}"#] {
            assert!(IconTheme::parse(bad, Path::new("/t")).is_err(), "{bad}");
        }
    }
}
