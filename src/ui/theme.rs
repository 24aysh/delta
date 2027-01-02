//! Color themes. The bundled ones in `assets/themes` use VS Code's format. A key that a theme leaves
//! out takes a related color of the same theme, then the default of "Dark Modern" or "Light Modern".

use std::collections::HashMap;
use std::sync::Arc;

use egui::Color32;
use serde_json::Value;

use crate::core::syntax::{Rgb, TokenStyle, TokenTheme};

/// A bundled theme.
#[derive(Debug)]
pub struct Info {
    /// Value of the `workbench.colorTheme` setting.
    pub name: &'static str,
    pub dark: bool,
    json: &'static str,
}

macro_rules! themes {
    ($(($name:literal, $dark:literal, $file:literal),)*) => {
        &[$(Info {
            name: $name,
            dark: $dark,
            json: include_str!(concat!("../../assets/themes/", $file, ".json")),
        }),*]
    };
}

/// All themes, dark ones first. The first dark and the first light one are the defaults.
pub static THEMES: &[Info] = themes![
    ("Default Dark Modern", true, "dark"),
    ("Andromeda", true, "andromeeda"),
    ("Ayu Dark", true, "ayu-dark"),
    ("Ayu Mirage", true, "ayu-mirage"),
    ("Catppuccin Frappé", true, "catppuccin-frappe"),
    ("Catppuccin Macchiato", true, "catppuccin-macchiato"),
    ("Catppuccin Mocha", true, "catppuccin-mocha"),
    ("Default Dark+", true, "dark-plus"),
    ("Dracula", true, "dracula"),
    ("Dracula Soft", true, "dracula-soft"),
    ("Everforest Dark", true, "everforest-dark"),
    ("GitHub Dark", true, "github-dark-default"),
    ("GitHub Dark Dimmed", true, "github-dark-dimmed"),
    (
        "GitHub Dark High Contrast",
        true,
        "github-dark-high-contrast"
    ),
    ("Gruvbox Dark Hard", true, "gruvbox-dark-hard"),
    ("Gruvbox Dark Medium", true, "gruvbox-dark-medium"),
    ("Gruvbox Dark Soft", true, "gruvbox-dark-soft"),
    ("Horizon", true, "horizon"),
    ("Houston", true, "houston"),
    ("Kanagawa Dragon", true, "kanagawa-dragon"),
    ("Kanagawa Wave", true, "kanagawa-wave"),
    ("LaserWave", true, "laserwave"),
    ("Material Ocean", true, "material-theme-ocean"),
    ("Material Palenight", true, "material-theme-palenight"),
    ("Monokai", true, "monokai"),
    ("Night Owl", true, "night-owl"),
    ("Nord", true, "nord"),
    ("One Dark Pro", true, "one-dark-pro"),
    ("Poimandres", true, "poimandres"),
    ("Red", true, "red"),
    ("Rosé Pine", true, "rose-pine"),
    ("Rosé Pine Moon", true, "rose-pine-moon"),
    ("Solarized Dark", true, "solarized-dark"),
    ("SynthWave '84", true, "synthwave-84"),
    ("Tokyo Night", true, "tokyo-night"),
    ("Vesper", true, "vesper"),
    ("Vitesse Black", true, "vitesse-black"),
    ("Vitesse Dark", true, "vitesse-dark"),
    ("Default Light Modern", false, "light"),
    ("Ayu Light", false, "ayu-light"),
    ("Catppuccin Latte", false, "catppuccin-latte"),
    ("GitHub Light", false, "github-light-default"),
    ("Gruvbox Light Medium", false, "gruvbox-light-medium"),
    ("Default Light+", false, "light-plus"),
    ("One Light", false, "one-light"),
    ("Rosé Pine Dawn", false, "rose-pine-dawn"),
    ("Solarized Light", false, "solarized-light"),
];

/// Looks a theme up by name, ignoring case.
pub fn find(name: &str) -> Option<&'static Info> {
    THEMES
        .iter()
        .find(|t| t.name.to_lowercase() == name.trim().to_lowercase())
}

macro_rules! colors {
    ($($field:ident $key:literal $dark:literal $light:literal;)*) => {
        #[derive(Debug)]
        pub struct Theme {
            pub name: Arc<str>,
            pub dark: bool,
            pub tokens: TokenTheme,
            /// The 16 terminal colors.
            pub ansi: [Color32; 16],
            $(pub $field: Color32,)*
        }

        impl Theme {
            fn build(
                name: Arc<str>,
                dark: bool,
                colors: &HashMap<String, Color32>,
                tokens: TokenTheme,
            ) -> Self {
                Self {
                    name,
                    dark,
                    tokens,
                    ansi: ansi(dark, colors),
                    $($field: colors
                        .get($key)
                        .copied()
                        .or_else(|| parse_hex(if dark { $dark } else { $light }))
                        .unwrap_or(Color32::PLACEHOLDER),)*
                }
            }
        }
    };
}

colors! {
    foreground "foreground" "#CCCCCC" "#3B3B3B";
    description "descriptionForeground" "#9D9D9D" "#3B3B3B";
    error "errorForeground" "#F85149" "#F85149";
    warning "editorWarning.foreground" "#CCA700" "#BF8803";
    info "editorInfo.foreground" "#3794FF" "#1A85FF";
    focus "focusBorder" "#0078D4" "#005FB8";
    link "textLink.foreground" "#4DAAFC" "#005FB8";
    icon "icon.foreground" "#CCCCCC" "#3B3B3B";
    shadow "widget.shadow" "#0000005C" "#00000029";
    widget_border "widget.border" "#313131" "#E5E5E5";
    toolbar_hover "toolbar.hoverBackground" "#5A5D5E50" "#B8B8B850";
    toolbar_active "toolbar.activeBackground" "#63666750" "#A6A6A650";

    title_bg "titleBar.activeBackground" "#181818" "#F8F8F8";
    title_fg "titleBar.activeForeground" "#CCCCCC" "#1E1E1E";
    title_inactive_fg "titleBar.inactiveForeground" "#9D9D9D" "#8B949E";
    command_bg "commandCenter.background" "#FFFFFF0D" "#00000005";
    command_hover "commandCenter.activeBackground" "#FFFFFF14" "#00000014";
    command_border "commandCenter.border" "#CCCCCC33" "#1E1E1E33";

    activity_bg "activityBar.background" "#181818" "#F8F8F8";
    activity_border "activityBar.border" "#2B2B2B" "#E5E5E5";
    activity_fg "activityBar.foreground" "#D7D7D7" "#1F1F1F";
    activity_inactive "activityBar.inactiveForeground" "#868686" "#616161";
    activity_active_bg "activityBar.activeBackground" "#2C2C2E" "#E4E4E6";
    activity_badge_bg "activityBarBadge.background" "#0078D4" "#005FB8";
    activity_badge_fg "activityBarBadge.foreground" "#FFFFFF" "#FFFFFF";

    side_bg "sideBar.background" "#181818" "#F8F8F8";
    side_fg "sideBar.foreground" "#CCCCCC" "#3B3B3B";
    side_section_border "sideBarSectionHeader.border" "#2B2B2B" "#E5E5E5";

    list_hover "list.hoverBackground" "#2A2D2E" "#F2F2F2";
    list_active_bg "list.activeSelectionBackground" "#04395E" "#E8E8E8";
    list_active_fg "list.activeSelectionForeground" "#FFFFFF" "#000000";
    list_inactive_bg "list.inactiveSelectionBackground" "#37373D" "#E4E6F1";
    list_highlight "list.highlightForeground" "#2AAAFF" "#0066BF";
    tree_guide "tree.indentGuidesStroke" "#585858" "#A9A9A9";

    editor_bg "editor.background" "#1F1F1F" "#FFFFFF";
    editor_fg "editor.foreground" "#CCCCCC" "#3B3B3B";
    cursor "editorCursor.foreground" "#AEAFAD" "#000000";
    selection "editor.selectionBackground" "#264F78" "#ADD6FF";
    selection_inactive "editor.inactiveSelectionBackground" "#3A3D41" "#E5EBF1";
    selection_highlight "editor.selectionHighlightBackground" "#ADD6FF26" "#ADD6FF80";
    word_highlight "editor.wordHighlightBackground" "#575757B8" "#57575740";
    line_border "editor.lineHighlightBorder" "#282828" "#EEEEEE";
    line_number "editorLineNumber.foreground" "#6E7681" "#6E7681";
    line_number_active "editorLineNumber.activeForeground" "#CCCCCC" "#171184";
    indent_guide "editorIndentGuide.background1" "#404040" "#D3D3D3";
    indent_guide_active "editorIndentGuide.activeBackground1" "#707070" "#939393";
    bracket_bg "editorBracketMatch.background" "#0064001A" "#0064001A";
    bracket_border "editorBracketMatch.border" "#888888" "#B9B9B9";
    snippet_stop "editor.snippetTabstopHighlightBackground" "#7C7C7C4D" "#0A326433";
    find_match "editor.findMatchBackground" "#9E6A03" "#A8AC94";
    find_other "editor.findMatchHighlightBackground" "#EA5C0055" "#EA5C0055";
    group_border "editorGroup.border" "#FFFFFF17" "#E5E5E5";
    gutter_added "editorGutter.addedBackground" "#2EA043" "#2EA043";
    gutter_modified "editorGutter.modifiedBackground" "#0078D4" "#005FB8";
    gutter_deleted "editorGutter.deletedBackground" "#F85149" "#F85149";
    diff_added "diffEditor.insertedLineBackground" "#9BB95533" "#9BB95533";
    diff_removed "diffEditor.removedLineBackground" "#FF000033" "#FF000033";
    diff_fill "diffEditor.diagonalFill" "#CCCCCC33" "#22222233";
    widget_bg "editorWidget.background" "#202020" "#F8F8F8";
    suggest_bg "editorSuggestWidget.background" "#202020" "#F8F8F8";
    suggest_selected "editorSuggestWidget.selectedBackground" "#04395E" "#E8E8E8";
    ruler_border "editorOverviewRuler.border" "#010409" "#E5E5E5";

    scrollbar "scrollbarSlider.background" "#79797966" "#64646466";
    scrollbar_hover "scrollbarSlider.hoverBackground" "#646464B3" "#646464B3";
    scrollbar_active "scrollbarSlider.activeBackground" "#BFBFBF66" "#00000099";
    minimap_error "minimap.errorHighlight" "#FF1212B3" "#FF1212B3";
    minimap_warning "minimap.warningHighlight" "#CCA700B3" "#BF8803B3";
    minimap_slider "minimapSlider.background" "#79797933" "#64646433";
    minimap_slider_hover "minimapSlider.hoverBackground" "#64646459" "#64646459";

    tabs_bg "editorGroupHeader.tabsBackground" "#181818" "#F8F8F8";
    tabs_border "editorGroupHeader.tabsBorder" "#2B2B2B" "#E5E5E5";
    tab_active_fg "tab.activeForeground" "#FFFFFF" "#3B3B3B";
    tab_inactive_fg "tab.inactiveForeground" "#9D9D9D" "#616161";
    tab_hover_bg "tab.hoverBackground" "#1F1F1F" "#FFFFFF";
    breadcrumb "breadcrumb.foreground" "#A9A9A9" "#616161";

    panel_bg "panel.background" "#181818" "#F8F8F8";
    panel_border "panel.border" "#2B2B2B" "#E5E5E5";
    panel_active "panelTitle.activeBorder" "#0078D4" "#005FB8";
    panel_active_fg "panelTitle.activeForeground" "#CCCCCC" "#3B3B3B";
    panel_inactive_fg "panelTitle.inactiveForeground" "#9D9D9D" "#3B3B3B";
    terminal_fg "terminal.foreground" "#CCCCCC" "#3B3B3B";
    terminal_cursor "terminalCursor.foreground" "#CCCCCC" "#005FB8";
    terminal_selection "terminal.selectionBackground" "#264F78" "#ADD6FF";
    terminal_selection_inactive "terminal.inactiveSelectionBackground" "#3A3D41" "#E5EBF1";

    status_bg "statusBar.background" "#181818" "#F8F8F8";
    status_fg "statusBar.foreground" "#CCCCCC" "#3B3B3B";
    status_hover "statusBarItem.hoverBackground" "#F1F1F133" "#1F1F1F11";

    input_bg "input.background" "#313131" "#FFFFFF";
    input_fg "input.foreground" "#CCCCCC" "#3B3B3B";
    input_border "input.border" "#3C3C3C" "#CECECE";
    input_placeholder "input.placeholderForeground" "#989898" "#767676";
    option_active_bg "inputOption.activeBackground" "#2489DB82" "#BED6ED";
    option_active_border "inputOption.activeBorder" "#2488DB" "#005FB8";
    button_bg "button.background" "#0078D4" "#005FB8";
    button_fg "button.foreground" "#FFFFFF" "#FFFFFF";
    button_hover "button.hoverBackground" "#026EC1" "#0258A8";
    button2_bg "button.secondaryBackground" "#313131" "#E5E5E5";
    button2_fg "button.secondaryForeground" "#CCCCCC" "#3B3B3B";
    button2_hover "button.secondaryHoverBackground" "#3C3C3C" "#CCCCCC";
    button_border "button.border" "#FFFFFF12" "#0000001A";
    badge_bg "badge.background" "#616161" "#CCCCCC";
    badge_fg "badge.foreground" "#F8F8F8" "#3B3B3B";

    menu_bg "menu.background" "#1F1F1F" "#FFFFFF";
    menu_fg "menu.foreground" "#CCCCCC" "#3B3B3B";
    menu_border "menu.border" "#454545" "#CECECE";
    menu_selected_bg "menu.selectionBackground" "#0078D4" "#005FB8";
    menu_selected_fg "menu.selectionForeground" "#FFFFFF" "#FFFFFF";
    menu_separator "menu.separatorBackground" "#454545" "#D4D4D4";
    quick_bg "quickInput.background" "#222222" "#F8F8F8";
    quick_fg "quickInput.foreground" "#CCCCCC" "#3B3B3B";
    quick_focus_bg "quickInputList.focusBackground" "#04395E" "#005FB8";
    quick_focus_fg "quickInputList.focusForeground" "#FFFFFF" "#FFFFFF";
    quick_focus_highlight "quickInputList.focusHighlightForeground" "#2AAAFF" "#FFFFFF";
    notification_bg "notifications.background" "#1F1F1F" "#FFFFFF";
    notification_fg "notifications.foreground" "#CCCCCC" "#3B3B3B";
    progress "progressBar.background" "#0078D4" "#005FB8";
    hover_bg "editorHoverWidget.background" "#202020" "#F8F8F8";
    keybinding_bg "keybindingLabel.background" "#8080802B" "#DDDDDD66";
    keybinding_border "keybindingLabel.border" "#33333399" "#CCCCCC66";

    git_modified "gitDecoration.modifiedResourceForeground" "#E2C08D" "#895503";
    git_deleted "gitDecoration.deletedResourceForeground" "#C74E39" "#AD0707";
    git_untracked "gitDecoration.untrackedResourceForeground" "#73C991" "#007100";
    git_added "gitDecoration.addedResourceForeground" "#81B88B" "#587C0C";
    git_ignored "gitDecoration.ignoredResourceForeground" "#8C8C8C" "#8E8E90";
    git_conflict "gitDecoration.conflictingResourceForeground" "#E4676B" "#AD0707";
}

#[rustfmt::skip]
const ANSI_DARK: [u32; 16] = [
    0x000000, 0xCD3131, 0x0DBC79, 0xE5E510, 0x2472C8, 0xBC3FBC, 0x11A8CD, 0xE5E5E5,
    0x666666, 0xF14C4C, 0x23D18B, 0xF5F543, 0x3B8EEA, 0xD670D6, 0x29B8DB, 0xE5E5E5,
];
#[rustfmt::skip]
const ANSI_LIGHT: [u32; 16] = [
    0x000000, 0xCD3131, 0x107C10, 0x949800, 0x0451A5, 0xBC05BC, 0x0598BC, 0x555555,
    0x666666, 0xCD3131, 0x14CE14, 0xB5BA00, 0x0451A5, 0xBC05BC, 0x0598BC, 0xA5A5A5,
];

/// The bundled Sublime grammars name some things differently than the TextMate grammars that themes
/// are written for. Each entry gives such scopes the look of the scope a theme does know.
const ALIASES: &[(&str, &str)] = &[
    (
        "keyword.operator.word, keyword.declaration, keyword.other",
        "storage",
    ),
    (
        "storage.type.function, storage.type.class, storage.type.struct",
        "storage",
    ),
    (
        "source.rust storage.type - storage.type.function - storage.type.struct - storage.type.enum - storage.type.impl - storage.type.trait - storage.type.type - storage.type.module",
        "entity.name.type",
    ),
    (
        "source.rust storage.modifier.lifetime, source.rust entity.name.lifetime",
        "storage",
    ),
    ("source.rust keyword.other", "storage"),
    (
        "variable.function, support.macro, entity.name.macro, meta.function-call variable.function",
        "entity.name.function",
    ),
    (
        "variable.annotation, meta.annotation",
        "entity.name.function",
    ),
    (
        "support.type.builtin, storage.type.primitive, entity.name.struct, entity.name.enum, entity.name.trait, entity.name.impl, entity.name.interface, entity.name.union",
        "entity.name.type",
    ),
    (
        "keyword.control.import, keyword.import, keyword.control.flow",
        "keyword.control",
    ),
    (
        "source.json meta.mapping.key string, meta.mapping.key.json string, source.json support.type.property-name",
        "variable",
    ),
    (
        "meta.mapping.key string, source.yaml entity.name.tag, source.toml entity.name.tag, source.toml variable.other.key",
        "variable",
    ),
    (
        "source.toml entity.name.table, source.toml entity.name.section",
        "entity.name.type",
    ),
    (
        "markup.heading, markup.heading entity.name.section, entity.name.section.markdown",
        "storage",
    ),
    ("markup.raw.inline, markup.raw.block", "string"),
    ("markup.underline.link", "string"),
    ("markup.quote", "comment"),
    (
        "source.shell variable.function, source.shell support.function",
        "entity.name.function",
    ),
    (
        "source.css entity.other.attribute-name, source.css entity.name.tag, source.css entity.other.pseudo-class",
        "entity.other.attribute-name.class.css",
    ),
    (
        "support.type.property-name.css, meta.property-name",
        "variable",
    ),
    (
        "support.constant.property-value, support.constant.color",
        "string",
    ),
    ("keyword.other.unit", "constant.numeric"),
];

/// Where a color comes from when a theme does not set it: the first of these keys that it does set.
/// `transparent` ends the search. Follows VS Code's defaults.
#[rustfmt::skip]
const DERIVED: &[(&str, &[&str])] = &[
    ("editor.foreground", &["foreground"]),
    ("foreground", &["editor.foreground"]),
    ("icon.foreground", &["foreground", "editor.foreground"]),
    ("descriptionForeground", &["tab.inactiveForeground", "editorLineNumber.activeForeground"]),
    ("focusBorder", &["activityBarBadge.background", "button.background"]),
    ("textLink.foreground", &["list.highlightForeground", "focusBorder"]),
    ("titleBar.activeBackground", &["activityBar.background", "sideBar.background", "editor.background"]),
    ("titleBar.activeForeground", &["foreground", "editor.foreground"]),
    ("titleBar.inactiveForeground", &["descriptionForeground", "tab.inactiveForeground"]),
    ("activityBar.background", &["sideBar.background", "editor.background"]),
    ("activityBar.foreground", &["foreground", "editor.foreground"]),
    ("activityBar.inactiveForeground", &["tab.inactiveForeground", "editorLineNumber.foreground"]),
    ("activityBar.border", &["transparent"]),
    ("activityBar.activeBackground", &["list.inactiveSelectionBackground", "list.hoverBackground", "list.activeSelectionBackground"]),
    ("activityBarBadge.background", &["badge.background", "button.background", "focusBorder"]),
    ("activityBarBadge.foreground", &["badge.foreground", "button.foreground"]),
    ("sideBar.background", &["editor.background"]),
    ("sideBar.foreground", &["foreground", "editor.foreground"]),
    ("list.activeSelectionBackground", &["list.focusBackground", "list.inactiveSelectionBackground", "editor.selectionBackground"]),
    ("list.activeSelectionForeground", &["foreground", "editor.foreground"]),
    ("list.inactiveSelectionBackground", &["list.activeSelectionBackground", "list.hoverBackground"]),
    ("list.hoverBackground", &["list.inactiveSelectionBackground", "editor.lineHighlightBackground"]),
    ("list.highlightForeground", &["focusBorder", "textLink.foreground"]),
    ("tree.indentGuidesStroke", &["editorIndentGuide.activeBackground1", "editorIndentGuide.activeBackground"]),
    ("editorCursor.foreground", &["editor.foreground"]),
    ("editor.inactiveSelectionBackground", &["editor.selectionBackground"]),
    ("editor.lineHighlightBorder", &["editor.lineHighlightBackground"]),
    ("editorLineNumber.activeForeground", &["editor.foreground", "foreground"]),
    ("editorIndentGuide.background1", &["editorIndentGuide.background"]),
    ("editorIndentGuide.activeBackground1", &["editorIndentGuide.activeBackground"]),
    ("editorGroup.border", &["editorGroupHeader.tabsBorder", "sideBar.border", "panel.border"]),
    ("editorWidget.background", &["dropdown.background", "sideBar.background", "editor.background"]),
    ("editorSuggestWidget.background", &["editorWidget.background", "sideBar.background", "editor.background"]),
    ("editorSuggestWidget.selectedBackground", &["list.activeSelectionBackground", "list.focusBackground", "list.inactiveSelectionBackground"]),
    ("editorHoverWidget.background", &["editorWidget.background", "sideBar.background", "editor.background"]),
    ("editorOverviewRuler.border", &["transparent"]),
    ("editorGroupHeader.tabsBackground", &["sideBar.background", "editor.background"]),
    ("editorGroupHeader.tabsBorder", &["transparent"]),
    ("tab.activeForeground", &["editor.foreground", "foreground"]),
    ("tab.inactiveForeground", &["editorLineNumber.activeForeground", "editorLineNumber.foreground"]),
    ("tab.hoverBackground", &["tab.activeBackground", "editor.background"]),
    ("breadcrumb.foreground", &["descriptionForeground", "tab.inactiveForeground"]),
    ("panel.background", &["editor.background"]),
    ("panel.border", &["editorGroup.border", "sideBar.border", "editorIndentGuide.background1", "editorIndentGuide.background"]),
    ("panelTitle.activeBorder", &["focusBorder", "panelTitle.activeForeground", "activityBarBadge.background"]),
    ("panelTitle.activeForeground", &["foreground", "editor.foreground"]),
    ("panelTitle.inactiveForeground", &["descriptionForeground", "tab.inactiveForeground"]),
    ("terminal.foreground", &["editor.foreground", "foreground"]),
    ("terminalCursor.foreground", &["editorCursor.foreground", "editor.foreground"]),
    ("terminal.selectionBackground", &["editor.selectionBackground"]),
    ("terminal.inactiveSelectionBackground", &["terminal.selectionBackground", "editor.selectionBackground"]),
    ("statusBar.background", &["titleBar.activeBackground", "activityBar.background", "sideBar.background", "editor.background"]),
    ("statusBar.foreground", &["foreground", "editor.foreground"]),
    ("input.background", &["dropdown.background", "editor.background"]),
    ("input.foreground", &["foreground", "editor.foreground"]),
    ("input.border", &["dropdown.border", "editorGroup.border", "sideBar.border"]),
    ("input.placeholderForeground", &["editorLineNumber.activeForeground", "editorLineNumber.foreground"]),
    ("inputOption.activeBorder", &["focusBorder"]),
    ("button.background", &["activityBarBadge.background", "badge.background", "focusBorder"]),
    ("button.foreground", &["activityBarBadge.foreground", "badge.foreground"]),
    ("button.hoverBackground", &["button.background"]),
    ("button.secondaryBackground", &["input.background", "dropdown.background"]),
    ("button.secondaryForeground", &["foreground", "editor.foreground"]),
    ("button.secondaryHoverBackground", &["button.secondaryBackground", "input.background"]),
    ("badge.background", &["activityBarBadge.background", "button.background"]),
    ("badge.foreground", &["activityBarBadge.foreground", "button.foreground"]),
    ("menu.background", &["dropdown.background", "editorWidget.background", "sideBar.background", "editor.background"]),
    ("menu.foreground", &["foreground", "editor.foreground"]),
    ("menu.border", &["widget.border", "input.border", "editorGroup.border"]),
    ("menu.separatorBackground", &["menu.border", "editorIndentGuide.background1", "editorIndentGuide.background", "editorGroup.border"]),
    ("menu.selectionBackground", &["list.activeSelectionBackground", "list.focusBackground", "list.inactiveSelectionBackground"]),
    ("menu.selectionForeground", &["list.activeSelectionForeground", "foreground", "editor.foreground"]),
    ("quickInput.background", &["editorWidget.background", "sideBar.background", "editor.background"]),
    ("quickInput.foreground", &["foreground", "editor.foreground"]),
    ("quickInputList.focusBackground", &["list.activeSelectionBackground", "list.focusBackground", "list.inactiveSelectionBackground"]),
    ("quickInputList.focusForeground", &["list.activeSelectionForeground", "foreground", "editor.foreground"]),
    ("quickInputList.focusHighlightForeground", &["list.highlightForeground", "focusBorder"]),
    ("notifications.background", &["editorWidget.background", "sideBar.background", "editor.background"]),
    ("notifications.foreground", &["foreground", "editor.foreground"]),
];

/// Resolves [`DERIVED`] against the colors that the theme itself sets.
fn derive(own: &HashMap<String, Color32>) -> HashMap<String, Color32> {
    let mut all = own.clone();
    for (key, sources) in DERIVED {
        if own.contains_key(*key) {
            continue;
        }
        let found = sources.iter().find_map(|source| match *source {
            "transparent" => Some(Color32::TRANSPARENT),
            source => own.get(source).copied(),
        });
        if let Some(color) = found {
            all.insert((*key).to_owned(), color);
        }
    }
    all
}

/// The terminal palette, from the theme or VS Code's default.
fn ansi(dark: bool, colors: &HashMap<String, Color32>) -> [Color32; 16] {
    const NAMES: [&str; 8] = [
        "Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White",
    ];
    let defaults = if dark { ANSI_DARK } else { ANSI_LIGHT };
    std::array::from_fn(|i| {
        let bright = if i < 8 { "" } else { "Bright" };
        let key = format!("terminal.ansi{bright}{}", NAMES[i % 8]);
        colors
            .get(&key)
            .copied()
            .unwrap_or_else(|| rgb(defaults[i]))
    })
}

fn rgb(hex: u32) -> Color32 {
    let [_, r, g, b] = hex.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

fn parse_hex(s: &str) -> Option<Color32> {
    let digits = s.strip_prefix('#')?;
    let n = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        // Every digit stands for two.
        3 | 4 => {
            let doubled: String = digits.chars().flat_map(|c| [c, c]).collect();
            parse_hex(&format!("#{doubled}"))
        }
        6 => Some(rgb(n)),
        8 => {
            let [r, g, b, a] = n.to_be_bytes();
            Some(Color32::from_rgba_unmultiplied(r, g, b, a))
        }
        _ => None,
    }
}

/// What is seen of a color that may be transparent.
fn blend(color: Color32, background: Color32) -> Rgb {
    let shown = background.blend(color);
    [shown.r(), shown.g(), shown.b()]
}

/// Token rules with unique selectors. When a theme names a selector twice, VS Code lets the later
/// one win, whereas syntect would use the first.
#[derive(Default)]
struct Rules {
    all: Vec<(String, TokenStyle)>,
    places: HashMap<String, usize>,
}

impl Rules {
    fn set(&mut self, scope: &str, style: &TokenStyle) {
        match self.places.get(scope) {
            Some(i) => {
                let known = &mut self.all[*i].1;
                known.color = style.color.or(known.color);
                if style.font_style.is_some() {
                    known.font_style.clone_from(&style.font_style);
                }
            }
            None => {
                self.places.insert(scope.to_owned(), self.all.len());
                self.all.push((scope.to_owned(), style.clone()));
            }
        }
    }
}

/// The colors and token rules of a theme, collected from one or more files.
pub struct Parts {
    dark: bool,
    colors: HashMap<String, Color32>,
    rules: Rules,
}

impl Parts {
    pub fn new(dark: bool) -> Self {
        Self {
            dark,
            colors: HashMap::new(),
            rules: Rules::default(),
        }
    }

    /// Adds what a theme file says. It wins over what is there already.
    pub fn add(&mut self, file: &Value) {
        for (key, value) in file["colors"].as_object().into_iter().flatten() {
            if value.is_null() {
                self.colors.remove(key);
            } else if let Some(color) = value.as_str().and_then(parse_hex) {
                self.colors.insert(key.clone(), color);
            }
        }
        let background = self.colors.get("editor.background").copied();
        let default = if self.dark {
            rgb(0x1F_1F1F)
        } else {
            Color32::WHITE
        };
        let background = background.filter(Color32::is_opaque).unwrap_or(default);
        for rule in file["tokenColors"].as_array().into_iter().flatten() {
            let settings = &rule["settings"];
            let color = settings["foreground"].as_str().and_then(parse_hex);
            let style = TokenStyle {
                color: color.map(|color| blend(color, background)),
                font_style: settings["fontStyle"].as_str().map(str::to_owned),
            };
            let scopes = &rule["scope"];
            let several = scopes
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str);
            let one = (!scopes.is_array()).then(|| scopes.as_str().unwrap_or_default());
            // One rule per selector, so one that syntect cannot parse does not take others along.
            for scope in several.chain(one).flat_map(|scopes| scopes.split(',')) {
                self.rules.set(scope.trim(), &style);
            }
        }
    }
}

/// How bright a color looks, from 0 to 255.
fn luma(color: Color32) -> f32 {
    0.3 * f32::from(color.r()) + 0.59 * f32::from(color.g()) + 0.11 * f32::from(color.b())
}

impl Theme {
    /// The flat tile behind the open view and the active tab, on top of `behind`.
    pub fn tile(&self, behind: Color32) -> Color32 {
        let tile = behind.blend(self.activity_active_bg);
        // Many themes were made for a line instead, and highlight with nearly the same color.
        if (luma(tile) - luma(behind)).abs() < 12.0 {
            behind.lerp_to_gamma(self.editor_fg, 0.12)
        } else {
            tile
        }
    }

    /// The line around the side bar, the editor and the panel.
    pub fn card_border(&self) -> Color32 {
        let border = self.title_bg.blend(self.group_border);
        let step = (luma(border) - luma(self.title_bg)).abs();
        // Several themes have none, and in a few it is so bright that it would draw all attention.
        if (5.0..60.0).contains(&step) {
            border
        } else {
            self.title_bg.lerp_to_gamma(self.editor_fg, 0.08)
        }
    }

    pub fn load(info: &Info) -> Self {
        let mut parts = Parts::new(info.dark);
        parts.add(&serde_json::from_str(info.json).unwrap_or_default());
        // The defaults in the color table already belong to the two "Modern" themes.
        if !info.name.ends_with("Modern") {
            parts.colors = derive(&parts.colors);
        }
        Self::finish(info.name.into(), parts)
    }

    /// A theme that is not one of the bundled ones.
    pub fn from_parts(name: Arc<str>, mut parts: Parts) -> Self {
        parts.colors = derive(&parts.colors);
        Self::finish(name, parts)
    }

    fn finish(name: Arc<str>, parts: Parts) -> Self {
        let Parts {
            dark,
            colors,
            mut rules,
        } = parts;
        let plain = |key: &str, default: [u8; 3]| {
            colors.get(key).map_or(default, |c| [c.r(), c.g(), c.b()])
        };
        let foreground = plain(
            "editor.foreground",
            if dark { [0xCC; 3] } else { [0x3B; 3] },
        );
        let defaults = if dark {
            [[0xFF, 0xD7, 0x00], [0xDA, 0x70, 0xD6], [0x17, 0x9F, 0xFF]]
        } else {
            [[0x04, 0x31, 0xFA], [0x31, 0x93, 0x31], [0x7B, 0x38, 0x14]]
        };
        let brackets = std::array::from_fn(|i| {
            let key = format!("editorBracketHighlight.foreground{}", i + 1);
            plain(&key, defaults[i])
        });
        let base = TokenTheme::new(&rules.all, foreground, brackets);
        for (scopes, like) in ALIASES {
            let style = TokenStyle {
                color: Some(base.color_of(like)),
                font_style: None,
            };
            for scope in scopes.split(',') {
                rules.set(scope.trim(), &style);
            }
        }
        Self::build(
            name,
            dark,
            &colors,
            TokenTheme::new(&rules.all, foreground, brackets),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(name: &str) -> Theme {
        Theme::load(find(name).unwrap())
    }

    #[test]
    fn modern_themes_match_vscode() {
        let (dark, light) = (load("Default Dark Modern"), load("default light modern"));
        assert_eq!(dark.editor_bg, Color32::from_rgb(0x1F, 0x1F, 0x1F));
        assert_eq!(light.editor_bg, Color32::WHITE);
        assert_eq!(dark.focus, Color32::from_rgb(0, 0x78, 0xD4));
        assert_eq!(dark.tokens.color_of("keyword.control"), [0xC5, 0x86, 0xC0]);
        assert_eq!(dark.tokens.color_of("support.macro"), [0xDC, 0xDC, 0xAA]);
        assert_eq!(light.tokens.color_of("support.macro"), [0x79, 0x5E, 0x26]);
    }

    #[test]
    fn every_theme_is_readable() {
        for info in THEMES {
            let theme = Theme::load(info);
            let name = info.name;
            assert_eq!(theme.dark, luma(theme.editor_bg) < 128.0, "{name}");
            let line = (luma(theme.card_border()) - luma(theme.title_bg)).abs();
            assert!((5.0..60.0).contains(&line), "{name}: border {line}");
            let tabs = theme.editor_bg.blend(theme.tabs_bg);
            for behind in [theme.activity_bg, tabs] {
                let step = (luma(theme.tile(behind)) - luma(behind)).abs();
                assert!(step > 9.0, "{name}: the tile is invisible ({step})");
            }
            for (what, fg, bg) in [
                ("editor", theme.editor_fg, theme.editor_bg),
                ("side bar", theme.side_fg, theme.side_bg),
                ("title bar", theme.title_fg, theme.title_bg),
                ("status bar", theme.status_fg, theme.status_bg),
                ("menu", theme.menu_fg, theme.menu_bg),
                ("quick input", theme.quick_fg, theme.quick_bg),
                ("terminal", theme.terminal_fg, theme.panel_bg),
                ("tab", theme.tab_active_fg, theme.tile(tabs)),
                (
                    "activity bar",
                    theme.activity_bg.blend(theme.activity_fg),
                    theme.tile(theme.activity_bg),
                ),
            ] {
                assert!(
                    (luma(fg) - luma(bg)).abs() > 40.0,
                    "{name}: {what} {fg:?} on {bg:?}"
                );
            }
            let plain = theme.tokens.color_of("source");
            let colored = ["comment", "string", "entity.name.function"]
                .iter()
                .filter(|scope| theme.tokens.color_of(scope) != plain)
                .count();
            assert!(colored >= 2, "{name} has token colors");
        }
    }

    #[test]
    fn names_are_unique() {
        for info in THEMES {
            assert!(std::ptr::eq(find(info.name).unwrap(), info));
        }
        assert!(find("nope").is_none());
    }
}
