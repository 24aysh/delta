//! Font setup: bundled fonts first, then whatever the system offers for missing glyphs.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::{FontData, FontDefinitions, FontFamily, FontId};

/// Loading a font family with an unknown name is an error in egui, so these are always defined.
const EDITOR: &str = "editor";
const TERMINAL: &str = "terminal";
const CODICON: &str = "codicon";
const SETI: &str = "seti";

pub fn ui(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

fn named(name: &'static str, size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(name.into()))
}

pub fn editor(size: f32) -> FontId {
    named(EDITOR, size)
}

pub fn terminal(size: f32) -> FontId {
    named(TERMINAL, size)
}

pub fn codicon(size: f32) -> FontId {
    named(CODICON, size)
}

pub fn seti(size: f32) -> FontId {
    named(SETI, size)
}

/// Fonts that come with Delta, by the family name used in settings.
pub const BUNDLED: &[(&str, &[u8])] = &[
    ("Lilex", include_bytes!("../../assets/fonts/Lilex.ttf")),
    (
        "JetBrains Mono",
        include_bytes!("../../assets/fonts/JetBrainsMono.ttf"),
    ),
    (
        "Cascadia Mono",
        include_bytes!("../../assets/fonts/CascadiaMono.ttf"),
    ),
];

/// A font family picked for a role.
#[derive(Clone, Debug)]
enum Choice {
    Bundled(&'static str),
    System(Found),
}

/// A font file found on the system.
#[derive(Clone, Debug)]
pub struct Found {
    name: String,
    data: Vec<u8>,
    index: u32,
}

/// Fonts loaded from the system, by role.
#[derive(Clone, Debug, Default)]
pub struct SystemFonts {
    editor: Option<Choice>,
    terminal: Option<Choice>,
    fallbacks: Vec<Found>,
}

/// Families tried in order for glyphs that the bundled fonts lack.
const FALLBACKS: &[&[&str]] = &[
    &[
        "Symbols Nerd Font Mono",
        "Symbols Nerd Font",
        "FiraCode Nerd Font Mono",
        "JetBrainsMono Nerd Font Mono",
        "Hack Nerd Font Mono",
        "CaskaydiaCove Nerd Font Mono",
        "MesloLGS NF",
    ],
    &[
        "DejaVu Sans Mono",
        "DejaVu Sans",
        "Menlo",
        "Segoe UI Symbol",
    ],
    &[
        "Noto Sans Symbols2",
        "Noto Sans Symbols 2",
        "Noto Sans Symbols",
        "Symbola",
    ],
    &["Noto Emoji", "Noto Sans Math", "Segoe UI Emoji"],
];
const CJK: &[&str] = &[
    "Noto Sans CJK SC",
    "Noto Sans CJK JP",
    "Source Han Sans SC",
    "WenQuanYi Micro Hei",
    "Microsoft YaHei",
    "Yu Gothic",
    "Malgun Gothic",
    "PingFang SC",
];

/// Whether Chinese, Japanese or Korean text was drawn. The font for it is large, so it is only
/// loaded then. What draws text knows no application, hence the static.
static CJK_DRAWN: AtomicBool = AtomicBool::new(false);

/// Looks for text that needs another font. Everything that draws text of files calls this.
pub fn note_text(text: &str) {
    if !text.is_ascii() {
        text.chars().for_each(note_char);
    }
}

pub fn note_char(c: char) {
    let is_cjk = matches!(
        c,
        '\u{1100}'..='\u{11FF}' | '\u{2E80}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}' | '\u{FF00}'..='\u{FFEF}' | '\u{20000}'..='\u{3FFFF}'
    );
    if is_cjk {
        CJK_DRAWN.store(true, Ordering::Relaxed);
    }
}

pub fn needs_cjk() -> bool {
    CJK_DRAWN.load(Ordering::Relaxed)
}

/// Whether egui can read a font. It ends the program if not.
pub fn is_readable(data: &[u8], index: u32) -> bool {
    skrifa::FontRef::from_index(data, index).is_ok()
}

/// Reads fonts from disk. Slow: call it from a worker thread.
pub fn load_system(editor: &str, terminal: &str, cjk: bool) -> SystemFonts {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let find = |family: &str| -> Option<Found> {
        let query = fontdb::Query {
            families: &[fontdb::Family::Name(family)],
            ..Default::default()
        };
        let id = db.query(&query)?;
        let (data, index) = db.with_face_data(id, |data, index| (data.to_vec(), index))?;
        if !is_readable(&data, index) {
            return None;
        }
        Some(Found {
            name: format!("system:{family}"),
            data,
            index,
        })
    };
    // Like CSS, the setting may list several families.
    let first = |list: &str| {
        list.split(',')
            .map(|f| f.trim().trim_matches(['\'', '"']))
            .filter(|f| !f.is_empty())
            .find_map(|family| {
                let bundled = BUNDLED
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(family));
                bundled
                    .map(|(name, _)| Choice::Bundled(name))
                    .or_else(|| find(family).map(Choice::System))
            })
    };
    let mut fallbacks: Vec<Found> = FALLBACKS
        .iter()
        .filter_map(|group| group.iter().find_map(|f| find(f)))
        .collect();
    if cjk {
        fallbacks.extend(CJK.iter().find_map(|f| find(f)));
    }
    SystemFonts {
        editor: first(editor),
        terminal: first(terminal),
        fallbacks,
    }
}

/// Families with fixed-width characters: the bundled ones and all that are installed.
pub fn monospace_families() -> Vec<String> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let mut names: Vec<String> = db
        .faces()
        .filter(|face| face.monospaced)
        .filter_map(|face| face.families.first().map(|(name, _)| name.clone()))
        // Icon and emoji fonts count as monospace, but have no letters.
        .filter(|name| {
            let name = name.to_lowercase();
            ["symbol", "emoji", "icon", "awesome"]
                .iter()
                .all(|word| !name.contains(word))
        })
        .filter(|name| BUNDLED.iter().all(|(bundled, _)| bundled != name))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    BUNDLED
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .chain(names)
        .collect()
}

pub fn definitions(system: &SystemFonts) -> FontDefinitions {
    let mut defs = FontDefinitions::empty();
    let own: [(&str, &'static [u8]); 3] = [
        ("inter", include_bytes!("../../assets/fonts/Inter.ttf")),
        (CODICON, include_bytes!("../../assets/fonts/codicon.ttf")),
        (SETI, include_bytes!("../../assets/fonts/seti.ttf")),
    ];
    for (name, bytes) in own.into_iter().chain(BUNDLED.iter().copied()) {
        defs.font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    let mut add = |font: &Found| -> String {
        let mut data = FontData::from_owned(font.data.clone());
        data.index = font.index;
        defs.font_data.insert(font.name.clone(), Arc::new(data));
        font.name.clone()
    };
    let mut pick = |choice: &Option<Choice>, default: usize| match choice {
        Some(Choice::System(font)) => add(font),
        Some(Choice::Bundled(name)) => (*name).to_owned(),
        None => BUNDLED[default].0.to_owned(),
    };
    let editor = pick(&system.editor, 0);
    let terminal = pick(&system.terminal, 1);
    let fallbacks: Vec<String> = system.fallbacks.iter().map(&mut add).collect();

    let chain = |first: Vec<String>| -> Vec<String> {
        let mut all = first;
        for name in &fallbacks {
            if !all.contains(name) {
                all.push(name.clone());
            }
        }
        all
    };
    let mono = |first: String| -> Vec<String> {
        let others = BUNDLED
            .iter()
            .map(|(name, _)| (*name).to_owned())
            .filter(|n| *n != first);
        chain(std::iter::once(first.clone()).chain(others).collect())
    };
    let ui = mono("inter".to_owned());
    defs.families.insert(FontFamily::Proportional, ui);
    defs.families
        .insert(FontFamily::Monospace, mono(editor.clone()));
    defs.families
        .insert(FontFamily::Name(EDITOR.into()), mono(editor));
    defs.families
        .insert(FontFamily::Name(TERMINAL.into()), mono(terminal));
    for icons in [CODICON, SETI] {
        defs.families
            .insert(FontFamily::Name(icons.into()), vec![icons.to_owned()]);
    }
    defs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_role_has_a_font() {
        let defs = definitions(&SystemFonts::default());
        let first = |name: &str| defs.families[&FontFamily::Name(name.into())][0].clone();
        assert_eq!(first(EDITOR), "Lilex");
        assert_eq!(first(TERMINAL), "JetBrains Mono");
        for names in defs.families.values() {
            assert!(names.iter().all(|n| defs.font_data.contains_key(n)));
        }
    }
}
