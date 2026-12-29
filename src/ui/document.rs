//! Open documents, and the tabs and editor groups that show them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use egui::{Mesh, Pos2, Rect, Vec2, pos2, vec2};
use ropey::Rope;

use super::inertia::Stretch;
use super::preview::Preview;
use super::suggest::Suggest;
use super::theme::Theme;
use crate::core::backup::Backup;
use crate::core::buffer::Buffer;
use crate::core::diff::{self, Change};
use crate::core::editing::{Cursors, EditContext, Indent};
use crate::core::files::{self, Contents};
use crate::core::lang::{self, Language};
use crate::core::settings::Settings;
use crate::core::snippet::Session;
use crate::core::syntax::Highlighter;
use crate::core::wrap::Rows;

pub type DocId = u64;

/// Files with more lines do not get change bars while typing.
const MAX_DIFF_LINES: usize = 50_000;

pub struct Document {
    pub id: DocId,
    pub path: Option<PathBuf>,
    title: String,
    pub buffer: Buffer,
    pub lang: &'static Language,
    pub highlighter: Highlighter,
    pub indent: Indent,
    pub mtime: Option<SystemTime>,
    pub binary: bool,
    /// The file disappeared from disk while it was open.
    pub deleted: bool,
    /// Committed contents, when the file is tracked by git.
    head: Option<Arc<str>>,
    pub changes: Vec<Change>,
    changes_version: Option<u64>,
    /// A worker thread is looking for the changes.
    is_comparing: bool,
    seen_version: u64,
    pub edited_at: Option<Instant>,
    /// The version that was last tried to save automatically.
    pub auto_saved: Option<u64>,
}

impl Document {
    pub fn untitled(id: DocId, number: usize, settings: &Settings) -> Self {
        let buffer = Buffer::default();
        Self::new(id, None, format!("Untitled-{number}"), buffer, settings)
    }

    pub fn open(id: DocId, path: &Path, settings: &Settings) -> Result<Self> {
        let (contents, mtime) = files::read(path)?;
        let (text, binary) = match contents {
            Contents::Text(text) => (text, false),
            Contents::Binary => (String::new(), true),
        };
        let title = files::file_name(path);
        let buffer = Buffer::from_text(&text);
        let mut doc = Self::new(id, Some(path.to_path_buf()), title, buffer, settings);
        doc.mtime = mtime;
        doc.binary = binary;
        Ok(doc)
    }

    /// A document for a path that does not exist yet, as in `delta new-file.txt`.
    pub fn missing(id: DocId, path: &Path, settings: &Settings) -> Self {
        let title = files::file_name(path);
        let buffer = Buffer::default();
        Self::new(id, Some(path.to_path_buf()), title, buffer, settings)
    }

    fn new(
        id: DocId,
        path: Option<PathBuf>,
        title: String,
        buffer: Buffer,
        settings: &Settings,
    ) -> Self {
        let first_line: String = buffer.line_text(0).chars().take(200).collect();
        let lang = lang::detect(path.as_deref(), &first_line);
        let default = default_indent(lang, settings);
        let indent = if settings.detect_indentation {
            Indent::detect(&buffer, default)
        } else {
            default
        };
        Self {
            id,
            path,
            title,
            highlighter: Highlighter::new(lang, &buffer),
            seen_version: buffer.version(),
            buffer,
            lang,
            indent,
            mtime: None,
            binary: false,
            deleted: false,
            head: None,
            changes: Vec::new(),
            changes_version: None,
            is_comparing: false,
            edited_at: None,
            auto_saved: None,
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// Untitled documents only count as unsaved once they contain something.
    pub fn is_dirty(&self) -> bool {
        self.buffer.is_dirty() && (self.path.is_some() || self.buffer.len_chars() > 0)
    }

    pub fn set_path(&mut self, path: PathBuf) {
        self.title = files::file_name(&path);
        let lang = lang::detect(Some(&path), &self.buffer.line_text(0));
        self.path = Some(path);
        self.deleted = false;
        self.head = None;
        self.changes_version = None;
        if lang != self.lang {
            self.set_language(lang);
        }
    }

    pub fn set_language(&mut self, lang: &'static Language) {
        self.lang = lang;
        self.highlighter = Highlighter::new(lang, &self.buffer);
    }

    pub fn edit_context(&self, settings: &Settings) -> EditContext {
        EditContext {
            indent: self.indent,
            lang: self.lang,
            auto_close: settings.auto_close,
        }
    }

    pub fn save(&mut self, path: &Path) -> Result<()> {
        files::write(path, &self.buffer.to_disk_string())?;
        self.mtime = files::modified(path);
        self.buffer.mark_saved();
        self.deleted = false;
        self.edited_at = None;
        Ok(())
    }

    pub fn reload(&mut self) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let (contents, mtime) = files::read(path)?;
        if let Contents::Text(text) = contents {
            let fresh = Buffer::from_text(&text);
            self.buffer.eol = fresh.eol;
            self.buffer.bom = fresh.bom;
            self.buffer.set_text(&fresh.rope().to_string(), &[]);
            self.binary = false;
        } else {
            self.binary = true;
        }
        self.buffer.mark_saved();
        self.mtime = mtime;
        self.deleted = false;
        Ok(())
    }

    /// What has to be known to bring back the text later, without the text itself.
    pub fn backup(&self) -> Backup {
        Backup {
            path: self.path.clone(),
            title: self.title.clone(),
            lang: self.lang.id.to_owned(),
            mtime: self.mtime,
            text: String::new(),
        }
    }

    /// Brings back unsaved text. Saving asks if the file was changed since then.
    pub fn restore(&mut self, backup: &Backup) {
        let fresh = Buffer::from_text(&backup.text);
        self.buffer.eol = fresh.eol;
        self.buffer.bom = fresh.bom;
        self.buffer.set_text(&fresh.rope().to_string(), &[]);
        if self.path.is_none() {
            self.set_language(lang::by_id(&backup.lang));
        }
        if self.buffer.is_dirty() {
            self.mtime = backup.mtime;
        } else if self.path.is_some() && self.mtime.is_none() {
            // The file is gone, and an empty one is a change as well.
            self.buffer.mark_unsaved();
        }
    }

    pub fn set_head(&mut self, head: Option<String>) {
        if self.head.as_deref() != head.as_deref() {
            self.head = head.map(Into::into);
            self.changes_version = None;
        }
    }

    /// Takes over the change bars that were asked for by [`Tick::Compare`].
    pub fn compared(&mut self, changes: Vec<Change>) {
        self.is_comparing = false;
        if self.head.is_some() {
            self.changes = changes;
        }
    }

    /// Notes edits, and says what has to be done for the change bars, once typing pauses.
    pub fn tick(&mut self) -> Tick {
        const PAUSE: Duration = Duration::from_millis(200);
        let version = self.buffer.version();
        if version != self.seen_version {
            self.seen_version = version;
            self.edited_at = Some(Instant::now());
        }
        if self.changes_version == Some(version) || self.is_comparing {
            return Tick::Idle;
        }
        if self.changes_version.is_some()
            && let Some(wait) = self.edited_at.and_then(|t| PAUSE.checked_sub(t.elapsed()))
        {
            return Tick::Wait(wait);
        }
        self.changes_version = Some(version);
        match &self.head {
            Some(head) if self.buffer.len_lines() < MAX_DIFF_LINES => {
                self.is_comparing = true;
                Tick::Compare(Arc::clone(head), self.buffer.rope().clone())
            }
            _ => {
                self.changes.clear();
                Tick::Idle
            }
        }
    }
}

/// What a document needs for its change bars.
pub enum Tick {
    Idle,
    /// Another look after this time.
    Wait(Duration),
    /// The committed text and the one of now, to be compared on a worker thread.
    Compare(Arc<str>, Rope),
}

/// Makefiles and Go need tabs whatever the settings say.
fn default_indent(lang: &Language, settings: &Settings) -> Indent {
    Indent {
        size: settings.tab_size,
        spaces: settings.insert_spaces && !matches!(lang.id, "makefile" | "go"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reveal {
    /// Scroll only as far as needed.
    Minimal,
    /// Center the cursor if it is outside the viewport.
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragMode {
    Char,
    Word,
    Line,
}

#[derive(Clone, Debug)]
pub struct Drag {
    pub mode: DragMode,
    /// What the initial click selected; it always stays selected.
    pub origin: std::ops::Range<usize>,
}

/// What the cached minimap was built from.
#[derive(Clone, Debug, PartialEq)]
pub struct MinimapKey {
    pub doc: DocId,
    pub generation: u64,
    pub version: u64,
    /// The width of word wrap.
    pub columns: Option<usize>,
    pub first: usize,
    pub rect: egui::Rect,
    pub dark: bool,
}

/// Where the text of an editor was last painted.
#[derive(Clone, Copy, Debug)]
pub struct Grid {
    pub text: Rect,
    pub scroll: Vec2,
    pub cell: Vec2,
    pub tab: usize,
}

impl Grid {
    /// The place between two chars that is nearest to a point, and whether that is the end of a
    /// row whose line goes on below.
    pub fn nearest(&self, buffer: &Buffer, rows: &Rows, p: Pos2) -> (usize, bool) {
        let cell = self.cell_at(p);
        if cell.y < 0.0 {
            return (0, false);
        }
        rows.pos_at(buffer, cell.y as usize, cell.x.round() as usize, self.tab)
    }

    /// The char below a point.
    pub fn at(&self, buffer: &Buffer, rows: &Rows, p: Pos2) -> Option<usize> {
        let cell = self.cell_at(p);
        let (row, column) = (cell.y as usize, cell.x as usize);
        if !self.text.contains(p)
            || row >= rows.len(buffer)
            || column < rows.get(buffer, row).indent
        {
            return None;
        }
        let (at, row_end) = rows.pos_at(buffer, row, column, self.tab);
        let real = !row_end && buffer.char_at(at).is_some_and(|c| c != '\n');
        real.then_some(at)
    }

    /// The column and the row at a point, which can lie above the text.
    fn cell_at(&self, p: Pos2) -> Vec2 {
        let from = p - self.text.left_top() + self.scroll;
        vec2((from.x / self.cell.x).max(0.0), from.y / self.cell.y)
    }

    /// The cell of a char, which may be scrolled out of view.
    pub fn rect_of(&self, buffer: &Buffer, rows: &Rows, at: usize) -> Rect {
        let (row, column) = rows.place(buffer, at, false, self.tab);
        let corner = vec2(column as f32 * self.cell.x, row as f32 * self.cell.y) - self.scroll;
        Rect::from_min_size(pos2(self.text.left(), self.text.top()) + corner, self.cell)
    }
}

/// How one tab looks at a document.
#[derive(Default)]
pub struct View {
    pub cursors: Cursors,
    /// The rows that the lines take, which are more than the lines with word wrap.
    pub rows: Rows,
    pub scroll: Vec2,
    pub stretch: Stretch,
    pub reveal: Option<Reveal>,
    pub drag: Option<Drag>,
    pub suggest: Option<Suggest>,
    /// The snippet whose tab stops are being filled in.
    pub snippet: Option<Session>,
    pub preedit: String,
    /// Cursors before the last moves, as long as the text does not change.
    past: Vec<Cursors>,
    noted: Option<(u64, Cursors)>,
    /// Cursors after and before each "Expand Selection", for shrinking again.
    pub expanded: Vec<(Cursors, Cursors)>,
    /// Time of the last cursor activity; the blink restarts there.
    pub active_at: f64,
    /// Widest line seen so far, in cells.
    pub widest: usize,
    pub minimap: Option<(MinimapKey, Arc<Mesh>)>,
    pub grid: Option<Grid>,
}

impl View {
    pub fn reveal(&mut self, how: Reveal) {
        self.reveal = Some(how);
    }

    /// Where the text really is, which can be a little beyond its side.
    pub fn shift(&self) -> Vec2 {
        self.scroll + vec2(self.stretch.get(), 0.0)
    }

    /// Remembers where the cursors were, for Ctrl+U.
    pub fn note_cursors(&mut self, version: u64) {
        if self.drag.is_some() {
            return;
        }
        match &self.noted {
            Some((v, last)) if *v == version && last.all() == self.cursors.all() => return,
            Some((v, _)) if *v != version => self.past.clear(),
            _ => {}
        }
        if let Some((v, last)) = self.noted.replace((version, self.cursors.clone()))
            && v == version
        {
            self.past.push(last);
            if self.past.len() > 50 {
                self.past.remove(0);
            }
        }
    }

    /// Goes back to where the cursors were before.
    pub fn undo_cursors(&mut self) {
        if let Some(cursors) = self.past.pop() {
            self.noted = self
                .noted
                .take()
                .map(|(version, _)| (version, cursors.clone()));
            self.cursors = cursors;
        }
    }
}

/// A read-only comparison of two texts.
pub struct DiffView {
    pub title: String,
    pub path: PathBuf,
    pub staged: bool,
    pub old: Side,
    pub new: Side,
    pub rows: Vec<diff::Row>,
    pub changes: Vec<RowChange>,
}

/// Rows of a comparison that belong together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowChange {
    pub rows: std::ops::Range<usize>,
    pub removes: bool,
    pub adds: bool,
}

pub struct Side {
    pub buffer: Buffer,
    pub highlighter: Highlighter,
}

impl Side {
    fn new(text: &str, lang: &Language) -> Self {
        let buffer = Buffer::from_text(text);
        Self {
            highlighter: Highlighter::new(lang, &buffer),
            buffer,
        }
    }

    /// Colors the lines before `until`. Returns whether some are left for the next frame.
    pub fn advance(&mut self, until: usize, theme: &Theme) -> bool {
        const SLICE: Duration = Duration::from_millis(6);
        self.highlighter
            .advance(&self.buffer, &theme.tokens, until, SLICE)
    }
}

impl DiffView {
    /// `rows` is what [`diff::side_by_side`] finds for the two texts.
    pub fn new(path: PathBuf, staged: bool, old: &str, new: &str, rows: Vec<diff::Row>) -> Self {
        let mut changes: Vec<RowChange> = Vec::new();
        for (i, row) in rows.iter().enumerate().filter(|(_, row)| row.changed) {
            let (removes, adds) = (row.old.is_some(), row.new.is_some());
            match changes.last_mut() {
                Some(last)
                    if last.rows.end == i && (last.removes, last.adds) == (removes, adds) =>
                {
                    last.rows.end = i + 1;
                }
                _ => changes.push(RowChange {
                    rows: i..i + 1,
                    removes,
                    adds,
                }),
            }
        }
        let lang = lang::detect(Some(&path), "");
        let kind = if staged { "Index" } else { "Working Tree" };
        let (old, new) = (Side::new(old, lang), Side::new(new, lang));
        Self {
            title: format!("{} ({kind})", files::file_name(&path)),
            rows,
            changes,
            path,
            staged,
            old,
            new,
        }
    }
}

pub enum Content {
    Text(DocId),
    Diff(Box<DiffView>),
    Welcome,
    /// The preview of a Markdown file.
    Preview(Box<Preview>),
    /// The page of an extension, by its id.
    Extension(String),
}

pub struct Tab {
    /// Unique among all tabs of the window.
    pub id: u64,
    pub content: Content,
    pub view: View,
    /// Shown in italics and replaced by the next file that is opened.
    pub preview: bool,
}

impl Tab {
    pub fn doc(&self) -> Option<DocId> {
        match self.content {
            Content::Text(id) => Some(id),
            Content::Diff(_) | Content::Welcome | Content::Preview(_) | Content::Extension(_) => {
                None
            }
        }
    }
}

/// One of the side-by-side editor areas.
#[derive(Default)]
pub struct Group {
    pub tabs: Vec<Tab>,
    pub active: usize,
    /// Ids of the tabs in the order they were last used.
    pub recent: Vec<u64>,
    pub tab_scroll: f32,
    /// The active tab changed, so its header must be scrolled into view.
    pub reveal_tab: bool,
}

impl Group {
    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    pub fn activate(&mut self, index: usize) {
        self.active = index.min(self.tabs.len().saturating_sub(1));
        self.reveal_tab = true;
    }

    pub fn position_of(&self, doc: DocId) -> Option<usize> {
        self.tabs.iter().position(|t| t.doc() == Some(doc))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::buffer::Selection;

    #[test]
    fn cursor_moves_can_be_undone() {
        let mut view = View::default();
        for at in [0, 4, 4, 9] {
            view.cursors.set(Selection::caret(at));
            view.note_cursors(1);
        }
        for expected in [4, 0, 0] {
            view.undo_cursors();
            assert_eq!(view.cursors.primary().head, expected);
            view.note_cursors(1);
        }
        view.cursors.set(Selection::caret(3));
        // Positions from before an edit mean nothing afterwards.
        view.note_cursors(2);
        view.undo_cursors();
        assert_eq!(view.cursors.primary().head, 3);
    }
}
