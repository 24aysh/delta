//! Text storage with undo/redo, change tracking and disk encoding details.

use std::collections::VecDeque;
use std::ops::Range;

use ropey::Rope;

/// How many deltas are remembered so that other views can remap their cursors.
const MAX_DELTAS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Eol {
    Lf,
    Crlf,
}

impl Eol {
    pub fn label(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::Crlf => "CRLF",
        }
    }
}

/// A caret with an optional selected range, in char offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
    /// Visual column that vertical movement tries to keep.
    pub goal: Option<usize>,
    /// With word wrap, the end of a row and the start of the next one are the same position.
    /// This says that the head is shown at the end of the row.
    pub row_end: bool,
}

impl Selection {
    pub fn caret(at: usize) -> Self {
        Self::new(at, at)
    }

    pub fn new(anchor: usize, head: usize) -> Self {
        Self {
            anchor,
            head,
            goal: None,
            row_end: false,
        }
    }

    pub fn start(&self) -> usize {
        self.anchor.min(self.head)
    }

    pub fn end(&self) -> usize {
        self.anchor.max(self.head)
    }

    pub fn range(&self) -> Range<usize> {
        self.start()..self.end()
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

/// A single replacement, expressed against the text before the transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
}

impl Edit {
    pub fn new(range: Range<usize>, text: impl Into<String>) -> Self {
        Self {
            range,
            text: text.into(),
        }
    }
}

/// Describes how one applied edit moved text around.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delta {
    pub at: usize,
    pub removed: usize,
    pub inserted: usize,
    pub line: usize,
    pub lines_removed: usize,
    pub lines_inserted: usize,
}

impl Delta {
    /// Moves a position across this edit. Positions inside the removed text land after the insert.
    pub fn map(&self, pos: usize) -> usize {
        if pos < self.at || (pos == self.at && self.removed == 0 && self.inserted == 0) {
            pos
        } else if pos <= self.at + self.removed {
            if pos == self.at {
                pos
            } else {
                self.at + self.inserted
            }
        } else {
            pos - self.removed + self.inserted
        }
    }
}

/// Used to decide whether consecutive edits share one undo step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    Type,
    Whitespace,
    Delete,
    Other,
}

#[derive(Clone, Debug)]
struct Step {
    at: usize,
    removed: String,
    inserted: String,
}

#[derive(Clone, Debug)]
struct Transaction {
    id: u64,
    steps: Vec<Step>,
    before: Vec<Selection>,
    after: Vec<Selection>,
    kind: EditKind,
}

#[derive(Debug)]
pub struct Buffer {
    rope: Rope,
    pub eol: Eol,
    pub bom: bool,
    version: u64,
    deltas: VecDeque<Delta>,
    undo: Vec<Transaction>,
    redo: Vec<Transaction>,
    next_id: u64,
    saved_id: Option<u64>,
}

impl Default for Buffer {
    fn default() -> Self {
        Self::from_text("")
    }
}

impl Buffer {
    /// Builds a buffer from file contents, normalising line endings to `\n`.
    pub fn from_text(text: &str) -> Self {
        let bom = text.starts_with('\u{feff}');
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let crlf = text.matches("\r\n").count();
        let lf = text.matches('\n').count() - crlf;
        let eol = if crlf > lf { Eol::Crlf } else { Eol::Lf };
        let rope = if crlf > 0 {
            Rope::from_str(&text.replace("\r\n", "\n"))
        } else {
            Rope::from_str(text)
        };
        Self {
            rope,
            eol,
            bom,
            version: 0,
            deltas: VecDeque::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            next_id: 1,
            saved_id: Some(0),
        }
    }

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    /// Increases by one for every applied step, never decreases.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    /// Text exactly as it should be written to disk.
    pub fn to_disk_string(&self) -> String {
        self.snapshot().to_disk_string()
    }

    /// The text of now. Copying it costs nothing, so another thread can do the rest.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            rope: self.rope.clone(),
            eol: self.eol,
            bom: self.bom,
        }
    }

    pub fn line_of(&self, pos: usize) -> usize {
        self.rope.char_to_line(pos.min(self.len_chars()))
    }
}

/// A text with what belongs to it on disk.
#[derive(Clone, Debug)]
pub struct Snapshot {
    rope: Rope,
    eol: Eol,
    bom: bool,
}

impl Snapshot {
    /// Text exactly as it should be written to disk.
    pub fn to_disk_string(&self) -> String {
        let text = self.rope.to_string();
        let text = match self.eol {
            Eol::Lf => text,
            Eol::Crlf => text.replace('\n', "\r\n"),
        };
        if self.bom {
            format!("\u{feff}{text}")
        } else {
            text
        }
    }
}

impl Buffer {
    pub fn line_start(&self, line: usize) -> usize {
        self.rope
            .line_to_char(line.min(self.len_lines().saturating_sub(1)))
    }

    /// End of the line, before its newline.
    pub fn line_end(&self, line: usize) -> usize {
        let line = line.min(self.len_lines().saturating_sub(1));
        self.line_start(line) + self.line_len(line)
    }

    /// Length in chars without the newline.
    pub fn line_len(&self, line: usize) -> usize {
        if line >= self.len_lines() {
            return 0;
        }
        let slice = self.rope.line(line);
        let len = slice.len_chars();
        if len > 0 && slice.char(len - 1) == '\n' {
            len - 1
        } else {
            len
        }
    }

    /// Line contents without the newline.
    pub fn line_text(&self, line: usize) -> String {
        if line >= self.len_lines() {
            return String::new();
        }
        let mut text = self.rope.line(line).to_string();
        if text.ends_with('\n') {
            text.pop();
        }
        text
    }

    pub fn char_at(&self, pos: usize) -> Option<char> {
        self.rope.get_char(pos)
    }

    pub fn slice(&self, range: Range<usize>) -> String {
        let end = range.end.min(self.len_chars());
        let start = range.start.min(end);
        self.rope.slice(start..end).to_string()
    }

    pub fn is_dirty(&self) -> bool {
        self.saved_id != Some(self.current_id())
    }

    pub fn mark_saved(&mut self) {
        self.saved_id = Some(self.current_id());
    }

    /// Marks the contents as differing from disk whatever the undo history says.
    pub fn mark_unsaved(&mut self) {
        self.saved_id = None;
    }

    fn current_id(&self) -> u64 {
        self.undo.last().map_or(0, |t| t.id)
    }

    /// Deltas applied since `version`, or `None` if they are no longer remembered.
    pub fn deltas_since(&self, version: u64) -> Option<impl Iterator<Item = &Delta>> {
        let behind = usize::try_from(self.version.checked_sub(version)?).ok()?;
        let skip = self.deltas.len().checked_sub(behind)?;
        Some(self.deltas.iter().skip(skip))
    }

    /// Applies sorted, non-overlapping edits as one transaction.
    pub fn apply(
        &mut self,
        edits: &[Edit],
        before: &[Selection],
        after: &[Selection],
        kind: EditKind,
    ) {
        if edits.is_empty() {
            return;
        }
        let steps: Vec<Step> = edits
            .iter()
            .rev()
            .map(|edit| {
                let removed = self.slice(edit.range.clone());
                self.replace(edit.range.start, edit.range.len(), &edit.text);
                Step {
                    at: edit.range.start,
                    removed,
                    inserted: edit.text.clone(),
                }
            })
            .collect();

        self.redo.clear();
        let merge = kind != EditKind::Other
            && self.saved_id != Some(self.current_id())
            && self.undo.last().is_some_and(|last| {
                same_carets(&last.after, before)
                    && (last.kind == kind
                        || (last.kind == EditKind::Type && kind == EditKind::Whitespace))
            });
        if merge && let Some(last) = self.undo.last_mut() {
            last.steps.extend(steps);
            last.after = after.to_vec();
            last.kind = kind;
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.undo.push(Transaction {
            id,
            steps,
            before: before.to_vec(),
            after: after.to_vec(),
            kind,
        });
    }

    /// Replaces everything with `text`, touching only the lines that differ.
    pub fn set_text(&mut self, text: &str, selections: &[Selection]) {
        let new = text.replace("\r\n", "\n");
        let old = self.rope.to_string();
        if old == new {
            return;
        }
        let prefix = old
            .chars()
            .zip(new.chars())
            .take_while(|(a, b)| a == b)
            .count();
        let (old_len, new_len) = (old.chars().count(), new.chars().count());
        let room = old_len.min(new_len) - prefix;
        let suffix = old
            .chars()
            .rev()
            .zip(new.chars().rev())
            .take(room)
            .take_while(|(a, b)| a == b)
            .count();
        let inserted: String = new
            .chars()
            .skip(prefix)
            .take(new_len - prefix - suffix)
            .collect();
        let edit = Edit::new(prefix..old_len - suffix, inserted);
        self.apply(&[edit], selections, selections, EditKind::Other);
    }

    pub fn undo(&mut self) -> Option<Vec<Selection>> {
        let tx = self.undo.pop()?;
        for step in tx.steps.iter().rev() {
            self.replace(step.at, step.inserted.chars().count(), &step.removed);
        }
        let selections = tx.before.clone();
        self.redo.push(tx);
        Some(selections)
    }

    pub fn redo(&mut self) -> Option<Vec<Selection>> {
        let tx = self.redo.pop()?;
        for step in &tx.steps {
            self.replace(step.at, step.removed.chars().count(), &step.inserted);
        }
        let selections = tx.after.clone();
        self.undo.push(tx);
        Some(selections)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn replace(&mut self, at: usize, removed: usize, text: &str) {
        let line = self.rope.char_to_line(at);
        let lines_removed = self.rope.char_to_line(at + removed) - line;
        if removed > 0 {
            self.rope.remove(at..at + removed);
        }
        if !text.is_empty() {
            self.rope.insert(at, text);
        }
        self.version += 1;
        if self.deltas.len() == MAX_DELTAS {
            self.deltas.pop_front();
        }
        self.deltas.push_back(Delta {
            at,
            removed,
            inserted: text.chars().count(),
            line,
            lines_removed,
            lines_inserted: text.matches('\n').count(),
        });
    }
}

fn same_carets(a: &[Selection], b: &[Selection]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.anchor == y.anchor && x.head == y.head)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert(buffer: &mut Buffer, at: usize, text: &str, kind: EditKind) {
        let after = at + text.chars().count();
        buffer.apply(
            &[Edit::new(at..at, text)],
            &[Selection::caret(at)],
            &[Selection::caret(after)],
            kind,
        );
    }

    #[test]
    fn crlf_round_trips() {
        let buffer = Buffer::from_text("a\r\nb\r\n");
        assert_eq!(buffer.eol, Eol::Crlf);
        assert_eq!(buffer.line_text(0), "a");
        assert_eq!(buffer.to_disk_string(), "a\r\nb\r\n");
    }

    #[test]
    fn bom_round_trips() {
        let buffer = Buffer::from_text("\u{feff}hi");
        assert_eq!(buffer.line_text(0), "hi");
        assert_eq!(buffer.to_disk_string(), "\u{feff}hi");
    }

    #[test]
    fn typing_merges_into_one_undo_step() {
        let mut buffer = Buffer::from_text("");
        buffer.mark_unsaved();
        for (i, c) in "abc".chars().enumerate() {
            insert(&mut buffer, i, &c.to_string(), EditKind::Type);
        }
        assert_eq!(buffer.rope().to_string(), "abc");
        assert_eq!(buffer.undo(), Some(vec![Selection::caret(0)]));
        assert_eq!(buffer.rope().to_string(), "");
        assert_eq!(buffer.redo(), Some(vec![Selection::caret(3)]));
        assert_eq!(buffer.rope().to_string(), "abc");
    }

    #[test]
    fn dirty_tracks_the_saved_point_through_undo() {
        let mut buffer = Buffer::from_text("x");
        assert!(!buffer.is_dirty());
        insert(&mut buffer, 1, "y", EditKind::Type);
        assert!(buffer.is_dirty());
        buffer.mark_saved();
        assert!(!buffer.is_dirty());
        // Typing after a save must not merge into the saved step.
        insert(&mut buffer, 2, "z", EditKind::Type);
        assert!(buffer.is_dirty());
        buffer.undo();
        assert!(!buffer.is_dirty());
        buffer.undo();
        assert!(buffer.is_dirty());
    }

    #[test]
    fn multiple_edits_apply_against_original_offsets() {
        let mut buffer = Buffer::from_text("one two three");
        buffer.apply(
            &[
                Edit::new(0..3, "1"),
                Edit::new(4..7, "2222"),
                Edit::new(8..13, ""),
            ],
            &[],
            &[],
            EditKind::Other,
        );
        assert_eq!(buffer.rope().to_string(), "1 2222 ");
        buffer.undo();
        assert_eq!(buffer.rope().to_string(), "one two three");
    }

    #[test]
    fn set_text_only_touches_the_difference() {
        let mut buffer = Buffer::from_text("aaa\nbbb\nccc");
        buffer.set_text("aaa\nbXb\nccc", &[]);
        assert_eq!(buffer.rope().to_string(), "aaa\nbXb\nccc");
        let delta = buffer.deltas_since(0).unwrap().next().copied().unwrap();
        assert_eq!((delta.at, delta.removed, delta.inserted), (5, 1, 1));
    }

    #[test]
    fn delta_maps_positions() {
        let delta = Delta {
            at: 5,
            removed: 2,
            inserted: 4,
            line: 0,
            lines_removed: 0,
            lines_inserted: 0,
        };
        assert_eq!(delta.map(3), 3);
        assert_eq!(delta.map(5), 5);
        assert_eq!(delta.map(6), 9);
        assert_eq!(delta.map(10), 12);
    }
}
