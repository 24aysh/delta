//! Icons of files and folders, from the built-in theme or from an extension.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, ensure};
use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
use egui::{Align2, Color32, FontData, FontFamily, FontId, Painter, Pos2, Rect, Vec2};

use super::app::{Action, App, Message};
use super::extensions::{Event, Filter, Request};
use super::pictures::Pictures;
use super::quick::Quick;
use super::{draw, fonts, icons};
use crate::core::icon_theme::{Icon, IconTheme};
use crate::core::lang;
use crate::core::settings::SETI;

/// Icons that are remembered at most.
const MAX_KNOWN: usize = 4096;

/// What an icon is for.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum What {
    File,
    Folder { open: bool },
}

#[derive(Clone)]
enum Found {
    Nothing,
    Seti(char, Color32),
    Image(Arc<Path>),
    Glyph {
        font: usize,
        character: char,
        color: Option<Color32>,
    },
}

enum Kind {
    /// The theme of the settings is on its way.
    Loading,
    Seti,
    Nothing,
    Extension(Box<Loaded>),
}

/// An icon theme with what is needed to paint it.
pub struct Loaded {
    theme: IconTheme,
    /// Names for its font files, and their contents until egui has them.
    families: Vec<FontFamily>,
    fonts: Vec<FontInsert>,
    has_folders: bool,
}

/// The icon theme in use. It remembers which icon a path has.
pub struct FileIcons {
    /// Value of the setting that `kind` belongs to or will belong to.
    id: Option<Arc<str>>,
    kind: Kind,
    /// The file it comes from, if it is not built in.
    pub file: Option<PathBuf>,
    known: RefCell<HashMap<u64, Found>>,
    pictures: RefCell<Pictures>,
}

impl Default for FileIcons {
    fn default() -> Self {
        Self {
            id: None,
            kind: Kind::Loading,
            file: None,
            known: RefCell::default(),
            pictures: RefCell::default(),
        }
    }
}

/// The square for the icon with this center.
pub fn around(center: Pos2) -> Rect {
    Rect::from_center_size(center, Vec2::splat(16.0))
}

impl FileIcons {
    fn set(&mut self, kind: Kind) {
        self.kind = kind;
        self.known.take();
        self.pictures.take();
    }

    /// Whether files have icons, so that there is space for them.
    pub fn shows(&self) -> bool {
        !matches!(self.kind, Kind::Nothing)
    }

    /// Whether folders have icons too.
    pub fn has_folders(&self) -> bool {
        matches!(&self.kind, Kind::Extension(loaded) if loaded.has_folders)
    }

    /// Whether the theme wants no arrows next to folders.
    pub fn hides_arrows(&self) -> bool {
        matches!(&self.kind, Kind::Extension(loaded) if loaded.theme.hides_arrows)
    }

    /// Paints the icon of a file in a square of 16 points. `dark` tells about the color theme.
    pub fn file(&self, painter: &Painter, rect: Rect, path: &Path, dark: bool) {
        self.paint(painter, rect, path, What::File, dark);
    }

    pub fn folder(&self, painter: &Painter, rect: Rect, path: &Path, open: bool, dark: bool) {
        self.paint(painter, rect, path, What::Folder { open }, dark);
    }

    fn paint(&self, painter: &Painter, rect: Rect, path: &Path, what: What, dark: bool) {
        let mut hasher = DefaultHasher::new();
        path.as_os_str().as_encoded_bytes().hash(&mut hasher);
        (what, dark).hash(&mut hasher);
        let key = hasher.finish();
        let mut known = self.known.borrow_mut();
        if known.len() > MAX_KNOWN {
            known.clear();
        }
        let found = known
            .entry(key)
            .or_insert_with(|| self.find(path, what, dark));
        match found {
            Found::Nothing => {}
            Found::Seti(glyph, color) => {
                draw::file_icon(painter, rect.center(), (*glyph, *color));
            }
            Found::Image(file) => {
                self.pictures.borrow_mut().icon(painter, file, rect);
            }
            Found::Glyph {
                font,
                character,
                color,
            } => {
                let color = color.unwrap_or(painter.ctx().global_style().visuals.text_color());
                self.glyph(painter, rect, *font, *character, color);
            }
        }
    }

    fn find(&self, path: &Path, what: What, dark: bool) -> Found {
        let theme = match (&self.kind, what) {
            (Kind::Extension(loaded), _) => &loaded.theme,
            (Kind::Seti, What::File) => {
                let (glyph, color) = icons::for_file(path, dark);
                return Found::Seti(glyph, color);
            }
            _ => return Found::Nothing,
        };
        let icon = match what {
            What::File => theme.file(path, lang::detect(Some(path), "").id, !dark),
            What::Folder { open } => theme.folder(path, open, false, !dark),
        };
        match icon {
            None => Found::Nothing,
            Some(Icon::Image(file)) => Found::Image(Arc::clone(file)),
            Some(Icon::Glyph {
                font,
                character,
                color,
            }) => Found::Glyph {
                font: *font,
                character: *character,
                color: color.map(|[r, g, b]| Color32::from_rgb(r, g, b)),
            },
        }
    }

    fn glyph(&self, painter: &Painter, rect: Rect, font: usize, glyph: char, color: Color32) {
        let Kind::Extension(loaded) = &self.kind else {
            return;
        };
        let Some(family) = loaded.families.get(font) else {
            return;
        };
        // egui takes in new fonts at the start of a frame and does not forgive unknown ones.
        let is_ready = painter.fonts(|f| f.definitions().families.contains_key(family));
        if is_ready {
            let font = FontId::new(rect.height(), family.clone());
            painter.text(rect.center(), Align2::CENTER_CENTER, glyph, font, color);
        }
    }
}

/// Reads an icon theme and its fonts. Large ones take some milliseconds: use a worker thread.
fn load(file: &Path) -> Result<Loaded> {
    let theme = IconTheme::load(file)?;
    let family = |path: &PathBuf| FontFamily::Name(path.to_string_lossy().into());
    let read = |path: &PathBuf| {
        let bytes = std::fs::read(path).ok()?;
        let is_readable = fonts::is_readable(&bytes, 0);
        let family = InsertFontFamily {
            family: family(path),
            priority: FontPriority::Highest,
        };
        let name = path.to_string_lossy();
        let font = FontInsert::new(&name, FontData::from_owned(bytes), vec![family]);
        is_readable.then_some(font)
    };
    let fonts: Vec<FontInsert> = theme.fonts.iter().filter_map(read).collect();
    if let Some(first) = theme.fonts.first() {
        ensure!(
            !fonts.is_empty(),
            "The font of the file icon theme cannot be read: {}",
            first.display()
        );
    }
    Ok(Loaded {
        families: theme.fonts.iter().map(family).collect(),
        fonts,
        has_folders: theme
            .folder(Path::new("folder"), false, false, false)
            .is_some(),
        theme,
    })
}

impl App {
    /// The file of an icon theme from an enabled extension.
    fn icon_theme_file(&self, id: &str) -> Option<PathBuf> {
        let mut enabled = self.extensions.store().all().iter().filter(|e| e.enabled);
        enabled.find_map(|e| {
            let theme = e.manifest.icon_themes.iter().find(|t| t.id == id)?;
            Some(e.dir.join(&theme.path))
        })
    }

    /// Switches to the icon theme with this id; an empty one stands for no icons.
    pub(super) fn set_icon_theme(&mut self, id: &str) {
        if self.file_icons.id.as_deref() == Some(id) {
            return;
        }
        self.file_icons.id = Some(id.into());
        self.file_icons.file = None;
        match id {
            "" => return self.file_icons.set(Kind::Nothing),
            SETI => return self.file_icons.set(Kind::Seti),
            _ => {}
        }
        let Some(file) = self.icon_theme_file(id) else {
            self.file_icons.set(Kind::Seti);
            return self.error(format!(
                "There is no file icon theme called \"{id}\". Its extension may be disabled or not \
                 installed."
            ));
        };
        self.file_icons.file = Some(file.clone());
        self.spawn(move || {
            let loaded = load(&file).map(Box::new);
            Some(Message::Extension(Box::new(Event::Icons(file, loaded))))
        });
    }

    pub(super) fn icons_loaded(&mut self, file: &Path, result: Result<Box<Loaded>>) {
        if self.file_icons.file.as_deref() != Some(file) {
            return;
        }
        match result {
            Ok(mut loaded) => {
                for font in loaded.fonts.drain(..) {
                    self.ctx.add_font(font);
                }
                self.file_icons.set(Kind::Extension(loaded));
            }
            Err(e) => {
                self.file_icons.set(Kind::Seti);
                self.error(format!("{e:#}"));
            }
        }
    }

    /// Loads the fonts of the icon theme again after egui got a new set of fonts without them.
    pub(super) fn fonts_replaced(&mut self) {
        let has_fonts =
            matches!(&self.file_icons.kind, Kind::Extension(l) if !l.families.is_empty());
        if has_fonts && let Some(id) = self.file_icons.id.take() {
            self.set_icon_theme(&id);
        }
    }

    /// Follows the setting after extensions came, went or changed.
    pub(super) fn refresh_icon_theme(&mut self) {
        let id = self.settings.icon_theme.clone();
        let file = self.icon_theme_file(&id);
        if self.file_icons.file == file {
            return;
        }
        if file.is_none() && self.file_icons.file.is_some() && ![SETI, ""].contains(&id.as_str()) {
            self.set_setting("workbench.iconTheme", SETI.into());
            return self.notify("The file icon theme is gone, so Seti takes its place.");
        }
        self.file_icons.id = None;
        self.set_icon_theme(&id);
    }

    /// Opens the picker with all icon themes, or with those of one extension.
    pub(super) fn pick_icon_theme(&mut self, extension: Option<&str>) {
        let enabled = self.extensions.store().all().iter().filter(|e| e.enabled);
        let mut themes: Vec<(String, String, Arc<str>)> = enabled
            .filter(|e| extension.is_none_or(|id| e.manifest.id.eq_ignore_ascii_case(id)))
            .flat_map(|e| {
                let detail = |label: &str| {
                    if label == e.manifest.name {
                        String::new()
                    } else {
                        e.manifest.name.clone()
                    }
                };
                let themes = e.manifest.icon_themes.iter();
                themes.map(move |t| (t.label.clone(), detail(&t.label), t.id.as_str().into()))
            })
            .collect();
        themes.sort_by_cached_key(|(label, ..)| label.to_lowercase());
        if extension.is_none() {
            let seti = "Seti (Visual Studio Code)".to_owned();
            themes.insert(
                0,
                ("None".to_owned(), "No file icons".to_owned(), "".into()),
            );
            themes.insert(1, (seti, String::new(), SETI.into()));
        }
        let current = self.file_icons.id.clone().unwrap_or_else(|| SETI.into());
        let selected = themes
            .iter()
            .position(|(.., id)| *id == current)
            .unwrap_or(0);
        let entries = themes
            .into_iter()
            .map(|(l, d, id)| (l, d, Action::SetIconTheme(id)));
        let hint = "Select File Icon Theme (Up/Down Keys to Preview)";
        let before = Action::SetIconTheme(current);
        let mut quick = Quick::preview(hint, entries.collect(), selected, before);
        if extension.is_none() {
            let browse = Action::Extension(Request::Browse(Filter::FileIcons));
            quick = quick.with_last("Browse Additional File Icon Themes...", browse);
        }
        self.quick = Some(quick);
    }

    pub(super) fn choose_icon_theme(&mut self, id: &str) {
        let value = if id.is_empty() {
            serde_json::Value::Null
        } else {
            id.into()
        };
        self.set_setting("workbench.iconTheme", value);
        self.set_icon_theme(id);
    }
}
