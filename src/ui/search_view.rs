//! Search and replace across the folder, in the side bar.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use egui::{Id, Key, Rect, Sense, Ui, WidgetType, pos2, vec2};

use super::app::{Action, App, CancelFlag, Message};
use super::draw::{self, IconButton, Input, Text, ToolbarRight};
use super::{codicon, file_icons, fonts};
use crate::core::files::{self, Contents};
use crate::core::find::Query;
use crate::core::platform;
use crate::core::workspace_search::{self, FileHits, MAX_RESULTS, Request};

const ROW: f32 = 22.0;

#[derive(Default)]
pub struct SearchView {
    pub query: Query,
    replacement: String,
    pub show_replace: bool,
    include: String,
    exclude: String,
    show_details: bool,
    results: Vec<FileHits>,
    collapsed: HashSet<PathBuf>,
    id: u64,
    running: bool,
    is_replacing: bool,
    /// A search has finished since the query last changed.
    finished: bool,
    limited: bool,
    error: Option<String>,
    cancel: CancelFlag,
    due: Option<Instant>,
    scroll: f32,
    /// Hit that F4 went to last.
    at: Option<usize>,
    pub focus: bool,
}

/// One line of the result list: a file, or a hit within it.
enum Line {
    File(usize),
    Hit(usize, usize),
}

impl SearchView {
    pub fn clear(&mut self) {
        self.cancel.restart();
        self.results.clear();
        self.running = false;
        self.finished = false;
        self.error = None;
        self.limited = false;
        self.at = None;
        self.id += 1;
    }

    pub fn add(&mut self, id: u64, hits: FileHits) {
        if id == self.id {
            // Worker threads finish in any order; keep the list sorted.
            let at = self.results.partition_point(|r| r.path < hits.path);
            self.results.insert(at, hits);
        }
    }

    pub fn done(&mut self, id: u64, result: Result<bool>) {
        if id != self.id {
            return;
        }
        self.running = false;
        self.finished = true;
        match result {
            Ok(limited) => self.limited = limited,
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    /// Limits the search to a folder.
    pub fn search_in(&mut self, relative: &Path) {
        self.show_details = !relative.as_os_str().is_empty();
        self.include = if self.show_details {
            format!("./{}", platform::slashed(&relative.to_string_lossy()))
        } else {
            String::new()
        };
        self.focus = true;
        self.due = Some(Instant::now());
    }

    pub fn hits(&self) -> usize {
        self.results.iter().map(|r| r.hits.len()).sum()
    }

    /// The next or previous hit in the list, going around at the ends.
    pub fn step(&mut self, forward: bool) -> Option<Action> {
        let n = self.hits();
        if n == 0 {
            return None;
        }
        let at = match self.at {
            Some(at) if forward => (at + 1) % n,
            Some(at) => (at.min(n) + n - 1) % n,
            None => 0,
        };
        self.at = Some(at);
        let mut all = self
            .results
            .iter()
            .flat_map(|f| f.hits.iter().map(move |h| (f, h)));
        let (file, hit) = all.nth(at)?;
        Some(Action::OpenAt {
            path: file.path.clone(),
            line: hit.line,
            columns: hit.columns.clone(),
            preview: true,
        })
    }

    pub fn search_soon(&mut self) {
        self.due = Some(Instant::now() + Duration::from_millis(250));
    }

    fn summary(&self) -> String {
        if self.query.text.is_empty() {
            return String::new();
        }
        let hits = self.hits();
        if self.running && hits == 0 {
            return "Searching...".into();
        }
        if hits == 0 && self.finished {
            return "No results found. Review your settings for configured exclusions and check your gitignore files.".into();
        }
        let plural = |n: usize, one: &str| {
            if n == 1 {
                format!("{n} {one}")
            } else {
                format!("{n} {one}s")
            }
        };
        let text = format!(
            "{} in {}",
            plural(hits, "result"),
            plural(self.results.len(), "file")
        );
        if self.limited {
            format!("{text} (only the first {MAX_RESULTS} are shown)")
        } else {
            text
        }
    }
}

impl App {
    fn start_search(&mut self) {
        self.search.clear();
        let Some(root) = self.root.clone() else {
            return;
        };
        if self.search.query.text.is_empty() {
            return;
        }
        let id = self.search.id;
        self.search.running = true;
        let cancel = self.search.cancel.restart();
        let request = Request {
            query: self.search.query.clone(),
            include: self.search.include.clone(),
            exclude: self.search.exclude.clone(),
        };
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.spawn(move || {
            let result = workspace_search::search(&root, &request, &cancel, |hits| {
                drop(tx.send(Message::Hits(id, hits)));
                ctx.request_repaint();
            });
            Some(Message::SearchDone(id, result))
        });
    }

    pub(super) fn show_search(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        if let Some(due) = self.search.due {
            match due.checked_duration_since(Instant::now()) {
                Some(wait) => ui.ctx().request_repaint_after(wait),
                None => {
                    self.search.due = None;
                    self.start_search();
                }
            }
        }
        let left = rect.left() + 20.0;
        let right = rect.right() - 12.0;
        let mut y = rect.top() + 2.0;
        let mut changed = false;
        let mut submit = false;

        // Query, with the replace toggle at its left.
        let query = Rect::from_min_max(pos2(left, y), pos2(right, y + 26.0));
        let toggle_height = if self.search.show_replace { 56.0 } else { 26.0 };
        let toggle = Rect::from_min_size(pos2(rect.left() + 2.0, y), vec2(16.0, toggle_height));
        let chevron = if self.search.show_replace {
            codicon::CHEVRON_DOWN
        } else {
            codicon::CHEVRON_RIGHT
        };
        if IconButton::new(chevron, "Toggle Replace")
            .show(ui, toggle, &theme)
            .clicked()
        {
            self.search.show_replace = !self.search.show_replace;
        }
        let id = Id::new("search-query");
        let response = Input::new(id, "Search")
            .trailing(66.0)
            .error(self.search.error.is_some())
            .show(ui, query, &mut self.search.query.text, &theme);
        if std::mem::take(&mut self.search.focus) {
            response.request_focus();
            select_all(ui, id, &self.search.query.text);
        }
        changed |= response.changed();
        submit |= response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let mut x = query.right() - 23.0;
        for (glyph, label, on) in [
            (
                codicon::REGEX,
                "Use Regular Expression",
                &mut self.search.query.regex,
            ),
            (
                codicon::WHOLE_WORD,
                "Match Whole Word",
                &mut self.search.query.whole_word,
            ),
            (
                codicon::CASE_SENSITIVE,
                "Match Case",
                &mut self.search.query.case_sensitive,
            ),
        ] {
            let r = Rect::from_min_size(pos2(x, y + 3.0), vec2(20.0, 20.0));
            changed |= draw::option_toggle(ui, r, glyph, label, on, &theme);
            x -= 21.0;
        }
        y += 30.0;
        if self.search.show_replace {
            let area = Rect::from_min_max(pos2(left, y), pos2(right - 28.0, y + 26.0));
            Input::new(Id::new("search-replace"), "Replace").show(
                ui,
                area,
                &mut self.search.replacement,
                &theme,
            );
            draw::tab_between(ui, [id, Id::new("search-replace")]);
            let button = Rect::from_min_size(pos2(right - 24.0, y + 2.0), vec2(22.0, 22.0));
            let replace = IconButton::new(codicon::REPLACE_ALL, "Replace All");
            if replace.show(ui, button, &theme).clicked() {
                self.replace_in_files();
            }
            y += 30.0;
        }

        // Include and exclude patterns.
        let more = Rect::from_min_size(pos2(right - 22.0, y - 2.0), vec2(22.0, 18.0));
        let button = IconButton::new(codicon::ELLIPSIS, "Toggle Search Details");
        if button.show(ui, more, &theme).clicked() {
            self.search.show_details = !self.search.show_details;
        }
        if self.search.show_details {
            for (label, hint, text) in [
                (
                    "files to include",
                    "e.g. *.ts, src/**/include",
                    &mut self.search.include,
                ),
                (
                    "files to exclude",
                    "e.g. *.ts, src/**/exclude",
                    &mut self.search.exclude,
                ),
            ] {
                let line = Rect::from_min_max(pos2(left, y), pos2(right - 24.0, y + 16.0));
                Text::new(theme.side_fg)
                    .size(11.0)
                    .left(ui.painter(), line, label);
                y += 18.0;
                let area = Rect::from_min_max(pos2(left, y), pos2(right, y + 26.0));
                let response = Input::new(Id::new(label), hint).show(ui, area, text, &theme);
                changed |= response.changed();
                y += 32.0;
            }
        } else {
            y += 18.0;
        }
        if submit {
            self.search.due = Some(Instant::now());
        } else if changed {
            self.search.search_soon();
        }

        // Summary or error.
        let (message, color) = match &self.search.error {
            Some(error) => (error.clone(), theme.error),
            None => (self.search.summary(), theme.description),
        };
        if !message.is_empty() {
            let mut job = egui::text::LayoutJob::default();
            job.append(&message, 0.0, Text::new(color).format());
            job.wrap.max_width = right - left;
            job.wrap.max_rows = 5;
            fonts::note_text(&job.text);
            let galley = ui.painter().layout_job(job);
            let height = galley.size().y;
            ui.painter().galley(pos2(left, y), galley, color);
            y += height + 8.0;
        }
        let body = rect.with_min_y(y);
        if body.height() > 10.0 {
            self.show_results(ui, body);
        }
    }

    fn show_results(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        let lines: Vec<Line> = self
            .search
            .results
            .iter()
            .enumerate()
            .flat_map(|(f, file)| {
                let open = !self.search.collapsed.contains(&file.path);
                let hits = if open { file.hits.len() } else { 0 };
                std::iter::once(Line::File(f)).chain((0..hits).map(move |h| Line::Hit(f, h)))
            })
            .collect();
        let list = draw::List {
            id: Id::new("search-results"),
            row_height: ROW,
            len: lines.len(),
        };
        let root = self.root.clone().unwrap_or_default();
        let mut scroll = self.search.scroll;
        let mut toggle = None;
        let mut dismiss = None;
        let results = &self.search.results;
        let actions = &mut self.actions;
        list.show(ui, rect, &mut scroll, None, &theme, |ui, i, row| {
            let response = ui.interact(row, Id::new(("search-row", i)), Sense::click());
            let hovered = ui.rect_contains_pointer(row);
            if hovered {
                draw::row(ui.painter(), row, theme.list_hover);
            }
            let y = row.center().y;
            match lines[i] {
                Line::File(f) => {
                    let file = &results[f];
                    let name = files::file_name(&file.path);
                    draw::name(&response, WidgetType::Button, &name);
                    let open = !self.search.collapsed.contains(&file.path);
                    let glyph = if open {
                        codicon::CHEVRON_DOWN
                    } else {
                        codicon::CHEVRON_RIGHT
                    };
                    let painter = ui.painter();
                    draw::icon(painter, pos2(row.left() + 12.0, y), glyph, 16.0, theme.icon);
                    let icons = &self.file_icons;
                    let icon = file_icons::around(pos2(row.left() + 30.0, y));
                    icons.file(painter, icon, &file.path, theme.dark);
                    let area = Rect::from_min_max(
                        pos2(
                            row.left() + if icons.shows() { 42.0 } else { 22.0 },
                            row.top(),
                        ),
                        pos2(row.right() - 44.0, row.bottom()),
                    );
                    let used = Text::new(theme.side_fg).left(painter, area, &name);
                    let dir = file
                        .path
                        .parent()
                        .and_then(|p| p.strip_prefix(&root).ok())
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    let rest = area.with_min_x(used.right() + 6.0);
                    Text::new(theme.description)
                        .size(12.0)
                        .left(painter, rest, &dir);
                    if hovered {
                        let mut bar = ToolbarRight::new(row, 10.0);
                        let button = IconButton::new(codicon::CLOSE, "Dismiss").salt(i);
                        if button.show(ui, bar.next(), &theme).clicked() {
                            dismiss = Some(f);
                        }
                    } else {
                        badge(ui, row, &file.hits.len().to_string(), &theme);
                    }
                    if response.clicked() {
                        toggle = Some(file.path.clone());
                    }
                }
                Line::Hit(f, h) => {
                    let (file, hit) = (&results[f], &results[f].hits[h]);
                    draw::name(&response, WidgetType::Button, &hit.preview);
                    let area = Rect::from_min_max(
                        pos2(row.left() + 42.0, row.top()),
                        pos2(row.right() - 12.0, row.bottom()),
                    );
                    let mut job = egui::text::LayoutJob::default();
                    let text = Text::new(theme.side_fg);
                    let chars: Vec<char> = hit
                        .preview
                        .chars()
                        .map(|c| if c == '\t' { ' ' } else { c })
                        .collect();
                    let range = hit.highlight.clone();
                    for (part, lit) in [
                        (&chars[..range.start], false),
                        (&chars[range.clone()], true),
                        (&chars[range.end..], false),
                    ] {
                        let mut format = text.format();
                        if lit {
                            format.background = theme.find_other;
                        }
                        job.append(&part.iter().collect::<String>(), 0.0, format);
                    }
                    draw::truncate(&mut job, area.width());
                    fonts::note_text(&job.text);
                    let galley = ui.painter().layout_job(job);
                    draw::paint_galley(
                        ui.painter(),
                        area,
                        egui::Align2::LEFT_CENTER,
                        galley,
                        theme.side_fg,
                    );
                    if response.clicked() || response.double_clicked() {
                        actions.push(Action::OpenAt {
                            path: file.path.clone(),
                            line: hit.line,
                            columns: hit.columns.clone(),
                            preview: !response.double_clicked(),
                        });
                    }
                }
            }
        });
        self.search.scroll = scroll;
        if let Some(path) = toggle
            && !self.search.collapsed.remove(&path)
        {
            self.search.collapsed.insert(path);
        }
        if let Some(i) = dismiss {
            self.search.results.remove(i);
        }
    }

    /// Replaces in every listed file: open documents through undoable edits, others on disk, which
    /// can take seconds and happens on a worker thread.
    fn replace_in_files(&mut self) {
        let query = self.search.query.clone();
        let Some(Ok(regex)) = query.compile() else {
            return;
        };
        // The list is still the one from before, and replacing twice could go wrong.
        if std::mem::replace(&mut self.search.is_replacing, true) {
            return;
        }
        let replacement = self.search.replacement.clone();
        let mut done = Replaced::default();
        let mut others = Vec::new();
        for path in self.search.results.iter().map(|r| r.path.clone()) {
            let mut docs = self.docs.values_mut();
            let Some(doc) = docs.find(|d| d.path.as_ref() == Some(&path)) else {
                others.push(path);
                continue;
            };
            let text = doc.buffer.rope().to_string();
            let (new, n) = workspace_search::replace_text(&query, &regex, &text, &replacement);
            doc.buffer.set_text(&new, &[]);
            done.add(n);
        }
        self.spawn(move || {
            for path in others {
                let replaced = files::read(&path).and_then(|(contents, _)| {
                    let Contents::Text(text) = contents else {
                        return Ok(0);
                    };
                    let (new, n) =
                        workspace_search::replace_text(&query, &regex, &text, &replacement);
                    if n > 0 {
                        files::write(&path, &new)?;
                    }
                    Ok(n)
                });
                match replaced {
                    Ok(n) => done.add(n),
                    Err(e) => done.errors.push(format!("{e:#}")),
                }
            }
            Some(Message::Replaced(done))
        });
    }

    pub(super) fn replaced(&mut self, done: Replaced) {
        self.search.is_replacing = false;
        // A full disk would fill the window with messages.
        const MOST: usize = 3;
        let more = done.errors.len().saturating_sub(MOST);
        for (i, error) in done.errors.into_iter().enumerate() {
            if i < MOST {
                self.error(error);
            } else {
                self.log("error", &error);
            }
        }
        if more > 0 {
            self.error(format!(
                "{more} more files were not changed. The Output panel lists them."
            ));
        }
        self.notify(format!(
            "Replaced {} occurrences across {} files.",
            done.count, done.files
        ));
        self.search.search_soon();
        self.refresh_git();
    }
}

/// What came of replacing in files.
#[derive(Debug, Default)]
pub struct Replaced {
    count: usize,
    files: usize,
    errors: Vec<String>,
}

impl Replaced {
    fn add(&mut self, count: usize) {
        self.count += count;
        self.files += usize::from(count > 0);
    }
}

pub fn badge(ui: &Ui, row: Rect, text: &str, theme: &super::theme::Theme) {
    let painter = ui.painter();
    let style = Text::new(theme.badge_fg).size(11.0);
    let w = (style.width(painter, text) + 8.0).max(18.0);
    let r = Rect::from_center_size(
        pos2(row.right() - 14.0 - w / 2.0, row.center().y),
        vec2(w, 18.0),
    );
    painter.rect_filled(r, 9.0, theme.badge_bg);
    style.center(painter, r, text);
}

/// Selects the whole text of an input.
pub fn select_all(ui: &Ui, id: Id, text: &str) {
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    let range = egui::text::CCursorRange::two(
        egui::text::CCursor::new(0),
        egui::text::CCursor::new(text.chars().count()),
    );
    state.cursor.set_char_range(Some(range));
    egui::TextEdit::store_state(ui.ctx(), id, state);
}
