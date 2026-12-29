//! Errors and warnings of language servers: where they are now, and the Problems panel.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use egui::{Align2, Color32, Id, Painter, Rect, Sense, Shape, Stroke, Ui, WidgetType, pos2, vec2};

use super::app::{Action, App};
use super::document::{DocId, Document};
use super::draw::{self, Text};
use super::theme::Theme;
use super::{codicon, icons};
use crate::core::buffer::Buffer;
use crate::core::editing::word_at;
use crate::core::files;
use crate::lsp::{Diagnostic, Encoding, Severity};

/// More of them in one file help nobody.
const MAX_PER_FILE: usize = 1000;
const ROW: f32 = 22.0;

#[derive(Clone, Debug)]
pub struct Problem {
    pub server: u64,
    encoding: Encoding,
    /// Chars in the document, if the file is open.
    pub range: Range<usize>,
    pub line: usize,
    pub column: usize,
    pub inner: Diagnostic,
}

impl Problem {
    /// "ruff(F401)", as VS Code writes it.
    pub fn origin(&self) -> String {
        match (self.inner.source.as_str(), self.inner.code.as_str()) {
            (source, "") => source.to_owned(),
            ("", code) => code.to_owned(),
            (source, code) => format!("{source}({code})"),
        }
    }

    fn locate(&mut self, buffer: &Buffer) {
        self.range = visible(buffer, self.encoding.range(buffer.rope(), self.inner.span));
        self.place(buffer);
    }

    fn place(&mut self, buffer: &Buffer) {
        self.line = buffer.line_of(self.range.start);
        self.column = self.range.start - buffer.line_start(self.line);
    }
}

/// Makes sure that there is something to underline.
fn visible(buffer: &Buffer, range: Range<usize>) -> Range<usize> {
    if !range.is_empty() {
        return range;
    }
    let word = word_at(buffer, range.start);
    if !word.is_empty() {
        return word;
    }
    let line = buffer.line_of(range.start);
    if range.start < buffer.line_end(line) {
        range.start..range.start + 1
    } else {
        range.start.saturating_sub(1).max(buffer.line_start(line))..range.start
    }
}

#[derive(Default)]
struct File {
    /// The document and its version that the ranges belong to.
    located: Option<(DocId, u64)>,
    /// Sorted by position.
    items: Vec<Problem>,
}

impl File {
    /// Moves the ranges along with what was typed since the last time.
    fn follow(&mut self, doc: &Document) {
        let now = (doc.id, doc.buffer.version());
        if self.located == Some(now) {
            return;
        }
        let before = self.located.filter(|(id, _)| *id == doc.id);
        let deltas = before.and_then(|(_, version)| doc.buffer.deltas_since(version));
        match deltas {
            Some(deltas) => {
                let deltas: Vec<_> = deltas.collect();
                for item in &mut self.items {
                    for delta in &deltas {
                        item.range = delta.map(item.range.start)..delta.map(item.range.end);
                    }
                    item.place(&doc.buffer);
                }
            }
            None => self.items.iter_mut().for_each(|i| i.locate(&doc.buffer)),
        }
        self.located = Some(now);
    }

    fn sort(&mut self) {
        self.items
            .sort_by_key(|i| (i.line, i.column, i.inner.severity));
    }
}

#[derive(Default)]
pub struct Problems {
    files: BTreeMap<PathBuf, File>,
    errors: usize,
    warnings: usize,
    collapsed: HashSet<PathBuf>,
    scroll: f32,
}

enum Row<'a> {
    File(&'a Path, usize),
    Item(&'a Path, &'a Problem),
}

impl Problems {
    /// Replaces what a server had to say about a file.
    pub fn set(
        &mut self,
        server: u64,
        encoding: Encoding,
        path: PathBuf,
        items: Vec<Diagnostic>,
        doc: Option<&Document>,
    ) {
        let file = self.files.entry(path.clone()).or_default();
        if let Some(doc) = doc {
            file.follow(doc);
        }
        file.items.retain(|i| i.server != server);
        file.items
            .extend(items.into_iter().take(MAX_PER_FILE).map(|inner| {
                let start = inner.span.start;
                let mut item = Problem {
                    server,
                    encoding,
                    range: 0..0,
                    line: start.line as usize,
                    column: start.character as usize,
                    inner,
                };
                if let Some(doc) = doc {
                    item.locate(&doc.buffer);
                }
                item
            }));
        file.sort();
        if file.items.is_empty() {
            self.files.remove(&path);
        }
        self.count();
    }

    /// Forgets everything that a server has said.
    pub fn forget(&mut self, server: u64) {
        for file in self.files.values_mut() {
            file.items.retain(|i| i.server != server);
        }
        self.files.retain(|_, f| !f.items.is_empty());
        self.count();
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    fn count(&mut self) {
        let of = |severity| {
            let all = self.files.values().flat_map(|f| &f.items);
            all.filter(|i| i.inner.severity == severity).count()
        };
        (self.errors, self.warnings) = (of(Severity::Error), of(Severity::Warning));
    }

    pub fn counts(&self) -> (usize, usize) {
        (self.errors, self.warnings)
    }

    /// The problems of an open document, at their current places.
    pub fn of(&mut self, doc: &Document) -> &[Problem] {
        let file = doc.path.as_ref().and_then(|p| self.files.get_mut(p));
        let Some(file) = file else { return &[] };
        file.follow(doc);
        &file.items
    }

    /// The color for the name of a file that has problems.
    pub fn color(&self, path: &Path, theme: &Theme) -> Option<Color32> {
        let worst = self
            .files
            .get(path)?
            .items
            .iter()
            .map(|i| i.inner.severity)
            .min()?;
        match worst {
            Severity::Error => Some(theme.error),
            Severity::Warning => Some(theme.warning),
            Severity::Info | Severity::Hint => None,
        }
    }

    /// The problem after or before a place, going through all files in turn.
    pub fn step(
        &self,
        path: Option<&Path>,
        at: (usize, usize),
        forward: bool,
    ) -> Option<(PathBuf, usize, usize)> {
        let all: Vec<(&Path, usize, usize)> = self
            .files
            .iter()
            .flat_map(|(path, file)| {
                let listed = file
                    .items
                    .iter()
                    .filter(|i| i.inner.severity <= Severity::Warning);
                listed.map(move |i| (path.as_path(), i.line, i.column))
            })
            .collect();
        let here = path.map(|p| (p, at.0, at.1));
        let found = match here {
            None => all.first(),
            Some(here) if forward => all.iter().find(|p| **p > here).or(all.first()),
            Some(here) => all.iter().rev().find(|p| **p < here).or(all.last()),
        };
        found.map(|(path, line, column)| (path.to_path_buf(), *line, *column))
    }

    fn rows(&self) -> Vec<Row<'_>> {
        let mut rows = Vec::new();
        for (path, file) in &self.files {
            let listed = || {
                file.items
                    .iter()
                    .filter(|i| i.inner.severity != Severity::Hint)
            };
            let count = listed().count();
            if count == 0 {
                continue;
            }
            rows.push(Row::File(path, count));
            if !self.collapsed.contains(path) {
                rows.extend(listed().map(|i| Row::Item(path, i)));
            }
        }
        rows
    }
}

pub fn severity_icon(severity: Severity, theme: &Theme) -> (char, Color32) {
    match severity {
        Severity::Error => (codicon::ERROR, theme.error),
        Severity::Warning => (codicon::WARNING, theme.warning),
        Severity::Info | Severity::Hint => (codicon::INFO, theme.info),
    }
}

/// The wavy line below a problem.
pub fn squiggle(painter: &Painter, from: f32, to: f32, y: f32, color: Color32) {
    const STEP: f32 = 2.5;
    let clip = painter.clip_rect();
    let (from, to) = (from.max(clip.left() - 4.0), to.min(clip.right() + 4.0));
    if to <= from {
        return;
    }
    let count = ((to - from) / STEP).ceil() as usize;
    let points = (0..=count).map(|i| {
        let x = (from + i as f32 * STEP).min(to);
        pos2(x, if i % 2 == 0 { y } else { y - 2.0 })
    });
    painter.add(Shape::line(points.collect(), Stroke::new(1.0, color)));
}

impl App {
    /// Goes to the next problem and tells what it is.
    pub(super) fn step_problem(&mut self, forward: bool) {
        let here = self.active_editor().map(|(doc, view)| {
            let head = view.cursors.primary().head;
            let line = doc.buffer.line_of(head);
            (doc.path.clone(), (line, head - doc.buffer.line_start(line)))
        });
        let (path, at) = here.unwrap_or_default();
        let Some((path, line, column)) = self.problems.step(path.as_deref(), at, forward) else {
            return self.note("No problems have been found.");
        };
        self.act(Action::OpenAt {
            path,
            line,
            columns: column..column,
            preview: true,
        });
        self.show_hover_at_cursor();
    }

    pub(super) fn show_problems(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        let rows = self.problems.rows();
        if rows.is_empty() {
            let area =
                Rect::from_min_size(rect.min + vec2(20.0, 0.0), vec2(rect.width() - 20.0, 24.0));
            let text = if self.languages.is_idle() {
                "No language server is running. Install one for your language in the Extensions view."
            } else {
                "No problems have been detected in the workspace."
            };
            Text::new(theme.foreground).left(ui.painter(), area, text);
            return;
        }
        let list = draw::List {
            id: Id::new("problems"),
            row_height: ROW,
            len: rows.len(),
        };
        let mut scroll = self.problems.scroll;
        let (mut toggled, mut opened) = (None, None);
        let root = self.root.clone().unwrap_or_default();
        list.show(ui, rect, &mut scroll, None, &theme, |ui, i, row| {
            let Some(entry) = rows.get(i) else { return };
            let response = ui.interact(row, Id::new(("problem", i)), Sense::click());
            let painter = ui.painter();
            if response.hovered() {
                draw::row(painter, row, theme.list_hover);
            }
            match entry {
                Row::File(path, count) => {
                    let name = files::file_name(path);
                    draw::name(&response, WidgetType::Button, &name);
                    let folded = self.problems.collapsed.contains(*path);
                    let glyph = if folded {
                        codicon::CHEVRON_RIGHT
                    } else {
                        codicon::CHEVRON_DOWN
                    };
                    let y = row.center().y;
                    draw::icon(painter, pos2(row.left() + 14.0, y), glyph, 14.0, theme.icon);
                    draw::file_icon(
                        painter,
                        pos2(row.left() + 32.0, y),
                        icons::for_file(path, theme.dark),
                    );
                    let area = row.with_min_x(row.left() + 44.0);
                    let used = Text::new(theme.foreground).left(painter, area, &name);
                    let folder = path.parent().unwrap_or(path);
                    let folder = folder
                        .strip_prefix(&root)
                        .map_or_else(|_| files::tildify(folder), |p| p.display().to_string());
                    let dim = Text::new(theme.description).size(12.0);
                    let used = dim.left(painter, area.with_min_x(used.right() + 8.0), &folder);
                    let badge = Text::new(theme.badge_fg).size(11.0);
                    let count = count.to_string();
                    let width = (badge.width(painter, &count) + 10.0).max(18.0);
                    let r = Rect::from_center_size(
                        pos2(used.right() + 10.0 + width / 2.0, y),
                        vec2(width, 16.0),
                    );
                    painter.rect_filled(r, 8.0, theme.badge_bg);
                    badge.center(painter, r, &count);
                    if response.clicked() {
                        toggled = Some(path.to_path_buf());
                    }
                }
                Row::Item(path, item) => {
                    let message = item.inner.message.lines().next().unwrap_or_default();
                    draw::name(&response, WidgetType::Button, message);
                    let (glyph, color) = severity_icon(item.inner.severity, &theme);
                    draw::icon(
                        painter,
                        pos2(row.left() + 44.0, row.center().y),
                        glyph,
                        14.0,
                        color,
                    );
                    let place = format!(" [Ln {}, Col {}]", item.line + 1, item.column + 1);
                    let dim = Text::new(theme.description).size(12.0);
                    let tail = format!("{}{place}", item.origin());
                    let tail_width = dim.width(painter, &tail);
                    let area = row
                        .with_min_x(row.left() + 56.0)
                        .with_max_x(row.right() - 12.0);
                    let room = (area.width() - tail_width - 8.0).max(60.0);
                    let galley = Text::new(theme.foreground).layout(painter, message, room);
                    let used = draw::paint_galley(
                        painter,
                        area,
                        Align2::LEFT_CENTER,
                        galley,
                        theme.foreground,
                    );
                    dim.left(painter, area.with_min_x(used.right() + 8.0), &tail);
                    let response = response.on_hover_text(&item.inner.message);
                    if response.clicked() {
                        let columns = item.column..item.column + item.range.len();
                        opened = Some(Action::OpenAt {
                            path: path.to_path_buf(),
                            line: item.line,
                            columns,
                            preview: true,
                        });
                    }
                }
            }
        });
        self.problems.scroll = scroll;
        if let Some(path) = toggled
            && !self.problems.collapsed.remove(&path)
        {
            self.problems.collapsed.insert(path);
        }
        if let Some(action) = opened {
            self.actions.push(action);
            self.focus_editor();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::buffer::{Edit, EditKind};
    use crate::core::settings::Settings;
    use crate::lsp::{Position, Span};

    fn problem(line: u32, from: u32, to: u32, severity: Severity) -> Diagnostic {
        Diagnostic {
            span: Span {
                start: Position {
                    line,
                    character: from,
                },
                end: Position {
                    line,
                    character: to,
                },
            },
            severity,
            message: "no".to_owned(),
            source: "test".to_owned(),
            code: "1".to_owned(),
            unnecessary: false,
            deprecated: false,
            raw: serde_json::Value::Null,
        }
    }

    fn document(text: &str) -> Document {
        let mut doc = Document::missing(1, Path::new("/a/b.rs"), &Settings::default());
        doc.buffer = Buffer::from_text(text);
        doc
    }

    #[test]
    fn they_move_with_the_text() {
        let mut doc = document("let a = b;\nc\n");
        let mut problems = Problems::default();
        let path = PathBuf::from("/a/b.rs");
        let items = vec![
            problem(1, 0, 1, Severity::Warning),
            problem(0, 8, 9, Severity::Error),
        ];
        problems.set(1, Encoding::Utf16, path.clone(), items, Some(&doc));
        assert_eq!(problems.counts(), (1, 1));
        doc.buffer
            .apply(&[Edit::new(0..0, "\n\n")], &[], &[], EditKind::Other);
        let now: Vec<_> = problems
            .of(&doc)
            .iter()
            .map(|p| (p.range.clone(), p.line))
            .collect();
        assert_eq!(now, [(10..11, 2), (13..14, 3)]);
        // Another server does not disturb the first.
        problems.set(
            2,
            Encoding::Utf16,
            path.clone(),
            vec![problem(0, 0, 0, Severity::Hint)],
            Some(&doc),
        );
        assert_eq!(problems.of(&doc).len(), 3);
        problems.forget(1);
        assert_eq!((problems.of(&doc).len(), problems.counts()), (1, (0, 0)));
    }

    #[test]
    fn stepping_goes_around_through_all_files() {
        let mut problems = Problems::default();
        for (path, line) in [("/a", 3), ("/a", 7), ("/b", 1)] {
            let old: Vec<Diagnostic> = problems
                .files
                .get(Path::new(path))
                .map_or_else(Vec::new, |f| {
                    f.items.iter().map(|i| i.inner.clone()).collect()
                });
            let items = old
                .into_iter()
                .chain([problem(line, 0, 1, Severity::Error)])
                .collect();
            problems.set(1, Encoding::Utf16, path.into(), items, None);
        }
        let step = |path: &str, line, forward| {
            let (path, line, _) = problems
                .step(Some(Path::new(path)), (line, 0), forward)
                .unwrap();
            (path.display().to_string(), line)
        };
        assert_eq!(step("/a", 3, true), ("/a".into(), 7));
        assert_eq!(step("/a", 7, true), ("/b".into(), 1));
        assert_eq!(step("/b", 1, true), ("/a".into(), 3));
        assert_eq!(step("/a", 3, false), ("/b".into(), 1));
    }

    #[test]
    fn empty_ranges_still_show() {
        let buffer = Buffer::from_text("ab )\n\n");
        assert_eq!(visible(&buffer, 1..1), 0..2);
        assert_eq!(visible(&buffer, 3..3), 3..4);
        assert_eq!(visible(&buffer, 4..4), 3..4);
        assert_eq!(visible(&buffer, 5..5), 5..5);
    }
}
