//! The quick input box: go to file, command palette, go to line and pickers.

use std::ops::Range;
use std::path::{MAIN_SEPARATOR_STR, Path, PathBuf};
use std::sync::Arc;

use egui::{
    Align2, Area, Color32, Id, Key, Modifiers, Order, Rect, Sense, Ui, WidgetType, pos2, vec2,
};

use super::app::{Action, App};
use super::codicon;
use super::commands::Cmd;
use super::draw::{self, Input, Text};
use super::fonts;
use super::keymap::Keymap;
use super::suggest;
use super::theme;
use crate::core::buffer::Eol;
use crate::core::editing::Indent;
use crate::core::files;
use crate::core::fuzzy::fuzzy;
use crate::core::lang::LANGUAGES;
use crate::core::snippet::Snippet;
use crate::lsp::{Encoding, Symbol};

const ROW: f32 = 24.0;
const MAX_ROWS: usize = 18;

#[derive(Clone, Debug)]
pub struct Entry {
    label: String,
    detail: String,
    keys: String,
    /// Shows this file's icon.
    file: Option<PathBuf>,
    symbol: Option<(char, Color32)>,
    depth: usize,
    positions: Vec<usize>,
    action: Action,
}

/// A place in a file, with its line of text.
#[derive(Debug)]
pub struct Found {
    pub path: PathBuf,
    pub line: usize,
    pub columns: Range<usize>,
    pub text: String,
}

impl Entry {
    fn new(label: impl Into<String>, detail: impl Into<String>, action: Action) -> Self {
        Self {
            label: label.into(),
            detail: detail.into(),
            keys: String::new(),
            file: None,
            symbol: None,
            depth: 0,
            positions: Vec::new(),
            action,
        }
    }

    fn of_symbol(symbol: Symbol, action: Action, theme: &theme::Theme) -> Self {
        let mut entry = Self::new(symbol.name, symbol.container, action);
        entry.symbol = Some(suggest::symbol(symbol.kind, theme));
        entry
    }
}

enum Mode {
    /// Files, or commands after `>` and lines after `:`.
    Anything,
    /// A fixed list that is filtered by the query.
    Pick(Vec<Entry>),
    /// Asks for a branch name.
    NewBranch,
    /// Asks for the new name of a symbol.
    RenameSymbol,
    /// Symbols of the project, which language servers look up while the user types.
    Symbols(Vec<Entry>),
}

pub struct Quick {
    mode: Mode,
    hint: &'static str,
    query: String,
    entries: Vec<Entry>,
    selected: usize,
    scroll: f32,
    /// Query the entries were computed for.
    shown_for: Option<String>,
    focus: bool,
    /// Chooses the theme to go back to when a preview is cancelled.
    preview_from: Option<Action>,
    /// The theme that was previewed last.
    previewed: Option<Arc<str>>,
    /// Always shown at the end of the list.
    last: Option<Entry>,
}

impl Quick {
    fn new(mode: Mode, hint: &'static str, query: &str) -> Self {
        Self {
            mode,
            hint,
            query: query.to_owned(),
            entries: Vec::new(),
            selected: 0,
            scroll: 0.0,
            shown_for: None,
            focus: true,
            preview_from: None,
            previewed: None,
            last: None,
        }
    }

    pub fn anything(query: &str) -> Self {
        let hint = "Search files by name (append : to go to line or > to run a command)";
        Self::new(Mode::Anything, hint, query)
    }

    pub fn recent(folders: &[PathBuf]) -> Self {
        let entries = folders
            .iter()
            .map(|p| {
                let detail = p.parent().map(files::tildify).unwrap_or_default();
                Entry::new(files::file_name(p), detail, Action::OpenFolder(p.clone()))
            })
            .collect();
        Self::new(Mode::Pick(entries), "Select to open", "")
    }

    /// Themes as label, detail and action. The selected one is shown at once, and `before` when that
    /// is cancelled.
    pub fn preview(
        hint: &'static str,
        themes: Vec<(String, String, Action)>,
        selected: usize,
        before: Action,
    ) -> Self {
        let entries = themes
            .into_iter()
            .map(|(label, detail, action)| Entry::new(label, detail, action));
        let mut this = Self::new(Mode::Pick(entries.collect()), hint, "");
        this.selected = selected;
        this.previewed = theme_of(&before).cloned();
        this.preview_from = Some(before);
        this
    }

    /// Adds an entry that stays at the end whatever is typed.
    pub fn with_last(self, label: &str, action: Action) -> Self {
        Self {
            last: Some(Entry::new(label, "", action)),
            ..self
        }
    }

    /// Picks the value of a setting from a list.
    pub fn setting(
        key: &'static str,
        hint: &'static str,
        options: Vec<(String, serde_json::Value)>,
        current: &serde_json::Value,
    ) -> Self {
        let selected = options.iter().position(|(_, v)| v == current).unwrap_or(0);
        let entries = options
            .into_iter()
            .map(|(label, value)| {
                let detail = if value == *current { "current" } else { "" };
                Entry::new(label, detail, Action::SetSetting(key, value))
            })
            .collect();
        let mut this = Self::new(Mode::Pick(entries), hint, "");
        this.selected = selected;
        this
    }

    /// All commands with their keys. Picking one starts a rule for it in `keybindings.json`.
    pub fn shortcuts(keymap: &Keymap) -> Self {
        let mut entries: Vec<Entry> = Cmd::ALL
            .iter()
            .map(|&cmd| {
                let mut entry = Entry::new(cmd.title(), "", Action::BindKey(cmd));
                entry.keys = keymap.label(cmd);
                entry
            })
            .collect();
        entries.sort_by(|a, b| {
            a.keys
                .is_empty()
                .cmp(&b.keys.is_empty())
                .then(a.label.cmp(&b.label))
        });
        let hint = "Type to search in keybindings, Enter to change one";
        Self::new(Mode::Pick(entries), hint, "")
    }

    pub fn snippets(snippets: &[Snippet]) -> Self {
        let entries = snippets
            .iter()
            .map(|s| {
                let label = s.prefixes.first().unwrap_or(&s.name);
                let detail = if s.description.is_empty() {
                    &s.name
                } else {
                    &s.description
                };
                Entry::new(label, detail, Action::InsertSnippet(s.body.clone()))
            })
            .collect();
        Self::new(Mode::Pick(entries), "Select a snippet", "")
    }

    pub fn snippet_files(files: Vec<(String, String, Action)>) -> Self {
        let entries = files
            .into_iter()
            .map(|(label, detail, action)| Entry::new(label, detail, action));
        let hint = "Select Snippets File or Create Snippets";
        Self::new(Mode::Pick(entries.collect()), hint, "")
    }

    pub fn shells(all: Vec<(String, Action)>) -> Self {
        let entries = all
            .into_iter()
            .map(|(label, action)| Entry::new(label, "", action));
        let hint = "Select the terminal profile to create";
        Self::new(Mode::Pick(entries.collect()), hint, "")
    }

    /// Python interpreters as label, detail and action, with the one in use selected.
    pub fn interpreters(all: Vec<(String, String, Action)>, selected: usize) -> Self {
        let entries = all
            .into_iter()
            .map(|(label, detail, action)| Entry::new(label, detail, action));
        let mut this = Self::new(Mode::Pick(entries.collect()), "Select Interpreter", "");
        this.selected = selected;
        this.with_last("Enter interpreter path...", Action::BrowseInterpreter)
    }

    /// Open editors as title, file, group and index.
    pub fn editors(editors: Vec<(String, Option<PathBuf>, usize, usize)>) -> Self {
        let entries = editors
            .into_iter()
            .map(|(title, file, group, index)| {
                let folder = file.as_deref().and_then(|p| p.parent()).map(files::tildify);
                let action = Action::ActivateTab { group, index };
                let mut entry = Entry::new(title, folder.unwrap_or_default(), action);
                entry.file = file;
                entry
            })
            .collect();
        Self::new(Mode::Pick(entries), "Select an open editor", "")
    }

    pub fn languages(current: &str) -> Self {
        let mut entries: Vec<Entry> = LANGUAGES
            .iter()
            .map(|l| {
                let mut entry =
                    Entry::new(l.name, format!("({})", l.id), Action::SetLanguage(l.id));
                let ext = l.extensions.first().copied().unwrap_or("txt");
                entry.file = Some(PathBuf::from(format!("x.{ext}")));
                entry
            })
            .collect();
        entries.sort_by_key(|e| e.label.to_lowercase());
        let mut this = Self::new(Mode::Pick(entries), "Select Language Mode", "");
        if let Mode::Pick(entries) = &this.mode {
            let is_current =
                |e: &Entry| matches!(e.action, Action::SetLanguage(id) if id == current);
            this.selected = entries.iter().position(is_current).unwrap_or(0);
        }
        this
    }

    pub fn eols() -> Self {
        let entries = vec![
            Entry::new("LF", "Unix", Action::SetEol(Eol::Lf)),
            Entry::new("CRLF", "Windows", Action::SetEol(Eol::Crlf)),
        ];
        Self::new(Mode::Pick(entries), "Select End of Line Sequence", "")
    }

    pub fn indents() -> Self {
        let entries = [(true, "Spaces"), (false, "Tab Size")]
            .into_iter()
            .flat_map(|(spaces, name)| {
                [2, 4, 8].map(|size| {
                    let what = if spaces {
                        "Indent Using Spaces"
                    } else {
                        "Indent Using Tabs"
                    };
                    let action = Action::SetIndent(Indent { size, spaces });
                    Entry::new(format!("{name}: {size}"), what, action)
                })
            })
            .collect();
        Self::new(Mode::Pick(entries), "Select Indentation", "")
    }

    pub fn branches(branches: &[String]) -> Self {
        let mut entries = vec![Entry::new(
            "+ Create new branch...",
            "",
            Action::CreateBranch(String::new()),
        )];
        entries.extend(
            branches
                .iter()
                .map(|b| Entry::new(b, "", Action::Checkout(b.clone()))),
        );
        Self::new(Mode::Pick(entries), "Select a branch to checkout", "")
    }

    pub fn rename_symbol(name: &str) -> Self {
        Self::new(Mode::RenameSymbol, "New name", name)
    }

    pub fn places(hint: &'static str, places: Vec<Found>) -> Self {
        let entries = places
            .into_iter()
            .map(|p| {
                let label = format!("{}:{}", files::file_name(&p.path), p.line + 1);
                let (path, line, columns) = (p.path.clone(), p.line, p.columns);
                let mut entry = Entry::new(
                    label,
                    p.text,
                    Action::OpenAt {
                        path,
                        line,
                        columns,
                        preview: true,
                    },
                );
                entry.file = Some(p.path);
                entry
            })
            .collect();
        Self::new(Mode::Pick(entries), hint, "")
    }

    /// The symbols of an open file.
    pub fn symbols(
        symbols: Vec<Symbol>,
        path: &Path,
        text: &ropey::Rope,
        encoding: Encoding,
        theme: &theme::Theme,
    ) -> Self {
        let entries = symbols
            .into_iter()
            .map(|symbol| {
                let at = encoding.offset(text, symbol.span.start);
                let line = text.char_to_line(at);
                let column = at - text.line_to_char(line);
                let action = Action::OpenAt {
                    path: path.to_path_buf(),
                    line,
                    columns: column..column,
                    preview: true,
                };
                let depth = symbol.depth;
                Entry {
                    depth,
                    ..Entry::of_symbol(symbol, action, theme)
                }
            })
            .collect();
        Self::new(Mode::Pick(entries), "Go to a symbol in this file", "")
    }

    pub fn workspace_symbols() -> Self {
        Self::new(
            Mode::Symbols(Vec::new()),
            "Type the name of a symbol in this folder",
            "",
        )
    }

    /// Shows the symbols that a language server has found.
    pub fn symbols_came(&mut self, query: &str, symbols: Vec<Symbol>, theme: &theme::Theme) {
        let Mode::Symbols(entries) = &mut self.mode else {
            return;
        };
        if self.query != query {
            return;
        }
        *entries = symbols
            .into_iter()
            .filter_map(|symbol| {
                let path = symbol.path.clone()?;
                let start = symbol.span.start;
                let (line, column) = (start.line as usize, start.character as usize);
                let place = format!(
                    "{} {}:{}",
                    symbol.container,
                    files::file_name(&path),
                    line + 1
                );
                let action = Action::OpenAt {
                    path,
                    line,
                    columns: column..column,
                    preview: true,
                };
                let detail = place.trim().to_owned();
                Some(Entry {
                    detail,
                    ..Entry::of_symbol(symbol, action, theme)
                })
            })
            .collect();
        self.entries = rank(query, entries.iter().cloned());
        self.selected = 0;
    }

    pub fn new_branch() -> Self {
        Self::new(Mode::NewBranch, "Branch name", "")
    }
}

impl App {
    fn quick_entries(&self, quick: &Quick) -> Vec<Entry> {
        let query = quick.query.as_str();
        match &quick.mode {
            Mode::Pick(entries) | Mode::Symbols(entries) => rank(query, entries.iter().cloned()),
            Mode::RenameSymbol => {
                let name = query.trim();
                let action = Action::RenameSymbol(name.to_owned());
                let label = format!("Rename to '{name}'");
                if name.is_empty() {
                    Vec::new()
                } else {
                    vec![Entry::new(label, "", action)]
                }
            }
            Mode::NewBranch => {
                let name = query.trim().replace(' ', "-");
                if name.is_empty() {
                    Vec::new()
                } else {
                    let label = format!("Create branch '{name}'");
                    vec![Entry::new(label, "", Action::CreateBranch(name))]
                }
            }
            Mode::Anything => {
                if let Some(query) = query.strip_prefix('>') {
                    let commands = Cmd::ALL
                        .iter()
                        .filter(|c| self.is_enabled(**c))
                        .map(|&cmd| {
                            let mut entry = Entry::new(cmd.title(), "", Action::Run(cmd));
                            entry.keys = self.keymap.label(cmd);
                            entry
                        });
                    let mut entries = rank(query, commands);
                    if query.trim().is_empty() {
                        entries.sort_by(|a, b| a.label.cmp(&b.label));
                    }
                    entries
                } else if let Some(position) = query.strip_prefix(':') {
                    self.line_entry(position)
                } else {
                    self.file_entries(query)
                }
            }
        }
    }

    fn line_entry(&self, position: &str) -> Vec<Entry> {
        let Some(doc) = self.active_doc() else {
            return vec![Entry::new(
                "Open a text editor first to go to a line.",
                "",
                Action::FocusEditor,
            )];
        };
        let lines = doc.buffer.len_lines();
        let Some((line, column)) = parse_position(position) else {
            let label = format!("Type a line number between 1 and {lines} to navigate to.");
            return vec![Entry::new(label, "", Action::FocusEditor)];
        };
        let line = line.clamp(1, lines);
        let label = match column {
            1 => format!("Go to line {line}."),
            _ => format!("Go to line {line} and character {column}."),
        };
        vec![Entry::new(label, "", Action::Goto { line, column })]
    }

    fn file_entries(&self, query: &str) -> Vec<Entry> {
        const LIMIT: usize = 200;
        // "main.rs:10" opens the file at that line.
        let (query, position) = match query.rsplit_once(':') {
            Some((name, tail)) if tail.is_empty() || parse_position(tail).is_some() => {
                (name, parse_position(tail))
            }
            _ => (query, None),
        };
        let open: Vec<PathBuf> = self.docs.values().filter_map(|d| d.path.clone()).collect();
        let entry = |path: PathBuf, relative: &str, positions: Vec<usize>| {
            let name = files::file_name(&path);
            let folder = relative.strip_suffix(&name).unwrap_or(relative);
            let detail = folder.trim_end_matches(['/', '\\']).to_owned();
            let action = match position {
                Some((line, column)) => Action::OpenAt {
                    path: path.clone(),
                    line: line.max(1) - 1,
                    columns: column.max(1) - 1..column.max(1) - 1,
                    preview: false,
                },
                None => Action::Open {
                    path: path.clone(),
                    preview: false,
                },
            };
            Entry {
                label: name,
                detail,
                keys: String::new(),
                file: Some(path),
                symbol: None,
                depth: 0,
                positions,
                action,
            }
        };
        let root = self.root.clone().unwrap_or_default();
        let relative_to_root = |p: &PathBuf| {
            p.strip_prefix(&root)
                .map_or_else(|_| files::tildify(p), |r| r.display().to_string())
        };
        if query.trim().is_empty() {
            // Most recently visited files first.
            let mut recent: Vec<PathBuf> = Vec::new();
            for place in self.back.iter().rev() {
                if !recent.contains(&place.path) {
                    recent.push(place.path.clone());
                }
            }
            recent.extend(
                open.iter()
                    .filter(|p| !recent.contains(p))
                    .cloned()
                    .collect::<Vec<_>>(),
            );
            let mut entries: Vec<Entry> = recent
                .into_iter()
                .take(20)
                .map(|p| {
                    let relative = relative_to_root(&p);
                    entry(p, &relative, Vec::new())
                })
                .collect();
            let shown: Vec<PathBuf> = entries.iter().filter_map(|e| e.file.clone()).collect();
            entries.extend(
                self.index
                    .iter()
                    .map(|relative| (root.join(relative), relative))
                    .filter(|(path, _)| !shown.contains(path))
                    .take(LIMIT)
                    .map(|(path, relative)| entry(path, relative, Vec::new())),
            );
            return entries;
        }
        // Paths in the index are written like the system does it.
        let query = &query.replace('/', MAIN_SEPARATOR_STR);
        let mut hits: Vec<(i32, &str, Vec<usize>)> = self
            .index
            .iter()
            .filter_map(|relative| {
                let name_start = relative.rfind(['/', '\\']).map_or(0, |i| i + 1);
                let name = &relative[name_start..];
                if let Some(m) = fuzzy(query, name) {
                    return Some((m.score + 100, relative.as_str(), m.positions));
                }
                let m = fuzzy(query, relative)?;
                let skipped = relative[..name_start].chars().count();
                let positions = m.positions.iter().filter_map(|p| p.checked_sub(skipped));
                Some((m.score, relative.as_str(), positions.collect()))
            })
            .collect();
        hits.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.len().cmp(&b.1.len()))
                .then_with(|| a.1.cmp(b.1))
        });
        hits.truncate(LIMIT);
        hits.into_iter()
            .map(|(_, relative, positions)| entry(root.join(relative), relative, positions))
            .collect()
    }

    pub(super) fn show_quick(&mut self, ui: &Ui) {
        let Some(mut quick) = self.quick.take() else {
            return;
        };
        let theme = self.theme.clone();
        if quick.shown_for.as_deref() != Some(&quick.query) {
            let first = quick.shown_for.is_none();
            quick.entries = self.quick_entries(&quick);
            quick.entries.extend(quick.last.clone());
            if !first {
                quick.selected = 0;
            }
            quick.scroll = 0.0;
            quick.shown_for = Some(quick.query.clone());
            if matches!(quick.mode, Mode::Symbols(_)) {
                self.find_symbols(&quick.query);
            }
        }
        let screen = ui.ctx().content_rect();
        let width = 600.0_f32.min(screen.width() - 40.0);
        let room = ((screen.height() - 120.0) / ROW).max(1.0) as usize;
        let rows = quick.entries.len().min(MAX_ROWS).min(room).max(1);
        let size = vec2(width, 42.0 + rows as f32 * ROW + 6.0);

        let moved = draw::list_keys(ui, &mut quick.selected, quick.entries.len(), rows, true);
        let (enter, escape) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        let mut chosen = enter.then_some(quick.selected);
        let input_id = Id::new("quick-input");
        let area = Area::new(Id::new("quick"))
            .order(Order::Foreground)
            .fixed_pos(pos2(screen.center().x - width / 2.0, screen.top() + 6.0))
            .fade_in(false)
            .show(ui.ctx(), |ui| {
                let (rect, _) = ui.allocate_exact_size(size, Sense::click());
                draw::floating_box(ui.painter(), rect, 6, theme.quick_bg, &theme);
                let input =
                    Rect::from_min_size(rect.min + vec2(7.0, 7.0), vec2(width - 14.0, 27.0));
                let response =
                    Input::new(input_id, quick.hint).show(ui, input, &mut quick.query, &theme);
                // Tab would otherwise move on to whatever lies behind the box.
                let filter = egui::EventFilter {
                    tab: true,
                    ..Default::default()
                };
                ui.memory_mut(|m| m.set_focus_lock_filter(input_id, filter));
                if std::mem::take(&mut quick.focus) {
                    response.request_focus();
                    let end = egui::text::CCursor::new(quick.query.chars().count());
                    let start = if quick.query.starts_with(['>', ':']) {
                        end
                    } else {
                        Default::default()
                    };
                    let mut state =
                        egui::TextEdit::load_state(ui.ctx(), input_id).unwrap_or_default();
                    let range = egui::text::CCursorRange::two(start, end);
                    state.cursor.set_char_range(Some(range));
                    egui::TextEdit::store_state(ui.ctx(), input_id, state);
                }
                let list_rect = Rect::from_min_max(
                    pos2(rect.left() + 6.0, rect.top() + 41.0),
                    pos2(rect.right() - 6.0, rect.bottom() - 6.0),
                );
                if quick.entries.is_empty() {
                    let empty = match quick.mode {
                        Mode::NewBranch => "Please provide a new branch name",
                        Mode::RenameSymbol => "Please provide a name",
                        Mode::Anything if self.root.is_none() => "No folder is open",
                        _ => "No matching results",
                    };
                    let row = list_rect.shrink2(vec2(8.0, 0.0));
                    Text::new(theme.quick_fg).left(ui.painter(), row, empty);
                    return;
                }
                let list = draw::List {
                    id: Id::new("quick-list"),
                    row_height: ROW,
                    len: quick.entries.len(),
                };
                let reveal = (moved || quick.scroll == 0.0).then_some(quick.selected);
                let entries = &quick.entries;
                let selected = quick.selected;
                let (dark, file_icons) = (theme.dark, &self.file_icons);
                list.show(
                    ui,
                    list_rect,
                    &mut quick.scroll,
                    reveal,
                    &theme,
                    |ui, i, row| {
                        let Some(entry) = entries.get(i) else { return };
                        let response = ui.interact(row, Id::new(("quick-row", i)), Sense::click());
                        draw::name(&response, WidgetType::Button, &entry.label);
                        let lit = i == selected;
                        let painter = ui.painter();
                        if lit {
                            painter.rect_filled(row, 3.0, theme.quick_focus_bg);
                        } else if response.hovered() {
                            painter.rect_filled(row, 3.0, theme.list_hover);
                        }
                        let (fg, highlight) = if lit {
                            (theme.quick_focus_fg, theme.quick_focus_highlight)
                        } else {
                            (theme.quick_fg, theme.list_highlight)
                        };
                        let indent = if entry.positions.is_empty() {
                            entry.depth.min(8) as f32 * 12.0
                        } else {
                            0.0
                        };
                        let mut x = row.left() + 8.0 + indent;
                        if let Some((glyph, color)) = entry.symbol {
                            draw::icon(painter, pos2(x + 8.0, row.center().y), glyph, 15.0, color);
                            x += 22.0;
                        }
                        if let Some(file) = entry.file.as_ref().filter(|_| file_icons.shows()) {
                            let icon = Rect::from_center_size(
                                pos2(x + 8.0, row.center().y),
                                vec2(16.0, 16.0),
                            );
                            file_icons.file(painter, icon, file, dark);
                            x += 22.0;
                        }
                        let mut right = row.right() - 8.0;
                        if !entry.keys.is_empty() {
                            right = paint_keys(ui, row, right, &entry.keys, fg, &theme) - 8.0;
                        }
                        let mut job = draw::highlighted(
                            &entry.label,
                            &entry.positions,
                            Text::new(fg),
                            highlight,
                        );
                        draw::truncate(&mut job, right - x);
                        fonts::note_text(&job.text);
                        let galley = painter.layout_job(job);
                        let area =
                            Rect::from_min_max(pos2(x, row.top()), pos2(right, row.bottom()));
                        let used =
                            draw::paint_galley(painter, area, Align2::LEFT_CENTER, galley, fg);
                        if !entry.detail.is_empty() && used.right() + 20.0 < right {
                            let dim = Text::new(fg.gamma_multiply(0.7)).size(12.0);
                            dim.left(painter, area.with_min_x(used.right() + 8.0), &entry.detail);
                        }
                        if response.clicked() {
                            chosen = Some(i);
                        }
                    },
                );
            })
            .response;

        if enter && quick.shown_for.as_deref() != Some(&quick.query) {
            // The last letters arrived together with Enter, so the list does not know them yet.
            quick.entries = self.quick_entries(&quick);
            chosen = Some(0);
        }
        if quick.preview_from.is_some()
            && let Some(action) = quick.entries.get(quick.selected).map(|e| &e.action)
            && let Some(theme) = theme_of(action)
            && quick.previewed.as_ref() != Some(theme)
        {
            quick.previewed = Some(Arc::clone(theme));
            self.preview(action);
        }
        if let Some(entry) = chosen.and_then(|i| quick.entries.get(i)) {
            if let Some(before) = quick
                .preview_from
                .filter(|_| theme_of(&entry.action).is_none())
            {
                self.preview(&before);
            }
            self.actions.push(entry.action.clone());
            self.restore_focus();
            return;
        }
        let pressed_outside = ui.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !area.rect.contains(p))
        });
        if escape || pressed_outside {
            if let Some(before) = quick.preview_from {
                self.preview(&before);
            }
            self.restore_focus();
            return;
        }
        self.quick = Some(quick);
    }

    /// Shows a theme without choosing it.
    fn preview(&mut self, action: &Action) {
        match action {
            Action::SetTheme(name) => self.set_theme(name),
            Action::SetIconTheme(id) => self.set_icon_theme(id),
            _ => {}
        }
    }

    /// Lets go of a popup's input so that the main view gets the keyboard back.
    pub(super) fn restore_focus(&mut self) {
        self.ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }
}

/// The color theme or icon theme that an entry stands for.
fn theme_of(action: &Action) -> Option<&Arc<str>> {
    match action {
        Action::SetTheme(name) | Action::SetIconTheme(name) => Some(name),
        _ => None,
    }
}

/// Draws a keybinding as small key caps ending at `right`; returns their left edge.
fn paint_keys(
    ui: &Ui,
    row: Rect,
    right: f32,
    keys: &str,
    fg: egui::Color32,
    theme: &super::theme::Theme,
) -> f32 {
    let painter = ui.painter();
    let text = Text::new(fg).size(11.0);
    let mut x = right;
    for (n, stroke) in keys.split(' ').rev().enumerate() {
        if n > 0 {
            x -= 6.0;
        }
        // "Ctrl++" would split into empty parts; the last key is whatever follows the modifiers.
        let mut caps: Vec<&str> = Vec::new();
        let mut rest = stroke;
        for modifier in ["Ctrl", "Shift", "Alt"] {
            if let Some(tail) = rest
                .strip_prefix(modifier)
                .and_then(|t| t.strip_prefix('+'))
            {
                caps.push(modifier);
                rest = tail;
            }
        }
        caps.push(rest);
        for cap in caps.into_iter().rev() {
            let w = (text.width(painter, cap) + 10.0).max(18.0);
            let r = Rect::from_min_size(pos2(x - w, row.center().y - 9.0), vec2(w, 18.0));
            painter.rect_filled(r, 3.0, theme.keybinding_bg);
            draw::outline(painter, r, 3.0, theme.keybinding_border);
            text.center(painter, r, cap);
            x -= w + 3.0;
        }
    }
    x
}

fn rank(query: &str, entries: impl Iterator<Item = Entry>) -> Vec<Entry> {
    let query = query.trim();
    let mut hits: Vec<(i32, Entry)> = entries
        .filter_map(|mut entry| {
            // Shortcuts can also be found by their key.
            let by_key = || fuzzy(query, &entry.keys).filter(|_| !entry.keys.is_empty());
            let score = match fuzzy(query, &entry.label) {
                Some(m) => {
                    entry.positions = m.positions;
                    m.score
                }
                None => by_key()?.score,
            };
            Some((score, entry))
        })
        .collect();
    // The sort is stable, so an empty query keeps the original order.
    hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    hits.into_iter().map(|(_, entry)| entry).collect()
}

/// Parses "12", "12:5" or "12,5".
fn parse_position(text: &str) -> Option<(usize, usize)> {
    let mut parts = text.trim().split([':', ',']);
    let line = parts.next()?.trim().parse().ok()?;
    let column = parts
        .next()
        .and_then(|c| c.trim().parse().ok())
        .unwrap_or(1);
    Some((line, column))
}

/// Icon used for the search box in the title bar.
pub const SEARCH_GLYPH: char = codicon::SEARCH;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_parse() {
        assert_eq!(parse_position("12"), Some((12, 1)));
        assert_eq!(parse_position("12:5"), Some((12, 5)));
        assert_eq!(parse_position("3, 4"), Some((3, 4)));
        assert_eq!(parse_position("x"), None);
        assert_eq!(parse_position(""), None);
    }

    #[test]
    fn ranking_keeps_order_without_a_query() {
        let entries = ["b", "a", "ab"].map(|l| Entry::new(l, "", Action::FocusEditor));
        let labels = |q: &str| -> Vec<String> {
            rank(q, entries.iter().cloned())
                .into_iter()
                .map(|e| e.label)
                .collect()
        };
        assert_eq!(labels(""), ["b", "a", "ab"]);
        assert_eq!(labels("a"), ["a", "ab"]);
    }
}
