//! File icons from the Seti theme, VS Code's default.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use egui::Color32;
use serde::Deserialize;

use crate::core::lang;

/// Glyph, color in dark themes, color in light themes.
type Raw = (char, String, String);

#[derive(Deserialize)]
struct Seti {
    default: Raw,
    ext: HashMap<String, Raw>,
    name: HashMap<String, Raw>,
    lang: HashMap<String, Raw>,
}

fn seti() -> Option<&'static Seti> {
    static SETI: OnceLock<Option<Seti>> = OnceLock::new();
    SETI.get_or_init(|| serde_json::from_str(include_str!("../../assets/icons/seti.json")).ok())
        .as_ref()
}

pub fn for_file(path: &Path, dark: bool) -> (char, Color32) {
    let fallback = ('\u{E023}', Color32::GRAY);
    let Some(seti) = seti() else { return fallback };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    // Try the longest extension first, so "spec.ts" wins over "ts".
    let by_extension = name
        .match_indices('.')
        .find_map(|(i, _)| seti.ext.get(&name[i + 1..]));
    let raw = seti
        .name
        .get(&name)
        .or(by_extension)
        .or_else(|| seti.lang.get(lang::detect(Some(path), "").id))
        .unwrap_or(&seti.default);
    let hex = if dark { &raw.1 } else { &raw.2 };
    (raw.0, Color32::from_hex(hex).unwrap_or(fallback.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_files_get_their_own_icon() {
        let icon = |p: &str| for_file(Path::new(p), true);
        assert!(seti().is_some());
        assert_ne!(icon("main.rs"), icon("unknown.zzz"));
        assert_ne!(icon("main.rs"), icon("main.py"));
        assert_eq!(icon("a/b.rs"), icon("c.rs"));
    }
}
