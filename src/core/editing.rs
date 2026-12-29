//! Cursor movement and editing commands, all multi-cursor aware.

use unicode_width::UnicodeWidthChar;

use super::buffer::{Buffer, Edit, EditKind, Selection};
use super::lang::Language;
use super::wrap::Rows;

/// Per-document formatting options.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Indent {
    pub size: usize,
    pub spaces: bool,
}

impl Default for Indent {
    fn default() -> Self {
        Self {
            size: 4,
            spaces: true,
        }
    }
}

impl Indent {
    pub fn unit(self) -> String {
        if self.spaces {
            " ".repeat(self.size)
        } else {
            "\t".to_owned()
        }
    }

    /// Guesses the indentation from the text, like VS Code's `editor.detectIndentation`.
    pub fn detect(buffer: &Buffer, fallback: Self) -> Self {
        let (mut tabs, mut spaces) = (0, 0);
        let mut steps = [0usize; 9];
        let mut previous = 0;
        for line in buffer.rope().lines().take(5000) {
            let mut width = 0;
            let mut tabbed = false;
            let mut blank = true;
            for c in line.chars() {
                match c {
                    ' ' => width += 1,
                    '\t' => {
                        tabbed = true;
                    }
                    '\n' => break,
                    _ => {
                        blank = false;
                        break;
                    }
                }
            }
            if blank {
                continue;
            }
            if tabbed {
                tabs += 1;
                continue;
            }
            if width > 0 {
                spaces += 1;
            }
            let step = usize::abs_diff(width, previous);
            if (2..=8).contains(&step) {
                steps[step] += 1;
            }
            previous = width;
        }
        if tabs > spaces {
            return Self {
                size: fallback.size,
                spaces: false,
            };
        }
        if spaces == 0 {
            return fallback;
        }
        let best = [4, 2, 8, 3, 6]
            .into_iter()
            .max_by_key(|&s| (steps[s], usize::from(s == 4)))
            .filter(|&s| steps[s] > 0);
        Self {
            size: best.unwrap_or(fallback.size),
            spaces: true,
        }
    }
}

/// Everything an editing command needs besides the buffer and the cursors.
#[derive(Clone, Copy, Debug)]
pub struct EditContext {
    pub indent: Indent,
    pub lang: &'static Language,
    pub auto_close: bool,
}

/// The set of cursors of one view, sorted and never overlapping.
#[derive(Clone, Debug)]
pub struct Cursors {
    all: Vec<Selection>,
    primary: usize,
    seen: u64,
}

impl Default for Cursors {
    fn default() -> Self {
        Self {
            all: vec![Selection::caret(0)],
            primary: 0,
            seen: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up(usize),
    Down(usize),
    WordLeft,
    WordRight,
    Home,
    End,
    DocStart,
    DocEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineDir {
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comment {
    Toggle,
    Add,
    Remove,
}

impl Cursors {
    pub fn all(&self) -> &[Selection] {
        &self.all
    }

    pub fn primary(&self) -> Selection {
        self.all
            .get(self.primary)
            .or(self.all.last())
            .copied()
            .unwrap_or(Selection::caret(0))
    }

    /// Replaces every cursor with one selection.
    pub fn set(&mut self, selection: Selection) {
        self.all = vec![selection];
        self.primary = 0;
    }

    /// Replaces all cursors; the last one given becomes primary.
    pub fn set_all(&mut self, selections: Vec<Selection>) {
        if selections.is_empty() {
            return;
        }
        self.primary = selections.len() - 1;
        self.all = selections;
        self.normalize();
    }

    pub fn add(&mut self, selection: Selection) {
        self.all.push(selection);
        self.primary = self.all.len() - 1;
        self.normalize();
    }

    /// Replaces the primary selection (used while dragging).
    pub fn set_primary(&mut self, selection: Selection) {
        if let Some(slot) = self.all.get_mut(self.primary) {
            *slot = selection;
        }
    }

    /// Escape: first drops extra cursors, then the selection. Returns whether anything changed.
    pub fn collapse(&mut self) -> bool {
        let primary = self.primary();
        if self.all.len() > 1 {
            self.set(primary);
            true
        } else if !primary.is_empty() {
            self.set(Selection::caret(primary.head));
            true
        } else {
            false
        }
    }

    /// Sorts and merges cursors that touch.
    pub fn normalize(&mut self) {
        let primary = self.primary();
        self.all.sort_by_key(|s| (s.start(), s.end()));
        let mut merged: Vec<Selection> = Vec::with_capacity(self.all.len());
        for &sel in &self.all {
            if let Some(last) = merged.last_mut() {
                let overlap = sel.start() < last.end()
                    || (sel.start() == last.end() && (sel.is_empty() || last.is_empty()));
                if overlap {
                    let (start, end) = (last.start(), last.end().max(sel.end()));
                    let backwards = if last.is_empty() {
                        sel.head < sel.anchor
                    } else {
                        last.head < last.anchor
                    };
                    let goal = last.goal;
                    *last = if backwards {
                        Selection::new(end, start)
                    } else {
                        Selection::new(start, end)
                    };
                    last.goal = goal;
                    continue;
                }
            }
            merged.push(sel);
        }
        self.primary = merged
            .iter()
            .position(|s| s.start() <= primary.head && primary.head <= s.end())
            .unwrap_or(0);
        self.all = merged;
    }

    /// Carries the cursors over edits that were made through another view.
    pub fn sync(&mut self, buffer: &Buffer) {
        if self.seen == buffer.version() {
            return;
        }
        if let Some(deltas) = buffer.deltas_since(self.seen) {
            for delta in deltas {
                for sel in &mut self.all {
                    sel.anchor = delta.map(sel.anchor);
                    sel.head = delta.map(sel.head);
                    sel.row_end = false;
                }
            }
        }
        self.settle(buffer);
    }

    /// Clamps to the buffer and records that its latest version has been seen.
    fn settle(&mut self, buffer: &Buffer) {
        let len = buffer.len_chars();
        for sel in &mut self.all {
            sel.anchor = sel.anchor.min(len);
            sel.head = sel.head.min(len);
        }
        self.normalize();
        self.seen = buffer.version();
    }

    pub fn has_selection(&self) -> bool {
        self.all.iter().any(|s| !s.is_empty())
    }

    pub fn select_all(&mut self, buffer: &Buffer) {
        self.set(Selection::new(0, buffer.len_chars()));
    }

    // ----- movement ---------------------------------------------------------------------------

    /// Moves the cursors. Up, down, home and end go by the rows of the view.
    pub fn move_by(
        &mut self,
        buffer: &Buffer,
        rows: &Rows,
        motion: Motion,
        extend: bool,
        tab: usize,
    ) {
        self.sync(buffer);
        for sel in &mut self.all {
            let mut goal = None;
            let mut row_end = false;
            let head = match motion {
                Motion::Left if !extend && !sel.is_empty() => sel.start(),
                Motion::Right if !extend && !sel.is_empty() => sel.end(),
                Motion::Left => sel.head.saturating_sub(1),
                Motion::Right => (sel.head + 1).min(buffer.len_chars()),
                Motion::Up(n) | Motion::Down(n) => {
                    let (row, column) = rows.place(buffer, sel.head, sel.row_end, tab);
                    let column = sel.goal.unwrap_or(column);
                    goal = Some(column);
                    let up = matches!(motion, Motion::Up(_));
                    if up && row == 0 {
                        0
                    } else if !up && row + 1 >= rows.len(buffer) {
                        buffer.len_chars()
                    } else {
                        let row = if up { row.saturating_sub(n) } else { row + n };
                        let (head, end) = rows.pos_at(buffer, row, column, tab);
                        row_end = end;
                        head
                    }
                }
                Motion::WordLeft => word_left(buffer, sel.head),
                Motion::WordRight => word_right(buffer, sel.head),
                // The first press stays on the row, the second one is about the whole line.
                Motion::Home | Motion::End => {
                    let index = rows.row_of(buffer, sel.head, sel.row_end);
                    let row = rows.get(buffer, index);
                    let line = buffer.line_start(row.line);
                    let (start, end) = (line + row.start, line + row.end);
                    if motion == Motion::Home {
                        if row.continues() && sel.head != start {
                            start
                        } else {
                            smart_home(buffer, sel.head)
                        }
                    } else if row.last || sel.head == end {
                        buffer.line_end(row.line)
                    } else {
                        row_end = true;
                        end
                    }
                }
                Motion::DocStart => 0,
                Motion::DocEnd => buffer.len_chars(),
            };
            sel.head = head;
            if !extend {
                sel.anchor = head;
            }
            sel.goal = goal;
            sel.row_end = row_end;
        }
        self.normalize();
    }

    pub fn add_vertical(&mut self, buffer: &Buffer, dir: LineDir, tab: usize) {
        self.sync(buffer);
        let edge = match dir {
            LineDir::Up => self.all.first(),
            LineDir::Down => self.all.last(),
        };
        let Some(edge) = edge.copied() else { return };
        let line = buffer.line_of(edge.head);
        let target = match dir {
            LineDir::Up if line > 0 => line - 1,
            LineDir::Down if line + 1 < buffer.len_lines() => line + 1,
            _ => return,
        };
        let goal = edge
            .goal
            .unwrap_or_else(|| visual_column(buffer, edge.head, tab));
        let mut sel = Selection::caret(pos_at(buffer, target, goal, tab));
        sel.goal = Some(goal);
        self.add(sel);
    }

    pub fn select_line(&mut self, buffer: &Buffer) {
        self.sync(buffer);
        for sel in &mut self.all {
            let first = buffer.line_start(buffer.line_of(sel.start()));
            let last = buffer.line_of(sel.end());
            let end = if last + 1 < buffer.len_lines() {
                buffer.line_start(last + 1)
            } else {
                buffer.len_chars()
            };
            *sel = Selection::new(first, end);
        }
        self.normalize();
    }

    /// Ctrl+D: selects the word first, then adds the next occurrence of the selection.
    pub fn add_next_occurrence(&mut self, buffer: &Buffer) {
        self.sync(buffer);
        if self.all.iter().any(Selection::is_empty) {
            for sel in &mut self.all {
                if sel.is_empty() {
                    let word = word_at(buffer, sel.head);
                    *sel = Selection::new(word.start, word.end);
                }
            }
            self.normalize();
            return;
        }
        let needle = buffer.slice(self.primary().range());
        if needle.is_empty() {
            return;
        }
        let from = self.primary().end();
        let len = needle.chars().count();
        let taken = |at: usize| self.all.iter().any(|s| s.start() == at);
        let hits = occurrences(buffer, &needle);
        let next = hits
            .iter()
            .filter(|&&at| at >= from)
            .chain(hits.iter().filter(|&&at| at < from))
            .find(|&&at| !taken(at));
        if let Some(&at) = next {
            self.add(Selection::new(at, at + len));
        }
    }

    /// Lets go of the last selection and selects the occurrence after it instead.
    pub fn skip_occurrence(&mut self, buffer: &Buffer) {
        self.sync(buffer);
        let (skipped, count) = (self.primary(), self.all.len());
        self.add_next_occurrence(buffer);
        if self.all.len() > count {
            let primary = self.primary();
            self.all.retain(|s| *s != skipped);
            self.primary = self.all.iter().position(|s| *s == primary).unwrap_or(0);
        }
    }

    pub fn select_all_occurrences(&mut self, buffer: &Buffer) {
        self.sync(buffer);
        let primary = self.primary();
        let range = if primary.is_empty() {
            word_at(buffer, primary.head)
        } else {
            primary.range()
        };
        let needle = buffer.slice(range.clone());
        if needle.is_empty() {
            return;
        }
        let len = range.len();
        let all = occurrences(buffer, &needle)
            .into_iter()
            .map(|at| Selection::new(at, at + len))
            .collect();
        self.set_all(all);
    }

    // ----- edits ------------------------------------------------------------------------------

    /// Runs `f` for each cursor; it returns the range to replace, the replacement, and where the
    /// caret goes (anchor and head, relative to the start of the replacement).
    fn edit_each(
        &mut self,
        buffer: &mut Buffer,
        kind: EditKind,
        f: impl Fn(&Buffer, Selection, usize) -> (Edit, usize, usize),
    ) {
        self.sync(buffer);
        let mut edits: Vec<Edit> = Vec::with_capacity(self.all.len());
        let mut after = Vec::with_capacity(self.all.len());
        let mut floor = 0;
        let mut shift = 0isize;
        for (i, &sel) in self.all.iter().enumerate() {
            let (mut edit, anchor, head) = f(buffer, sel, i);
            // Neighbouring cursors may want the same characters; the first one wins.
            edit.range.start = edit.range.start.max(floor);
            edit.range.end = edit.range.end.max(edit.range.start);
            floor = edit.range.end;
            let base = edit.range.start.saturating_add_signed(shift);
            after.push(Selection::new(base + anchor, base + head));
            shift += edit.text.chars().count() as isize - edit.range.len() as isize;
            edits.push(edit);
        }
        edits.retain(|e| !e.range.is_empty() || !e.text.is_empty());
        buffer.apply(&edits, &self.all, &after, kind);
        self.all = after;
        self.settle(buffer);
    }

    /// Applies edits that are unrelated to the cursors and moves the cursors along.
    pub fn apply_edits(&mut self, buffer: &mut Buffer, edits: &[Edit]) {
        self.sync(buffer);
        let mut after = self.all.clone();
        // How far the text behind each edit moves, for all edits up to it. Going through them once
        // for every cursor would take seconds with thousands of both.
        let mut moved = 0isize;
        let shifts: Vec<(isize, usize)> = edits
            .iter()
            .map(|edit| {
                let (inserted, before) = (edit.text.chars().count(), moved);
                moved += inserted as isize - edit.range.len() as isize;
                (before, inserted)
            })
            .collect();
        for sel in &mut after {
            for pos in [&mut sel.anchor, &mut sel.head] {
                let passed = edits.partition_point(|edit| edit.range.end <= *pos);
                let shift = match (edits.get(passed), shifts.get(passed)) {
                    (Some(edit), Some((shift, inserted))) => {
                        if *pos > edit.range.start {
                            *pos = (*pos).min(edit.range.start + inserted);
                        }
                        *shift
                    }
                    _ => moved,
                };
                *pos = pos.saturating_add_signed(shift);
            }
        }
        buffer.apply(edits, &self.all, &after, EditKind::Other);
        self.all = after;
        self.settle(buffer);
    }

    /// Inserts text verbatim (paste, IME). With as many lines as cursors, each gets one line.
    pub fn insert(&mut self, buffer: &mut Buffer, text: &str) {
        let lines: Vec<&str> = text.trim_end_matches('\n').split('\n').collect();
        let spread = self.all.len() > 1 && lines.len() == self.all.len();
        self.edit_each(buffer, EditKind::Other, |_, sel, i| {
            let text = if spread { lines[i] } else { text };
            let len = text.chars().count();
            (Edit::new(sel.range(), text), len, len)
        });
    }

    /// Pastes whole lines above the cursor line, for text that was copied without a selection.
    pub fn insert_lines(&mut self, buffer: &mut Buffer, text: &str) {
        self.sync(buffer);
        let mut starts: Vec<usize> = self
            .all
            .iter()
            .map(|s| buffer.line_start(buffer.line_of(s.head)))
            .collect();
        starts.dedup();
        let edits: Vec<Edit> = starts
            .into_iter()
            .map(|at| Edit::new(at..at, text))
            .collect();
        self.apply_edits(buffer, &edits);
    }

    /// Replaces a range before each cursor (accepting a suggestion).
    pub fn replace_before(&mut self, buffer: &mut Buffer, prefix_len: usize, text: &str) {
        let len = text.chars().count();
        self.edit_each(buffer, EditKind::Other, |_, sel, _| {
            let start = sel.start().saturating_sub(prefix_len);
            (Edit::new(start..sel.end(), text), len, len)
        });
    }

    /// Types one character with auto-closing, surrounding and type-over behaviour.
    pub fn type_char(&mut self, buffer: &mut Buffer, c: char, cx: &EditContext) {
        let kind = if c.is_whitespace() {
            EditKind::Whitespace
        } else {
            EditKind::Type
        };
        let closer = cx.auto_close.then(|| closing_pair(c, cx.lang)).flatten();
        let is_closer = cx.auto_close && (matches!(c, ')' | ']' | '}') || closer == Some(c));
        self.edit_each(buffer, kind, |buffer, sel, _| {
            if let Some(close) = closer
                && !sel.is_empty()
            {
                let inner = buffer.slice(sel.range());
                let len = inner.chars().count();
                let (anchor, head) = if sel.head < sel.anchor {
                    (1 + len, 1)
                } else {
                    (1, 1 + len)
                };
                return (
                    Edit::new(sel.range(), format!("{c}{inner}{close}")),
                    anchor,
                    head,
                );
            }
            let next = buffer.char_at(sel.end());
            let previous = sel.start().checked_sub(1).and_then(|p| buffer.char_at(p));
            if sel.is_empty() && is_closer && next == Some(c) {
                // Type over the closing character that is already there.
                return (Edit::new(sel.head..sel.head + 1, c.to_string()), 1, 1);
            }
            if let Some(close) = closer
                && sel.is_empty()
            {
                let room = next.is_none_or(|n| {
                    n.is_whitespace() || matches!(n, ')' | ']' | '}' | ',' | ';' | ':' | '>')
                });
                let quote = c == close;
                let glued = quote && previous.is_some_and(|p| is_word(p) || p == c || p == '\\');
                if room && !glued {
                    return (Edit::new(sel.range(), format!("{c}{close}")), 1, 1);
                }
            }
            if c == '}' && sel.is_empty() {
                // A lone closing brace moves back to the indentation of its opening line.
                let line = buffer.line_of(sel.head);
                let start = buffer.line_start(line);
                let lead = buffer.slice(start..sel.head);
                if !lead.is_empty()
                    && lead.chars().all(char::is_whitespace)
                    && let Some(open) = enclosing_open(buffer, sel.head, '{', '}')
                {
                    let text = format!("{}}}", leading_whitespace(buffer, buffer.line_of(open)));
                    let len = text.chars().count();
                    return (Edit::new(start..sel.head, text), len, len);
                }
            }
            (Edit::new(sel.range(), c.to_string()), 1, 1)
        });
    }

    pub fn newline(&mut self, buffer: &mut Buffer, cx: &EditContext) {
        self.edit_each(buffer, EditKind::Other, |buffer, sel, _| {
            let line = buffer.line_of(sel.start());
            let column = sel.start() - buffer.line_start(line);
            let base: String = leading_whitespace(buffer, line)
                .chars()
                .take(column)
                .collect();
            let before: String = buffer.slice(buffer.line_start(line)..sel.start());
            let last = before.trim_end().chars().last();
            let next = buffer.char_at(sel.end());
            let opens = matches!(last, Some('(' | '[' | '{'))
                || (last == Some(':') && cx.lang.indent_after_colon);
            if !opens {
                let text = format!("\n{base}");
                let len = text.chars().count();
                return (Edit::new(sel.range(), text), len, len);
            }
            let first = format!("\n{base}{}", cx.indent.unit());
            let caret = first.chars().count();
            let closes = matches!(
                (last, next),
                (Some('('), Some(')')) | (Some('['), Some(']')) | (Some('{'), Some('}'))
            );
            let text = if closes {
                format!("{first}\n{base}")
            } else {
                first
            };
            (Edit::new(sel.range(), text), caret, caret)
        });
    }

    /// Ctrl+Enter / Ctrl+Shift+Enter.
    pub fn insert_line(&mut self, buffer: &mut Buffer, dir: LineDir) {
        self.edit_each(buffer, EditKind::Other, |buffer, sel, _| {
            let line = buffer.line_of(sel.head);
            let lead = leading_whitespace(buffer, line);
            let len = lead.chars().count();
            match dir {
                LineDir::Down => {
                    let at = buffer.line_end(line);
                    (Edit::new(at..at, format!("\n{lead}")), len + 1, len + 1)
                }
                LineDir::Up => {
                    let at = buffer.line_start(line);
                    (Edit::new(at..at, format!("{lead}\n")), len, len)
                }
            }
        });
    }

    pub fn backspace(&mut self, buffer: &mut Buffer, word: bool, cx: &EditContext) {
        self.edit_each(buffer, EditKind::Delete, |buffer, sel, _| {
            if !sel.is_empty() {
                return (Edit::new(sel.range(), ""), 0, 0);
            }
            let head = sel.head;
            if word {
                return (Edit::new(word_left(buffer, head)..head, ""), 0, 0);
            }
            let line_start = buffer.line_start(buffer.line_of(head));
            let lead = buffer.slice(line_start..head);
            if cx.indent.spaces && !lead.is_empty() && lead.chars().all(|c| c == ' ') {
                let size = cx.indent.size.max(1);
                let back = match lead.len() % size {
                    0 => size,
                    rest => rest,
                };
                return (Edit::new(head - back..head, ""), 0, 0);
            }
            let previous = head.checked_sub(1).and_then(|p| buffer.char_at(p));
            if let (Some(open), Some(close)) = (previous, buffer.char_at(head))
                && cx.auto_close
                && closing_pair(open, cx.lang) == Some(close)
            {
                return (Edit::new(head - 1..head + 1, ""), 0, 0);
            }
            (Edit::new(head.saturating_sub(1)..head, ""), 0, 0)
        });
    }

    pub fn delete(&mut self, buffer: &mut Buffer, word: bool) {
        self.edit_each(buffer, EditKind::Delete, |buffer, sel, _| {
            let range = if !sel.is_empty() {
                sel.range()
            } else if word {
                sel.head..word_right(buffer, sel.head)
            } else {
                sel.head..(sel.head + 1).min(buffer.len_chars())
            };
            (Edit::new(range, ""), 0, 0)
        });
    }

    /// Text for the clipboard, and whether it stands for whole lines.
    pub fn copy(&self, buffer: &Buffer) -> (String, bool) {
        if self.has_selection() {
            let parts: Vec<String> = self
                .all
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| buffer.slice(s.range()))
                .collect();
            (parts.join("\n"), false)
        } else {
            let text = self
                .touched_lines(buffer)
                .into_iter()
                .map(|line| buffer.line_text(line) + "\n")
                .collect();
            (text, true)
        }
    }

    pub fn cut(&mut self, buffer: &mut Buffer) -> (String, bool) {
        let out = self.copy(buffer);
        if out.1 {
            self.delete_lines(buffer);
        } else {
            self.edit_each(buffer, EditKind::Other, |_, sel, _| {
                (Edit::new(sel.range(), ""), 0, 0)
            });
        }
        out
    }

    /// Lines covered by any cursor, sorted and unique. A selection that ends at column 0 does not
    /// count its last line.
    pub fn touched_lines(&self, buffer: &Buffer) -> Vec<usize> {
        let mut lines: Vec<usize> = self
            .all
            .iter()
            .flat_map(|s| {
                let (first, last) = line_span(buffer, *s);
                first..=last
            })
            .collect();
        lines.sort_unstable();
        lines.dedup();
        lines
    }

    pub fn delete_lines(&mut self, buffer: &mut Buffer) {
        self.sync(buffer);
        let edits: Vec<Edit> = blocks(&self.touched_lines(buffer))
            .into_iter()
            .map(|(first, last)| {
                let start = buffer.line_start(first);
                if last + 1 < buffer.len_lines() {
                    Edit::new(start..buffer.line_start(last + 1), "")
                } else {
                    Edit::new(start.saturating_sub(1)..buffer.len_chars(), "")
                }
            })
            .collect();
        self.apply_edits(buffer, &edits);
        for sel in &mut self.all {
            sel.anchor = sel.head;
        }
        self.normalize();
    }

    /// Alt+Up / Alt+Down.
    pub fn move_lines(&mut self, buffer: &mut Buffer, dir: LineDir) {
        self.sync(buffer);
        let blocks = blocks(&self.touched_lines(buffer));
        let at_edge = match dir {
            LineDir::Up => blocks.first().is_none_or(|b| b.0 == 0),
            LineDir::Down => blocks.last().is_none_or(|b| b.1 + 1 >= buffer.len_lines()),
        };
        if at_edge {
            return;
        }
        let mut edits = Vec::with_capacity(blocks.len());
        let mut after = self.all.clone();
        for &(first, last) in &blocks {
            let start = buffer.line_start(first);
            let end = buffer.line_end(last);
            let block = buffer.slice(start..end);
            let (range, text, offset) = match dir {
                LineDir::Up => {
                    let above = buffer.line_start(first - 1);
                    let other = buffer.line_text(first - 1);
                    (
                        above..end,
                        format!("{block}\n{other}"),
                        -((start - above) as isize),
                    )
                }
                LineDir::Down => {
                    let other = buffer.line_text(last + 1);
                    let below = buffer.line_end(last + 1);
                    let by = other.chars().count() as isize + 1;
                    (start..below, format!("{other}\n{block}"), by)
                }
            };
            edits.push(Edit::new(range, text));
            for (new, old) in after.iter_mut().zip(&self.all) {
                let (sel_first, _) = line_span(buffer, *old);
                if (first..=last).contains(&sel_first) {
                    new.anchor = old.anchor.saturating_add_signed(offset);
                    new.head = old.head.saturating_add_signed(offset);
                }
            }
        }
        // Two blocks separated by a single line would both claim it; handle that as one block.
        if edits.windows(2).any(|w| w[0].range.end > w[1].range.start) {
            return;
        }
        buffer.apply(&edits, &self.all, &after, EditKind::Other);
        self.all = after;
        self.settle(buffer);
    }

    /// Shift+Alt+Up / Shift+Alt+Down.
    pub fn copy_lines(&mut self, buffer: &mut Buffer, dir: LineDir) {
        self.sync(buffer);
        let mut edits = Vec::new();
        for (first, last) in blocks(&self.touched_lines(buffer)) {
            let end = buffer.line_end(last);
            let block = buffer.slice(buffer.line_start(first)..end);
            edits.push(Edit::new(end..end, format!("\n{block}")));
        }
        let before = self.all.clone();
        let mut after = before.clone();
        let mut shift = 0;
        let mut index = 0;
        for edit in &edits {
            let len = edit.text.chars().count();
            while index < after.len() && before[index].start() <= edit.range.start {
                let by = shift + if dir == LineDir::Down { len } else { 0 };
                after[index].anchor += by;
                after[index].head += by;
                index += 1;
            }
            shift += len;
        }
        buffer.apply(&edits, &before, &after, EditKind::Other);
        self.all = after;
        self.settle(buffer);
    }

    /// Tab: indents the selected lines, or inserts one indentation step at each caret.
    pub fn indent(&mut self, buffer: &mut Buffer, cx: &EditContext) {
        self.sync(buffer);
        let multi_line = self
            .all
            .iter()
            .any(|s| !s.is_empty() && buffer.line_of(s.start()) != buffer.line_of(s.end()));
        if multi_line {
            self.indent_lines(buffer, cx);
            return;
        }
        let Indent { size, spaces } = cx.indent;
        self.edit_each(buffer, EditKind::Whitespace, |buffer, sel, _| {
            let text = if spaces {
                let column = visual_column(buffer, sel.start(), size);
                " ".repeat(size - column % size.max(1))
            } else {
                "\t".to_owned()
            };
            let len = text.chars().count();
            (Edit::new(sel.range(), text), len, len)
        });
    }

    pub fn indent_lines(&mut self, buffer: &mut Buffer, cx: &EditContext) {
        self.sync(buffer);
        let unit = cx.indent.unit();
        let edits: Vec<Edit> = self
            .touched_lines(buffer)
            .into_iter()
            .filter(|&line| buffer.line_len(line) > 0)
            .map(|line| {
                let at = buffer.line_start(line);
                Edit::new(at..at, unit.as_str())
            })
            .collect();
        self.apply_edits(buffer, &edits);
    }

    pub fn outdent_lines(&mut self, buffer: &mut Buffer, cx: &EditContext) {
        self.sync(buffer);
        let edits: Vec<Edit> = self
            .touched_lines(buffer)
            .into_iter()
            .filter_map(|line| {
                let at = buffer.line_start(line);
                let lead = leading_whitespace(buffer, line);
                let n = if lead.starts_with('\t') {
                    1
                } else {
                    lead.chars()
                        .take(cx.indent.size)
                        .take_while(|c| *c == ' ')
                        .count()
                };
                (n > 0).then(|| Edit::new(at..at + n, ""))
            })
            .collect();
        self.apply_edits(buffer, &edits);
    }

    /// Adds or removes line comments. Returns false when the language has none.
    pub fn comment_lines(&mut self, buffer: &mut Buffer, cx: &EditContext, how: Comment) -> bool {
        self.sync(buffer);
        let mut lines: Vec<usize> = self
            .touched_lines(buffer)
            .into_iter()
            .filter(|&l| !buffer.line_text(l).trim().is_empty())
            .collect();
        if lines.is_empty() {
            return true;
        }
        let (open, close) = match (cx.lang.line_comment, cx.lang.block_comment) {
            (Some(token), _) => (token, ""),
            (None, Some(pair)) => pair,
            (None, None) => return false,
        };
        let is_comment = |l: &usize| buffer.line_text(*l).trim_start().starts_with(open);
        let commented = match how {
            Comment::Toggle => lines.iter().all(is_comment),
            Comment::Add => false,
            Comment::Remove => {
                lines.retain(is_comment);
                true
            }
        };
        let mut edits = Vec::new();
        if commented {
            for &line in &lines {
                let text = buffer.line_text(line);
                let lead = text.chars().take_while(|c| c.is_whitespace()).count();
                let at = buffer.line_start(line) + lead;
                let mut len = open.chars().count();
                if buffer.char_at(at + len) == Some(' ') {
                    len += 1;
                }
                edits.push(Edit::new(at..at + len, ""));
                let trimmed = text.trim_end();
                if !close.is_empty() && trimmed.ends_with(close) {
                    let end = buffer.line_start(line) + trimmed.chars().count();
                    let mut start = end - close.chars().count();
                    if start > at + len && buffer.char_at(start - 1) == Some(' ') {
                        start -= 1;
                    }
                    edits.push(Edit::new(start.max(at + len)..end, ""));
                }
            }
        } else {
            let column = lines
                .iter()
                .map(|&l| leading_whitespace(buffer, l).chars().count())
                .min()
                .unwrap_or(0);
            for &line in &lines {
                let at = buffer.line_start(line) + column;
                edits.push(Edit::new(at..at, format!("{open} ")));
                if !close.is_empty() {
                    let end = buffer.line_end(line);
                    edits.push(Edit::new(end..end, format!(" {close}")));
                }
            }
        }
        self.apply_edits(buffer, &edits);
        true
    }

    /// Puts block comment marks around each selection, or takes them away.
    /// Returns false when the language has no block comments.
    pub fn toggle_block_comment(&mut self, buffer: &mut Buffer, cx: &EditContext) -> bool {
        let Some((open, close)) = cx.lang.block_comment else {
            return false;
        };
        let (before, after) = (format!("{open} "), format!(" {close}"));
        let (a, b) = (before.chars().count(), after.chars().count());
        self.edit_each(buffer, EditKind::Other, |buffer, sel, _| {
            let range = sel.range();
            let text = buffer.slice(range.clone());
            let around = range.start.saturating_sub(a)..(range.end + b).min(buffer.len_chars());
            let len = text.chars().count();
            if buffer.slice(around.clone()) == format!("{before}{text}{after}") {
                return (Edit::new(around, text), 0, len);
            }
            let inside = text.strip_prefix(open).and_then(|t| t.strip_suffix(close));
            if let Some(inside) = inside {
                let inside = inside.strip_prefix(' ').unwrap_or(inside);
                let inside = inside.strip_suffix(' ').unwrap_or(inside);
                let len = inside.chars().count();
                return (Edit::new(range, inside), 0, len);
            }
            (
                Edit::new(range, format!("{before}{text}{after}")),
                a,
                a + len,
            )
        });
        true
    }

    /// Grows each selection to the next larger thing: word, string, brackets, line, file.
    pub fn expand(&mut self, buffer: &Buffer) {
        self.sync(buffer);
        for sel in &mut self.all {
            let range = larger(buffer, &sel.range());
            *sel = Selection::new(range.start, range.end);
        }
        self.normalize();
    }

    /// A caret at the end of every selected line.
    pub fn carets_at_line_ends(&mut self, buffer: &Buffer) {
        self.sync(buffer);
        let mut carets = Vec::new();
        for sel in &self.all {
            let last = buffer.line_of(sel.end());
            for line in buffer.line_of(sel.start())..=last {
                let end = buffer.line_end(line);
                carets.push(Selection::caret(if line == last { sel.end() } else { end }));
            }
        }
        self.set_all(carets);
    }

    /// Replaces each selection (or the word under the caret) with `f` of its text.
    pub fn transform(&mut self, buffer: &mut Buffer, f: impl Fn(&str) -> String) {
        self.sync(buffer);
        // Several cursors can be in one word, which changes only once.
        let mut floor = 0;
        let ranges: Vec<_> = self
            .all
            .iter()
            .map(|sel| {
                let range = if sel.is_empty() {
                    word_at(buffer, sel.head)
                } else {
                    sel.range()
                };
                let start = range.start.max(floor);
                floor = range.end.max(start);
                start..floor
            })
            .collect();
        self.edit_each(buffer, EditKind::Other, |buffer, sel, i| {
            let range = ranges[i].clone();
            let text = f(&buffer.slice(range.clone()));
            let len = text.chars().count();
            let anchor = if sel.is_empty() { len } else { 0 };
            (Edit::new(range, text), anchor, len)
        });
    }

    pub fn undo(&mut self, buffer: &mut Buffer) {
        if let Some(selections) = buffer.undo() {
            self.restore(buffer, selections);
        }
    }

    pub fn redo(&mut self, buffer: &mut Buffer) {
        if let Some(selections) = buffer.redo() {
            self.restore(buffer, selections);
        }
    }

    /// Puts the cursors where they belong in the buffer as it is now.
    pub fn restore(&mut self, buffer: &Buffer, selections: Vec<Selection>) {
        if selections.is_empty() {
            self.sync(buffer);
            return;
        }
        self.primary = selections.len() - 1;
        self.all = selections;
        self.settle(buffer);
    }
}

fn line_span(buffer: &Buffer, sel: Selection) -> (usize, usize) {
    let first = buffer.line_of(sel.start());
    let mut last = buffer.line_of(sel.end());
    if last > first && sel.end() == buffer.line_start(last) {
        last -= 1;
    }
    (first, last)
}

/// Groups consecutive line numbers into inclusive ranges.
fn blocks(lines: &[usize]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for &line in lines {
        match out.last_mut() {
            Some(last) if last.1 + 1 == line => last.1 = line,
            _ => out.push((line, line)),
        }
    }
    out
}

fn occurrences(buffer: &Buffer, needle: &str) -> Vec<usize> {
    let text = buffer.rope().to_string();
    let mut out = Vec::new();
    let (mut byte, mut chars) = (0, 0);
    for (at, _) in text.match_indices(needle) {
        chars += text[byte..at].chars().count();
        byte = at;
        out.push(chars);
    }
    out
}

fn closing_pair(open: char, lang: &Language) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' => Some('"'),
        '\'' if lang.quotes.contains('\'') => Some('\''),
        '`' if lang.quotes.contains('`') => Some('`'),
        _ => None,
    }
}

pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[derive(PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Punctuation,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if is_word(c) {
        Class::Word
    } else {
        Class::Punctuation
    }
}

fn word_left(buffer: &Buffer, from: usize) -> usize {
    let at = |p: usize| buffer.char_at(p);
    let mut pos = from;
    if pos > 0 && at(pos - 1) == Some('\n') {
        return pos - 1;
    }
    while pos > 0 && at(pos - 1).is_some_and(|c| c.is_whitespace() && c != '\n') {
        pos -= 1;
    }
    if let Some(kind) = pos.checked_sub(1).and_then(at).map(class)
        && kind != Class::Space
    {
        while pos > 0 && at(pos - 1).is_some_and(|c| class(c) == kind) {
            pos -= 1;
        }
    }
    pos
}

fn word_right(buffer: &Buffer, from: usize) -> usize {
    let at = |p: usize| buffer.char_at(p);
    let mut pos = from;
    if at(pos) == Some('\n') {
        return pos + 1;
    }
    while at(pos).is_some_and(|c| c.is_whitespace() && c != '\n') {
        pos += 1;
    }
    if let Some(kind) = at(pos).map(class)
        && kind != Class::Space
    {
        while at(pos).is_some_and(|c| class(c) == kind) {
            pos += 1;
        }
    }
    pos
}

/// The word touching `pos`, or an empty range.
pub fn word_at(buffer: &Buffer, pos: usize) -> std::ops::Range<usize> {
    around(buffer, pos, usize::MAX, is_word)
}

/// Like [`word_at`], but empty for words of more than a few hundred letters. Those are data, and
/// going through one again in every frame would be felt.
pub fn short_word_at(buffer: &Buffer, pos: usize) -> std::ops::Range<usize> {
    const MOST: usize = 500;
    let word = around(buffer, pos, MOST, is_word);
    if word.len() < MOST { word } else { pos..pos }
}

/// The chars on both sides of `pos` that `is_part` takes, at most `most` on each side.
fn around(
    buffer: &Buffer,
    pos: usize,
    most: usize,
    is_part: impl Fn(char) -> bool,
) -> std::ops::Range<usize> {
    let pos = pos.min(buffer.len_chars());
    let after = buffer.rope().chars_at(pos);
    let end = pos + after.take(most).take_while(|c| is_part(*c)).count();
    // Going backwards, `next` is the char before.
    let before = buffer.rope().chars_at(pos).reversed();
    pos - before.take(most).take_while(|c| is_part(*c)).count()..end
}

/// Range selected by a double click: a word, a run of spaces or a run of punctuation.
pub fn token_at(buffer: &Buffer, pos: usize) -> std::ops::Range<usize> {
    let word = word_at(buffer, pos);
    if !word.is_empty() {
        return word;
    }
    let Some(c) = buffer.char_at(pos).filter(|c| *c != '\n') else {
        return pos..pos;
    };
    let kind = class(c);
    around(buffer, pos, usize::MAX, |c| c != '\n' && class(c) == kind)
}

fn smart_home(buffer: &Buffer, pos: usize) -> usize {
    let line = buffer.line_of(pos);
    let start = buffer.line_start(line);
    let text = start + leading_whitespace(buffer, line).chars().count();
    if pos == text { start } else { text }
}

pub fn leading_whitespace(buffer: &Buffer, line: usize) -> String {
    buffer
        .rope()
        .line(line.min(buffer.len_lines() - 1))
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

/// Width of `c` in cells when it starts at visual column `column`.
pub fn char_cells(c: char, column: usize, tab: usize) -> usize {
    if c == '\t' {
        let tab = tab.max(1);
        tab - column % tab
    } else {
        c.width().unwrap_or(0)
    }
}

pub fn visual_column(buffer: &Buffer, pos: usize, tab: usize) -> usize {
    let start = buffer.line_start(buffer.line_of(pos));
    buffer
        .rope()
        .slice(start..pos.min(buffer.len_chars()))
        .chars()
        .fold(0, |column, c| column + char_cells(c, column, tab))
}

/// Position on `line` closest to visual column `column`, clamped to the line end.
pub fn pos_at(buffer: &Buffer, line: usize, column: usize, tab: usize) -> usize {
    let start = buffer.line_start(line);
    let mut at = 0;
    for (i, c) in buffer
        .rope()
        .line(line.min(buffer.len_lines() - 1))
        .chars()
        .enumerate()
    {
        if c == '\n' {
            return start + i;
        }
        let cells = char_cells(c, at, tab);
        if at + cells > column {
            // Snap to the nearer side of a wide character.
            return start + i + usize::from((column - at) * 2 > cells);
        }
        at += cells;
    }
    buffer.line_end(line)
}

const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
const BRACKET_SCAN_LIMIT: usize = 50_000;

/// The bracket next to `pos` and its partner.
pub fn matching_bracket(buffer: &Buffer, pos: usize) -> Option<(usize, usize)> {
    let candidates = [Some(pos), pos.checked_sub(1)];
    for at in candidates.into_iter().flatten() {
        let Some(c) = buffer.char_at(at) else {
            continue;
        };
        for (open, close) in BRACKETS {
            let partner = if c == open {
                scan_forward(buffer, at + 1, open, close)
            } else if c == close {
                enclosing_open(buffer, at, open, close)
            } else {
                continue;
            };
            return partner.map(|p| (at, p));
        }
    }
    None
}

/// The smallest interesting range around `now` that is larger than it.
fn larger(buffer: &Buffer, now: &std::ops::Range<usize>) -> std::ops::Range<usize> {
    let (first, last) = (buffer.line_of(now.start), buffer.line_of(now.end));
    let start = buffer.line_start(first);
    let text = start + leading_whitespace(buffer, first).chars().count();
    let end = buffer.line_end(last);
    let mut found = vec![0..buffer.len_chars(), start..end, text.min(end)..end];
    found.push(word_at(buffer, now.start));
    if first == last {
        // Strings, whose contents come before the quotes around them.
        let mut open: Option<(usize, char)> = None;
        let mut escaped = false;
        for at in start..end {
            let Some(c) = buffer.char_at(at) else { break };
            match open {
                Some((from, quote)) if c == quote && !escaped => {
                    found.extend([from + 1..at, from..at + 1]);
                    open = None;
                }
                None if matches!(c, '"' | '\'' | '`') => open = Some((at, c)),
                _ => {}
            }
            escaped = c == '\\' && !escaped;
        }
    }
    for (open, close) in BRACKETS {
        let from = enclosing_open(buffer, now.start, open, close);
        let to = scan_forward(buffer, now.end, open, close);
        if let (Some(from), Some(to)) = (from, to) {
            found.extend([from + 1..to, from..to + 1]);
        }
    }
    found
        .into_iter()
        .filter(|r| r.start <= now.start && r.end >= now.end && r.len() > now.len())
        .min_by_key(std::ops::Range::len)
        .unwrap_or_else(|| now.clone())
}

fn scan_forward(buffer: &Buffer, from: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    let chars = buffer.rope().get_chars_at(from)?;
    for (i, c) in chars.take(BRACKET_SCAN_LIMIT).enumerate() {
        if c == open {
            depth += 1;
        } else if c == close {
            if depth == 0 {
                return Some(from + i);
            }
            depth -= 1;
        }
    }
    None
}

fn enclosing_open(buffer: &Buffer, from: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    let chars = buffer.rope().get_chars_at(from)?.reversed();
    for (i, c) in chars.take(BRACKET_SCAN_LIMIT).enumerate() {
        if c == close {
            depth += 1;
        } else if c == open {
            if depth == 0 {
                return Some(from - i - 1);
            }
            depth -= 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::lang;
    use super::*;

    fn cx(id: &str) -> EditContext {
        EditContext {
            indent: Indent::default(),
            lang: lang::by_id(id),
            auto_close: true,
        }
    }

    /// `|` marks carets, `<`..`>` is not needed: selections are set explicitly where used.
    fn setup(marked: &str) -> (Buffer, Cursors) {
        let mut text = String::new();
        let mut carets = Vec::new();
        for c in marked.chars() {
            if c == '|' {
                carets.push(Selection::caret(text.chars().count()));
            } else {
                text.push(c);
            }
        }
        let mut cursors = Cursors::default();
        cursors.set_all(carets);
        (Buffer::from_text(&text), cursors)
    }

    fn show(buffer: &Buffer, cursors: &Cursors) -> String {
        let mut chars: Vec<char> = buffer.rope().chars().collect();
        for sel in cursors.all().iter().rev() {
            chars.insert(sel.head, '|');
        }
        chars.into_iter().collect()
    }

    #[test]
    fn auto_close_type_over_and_pair_delete() {
        let (mut b, mut c) = setup("f|");
        c.type_char(&mut b, '(', &cx("rust"));
        assert_eq!(show(&b, &c), "f(|)");
        c.type_char(&mut b, '"', &cx("rust"));
        assert_eq!(show(&b, &c), "f(\"|\")");
        c.backspace(&mut b, false, &cx("rust"));
        assert_eq!(show(&b, &c), "f(|)");
        c.type_char(&mut b, ')', &cx("rust"));
        assert_eq!(show(&b, &c), "f()|");
    }

    #[test]
    fn rust_lifetimes_do_not_auto_close() {
        let (mut b, mut c) = setup("&|");
        c.type_char(&mut b, '\'', &cx("rust"));
        assert_eq!(show(&b, &c), "&'|");
    }

    #[test]
    fn typing_a_bracket_surrounds_the_selection() {
        let (mut b, mut c) = setup("abc|");
        c.set(Selection::new(0, 3));
        c.type_char(&mut b, '(', &cx("rust"));
        assert_eq!(b.rope().to_string(), "(abc)");
        assert_eq!(c.primary().range(), 1..4);
    }

    #[test]
    fn enter_between_braces_opens_a_block() {
        let (mut b, mut c) = setup("    fn x() {|}");
        c.newline(&mut b, &cx("rust"));
        assert_eq!(show(&b, &c), "    fn x() {\n        |\n    }");
    }

    #[test]
    fn enter_after_colon_indents_python_only() {
        let (mut b, mut c) = setup("if x:|");
        c.newline(&mut b, &cx("python"));
        assert_eq!(show(&b, &c), "if x:\n    |");
        let (mut b, mut c) = setup("a:|");
        c.newline(&mut b, &cx("rust"));
        assert_eq!(show(&b, &c), "a:\n|");
    }

    #[test]
    fn closing_brace_outdents() {
        let (mut b, mut c) = setup("  if x {\n      |");
        c.type_char(&mut b, '}', &cx("rust"));
        assert_eq!(show(&b, &c), "  if x {\n  }|");
    }

    #[test]
    fn multi_cursor_typing_and_undo() {
        let (mut b, mut c) = setup("|a\n|b\n|c");
        c.type_char(&mut b, 'x', &cx("rust"));
        c.type_char(&mut b, 'y', &cx("rust"));
        assert_eq!(show(&b, &c), "xy|a\nxy|b\nxy|c");
        c.undo(&mut b);
        assert_eq!(show(&b, &c), "|a\n|b\n|c");
        c.redo(&mut b);
        assert_eq!(show(&b, &c), "xy|a\nxy|b\nxy|c");
    }

    #[test]
    fn adjacent_backspaces_do_not_overlap() {
        let (mut b, mut c) = setup("ab|c|d");
        c.backspace(&mut b, true, &cx("rust"));
        assert_eq!(b.rope().to_string(), "d");
    }

    #[test]
    fn backspace_in_indentation_goes_to_the_tab_stop() {
        let (mut b, mut c) = setup("      |x");
        c.backspace(&mut b, false, &cx("rust"));
        assert_eq!(show(&b, &c), "    |x");
        c.backspace(&mut b, false, &cx("rust"));
        assert_eq!(show(&b, &c), "|x");
    }

    #[test]
    fn next_occurrence_and_select_all() {
        let (b, mut c) = setup("fo|o bar foo foo");
        c.add_next_occurrence(&b);
        assert_eq!(c.primary().range(), 0..3);
        c.add_next_occurrence(&b);
        assert_eq!(c.all().len(), 2);
        c.select_all_occurrences(&b);
        assert_eq!(c.all().len(), 3);
    }

    #[test]
    fn move_and_copy_lines() {
        let (mut b, mut c) = setup("a\nb|\nc");
        c.move_lines(&mut b, LineDir::Up);
        assert_eq!(show(&b, &c), "b|\na\nc");
        c.move_lines(&mut b, LineDir::Down);
        c.move_lines(&mut b, LineDir::Down);
        assert_eq!(show(&b, &c), "a\nc\nb|");
        c.move_lines(&mut b, LineDir::Down);
        assert_eq!(show(&b, &c), "a\nc\nb|");
        c.copy_lines(&mut b, LineDir::Down);
        assert_eq!(show(&b, &c), "a\nc\nb\nb|");
        c.copy_lines(&mut b, LineDir::Up);
        assert_eq!(show(&b, &c), "a\nc\nb\nb|\nb");
    }

    #[test]
    fn delete_lines_including_the_last() {
        let (mut b, mut c) = setup("a\nb|\nc");
        c.delete_lines(&mut b);
        assert_eq!(show(&b, &c), "a\n|c");
        c.delete_lines(&mut b);
        assert_eq!(b.rope().to_string(), "a");
        c.delete_lines(&mut b);
        assert_eq!(b.rope().to_string(), "");
    }

    #[test]
    fn comment_toggle_round_trips() {
        let (mut b, mut c) = setup("  a\n    b");
        c.select_all(&b);
        assert!(c.comment_lines(&mut b, &cx("rust"), Comment::Toggle));
        assert_eq!(b.rope().to_string(), "  // a\n  //   b");
        assert!(c.comment_lines(&mut b, &cx("rust"), Comment::Toggle));
        assert_eq!(b.rope().to_string(), "  a\n    b");
        let (mut b, mut c) = setup("<p>|");
        assert!(c.comment_lines(&mut b, &cx("html"), Comment::Toggle));
        assert_eq!(b.rope().to_string(), "<!-- <p> -->");
        assert!(c.comment_lines(&mut b, &cx("html"), Comment::Toggle));
        assert_eq!(b.rope().to_string(), "<p>");
    }

    #[test]
    fn indent_and_outdent() {
        let (mut b, mut c) = setup("a\n\nb");
        c.select_all(&b);
        c.indent(&mut b, &cx("rust"));
        assert_eq!(b.rope().to_string(), "    a\n\n    b");
        c.outdent_lines(&mut b, &cx("rust"));
        assert_eq!(b.rope().to_string(), "a\n\nb");
        let (mut b, mut c) = setup("ab|");
        c.indent(&mut b, &cx("rust"));
        assert_eq!(show(&b, &c), "ab  |");
    }

    #[test]
    fn vertical_motion_keeps_the_goal_column() {
        let (b, mut c) = setup("long line|\nx\nlong line");
        let rows = Rows::default();
        c.move_by(&b, &rows, Motion::Down(1), false, 4);
        assert_eq!(show(&b, &c), "long line\nx|\nlong line");
        c.move_by(&b, &rows, Motion::Down(1), false, 4);
        assert_eq!(show(&b, &c), "long line\nx\nlong line|");
    }

    #[test]
    fn motion_follows_wrapped_rows() {
        // The rows are "one two ", "three four " and "five".
        let (b, mut c) = setup("one t|wo three four five\nx");
        let mut rows = Rows::default();
        rows.set_columns(&b, Some(11), 4);
        let mut go = |motion| {
            c.move_by(&b, &rows, motion, false, 4);
            (c.primary().head, c.primary().row_end)
        };
        assert_eq!(go(Motion::Down(1)), (13, false));
        assert_eq!(go(Motion::Down(1)), (23, false));
        assert_eq!(go(Motion::Down(1)), (25, false));
        assert_eq!(go(Motion::Up(2)), (13, false));
        assert_eq!(go(Motion::End), (19, true));
        assert_eq!(go(Motion::Home), (8, false));
        assert_eq!(go(Motion::End), (19, true));
        assert_eq!(go(Motion::Left), (18, false));
        assert_eq!(go(Motion::End), (19, true));
        assert_eq!(go(Motion::Up(1)), (8, true));
        assert_eq!(go(Motion::Down(1)), (19, true));
        assert_eq!(go(Motion::End), (23, false));
        assert_eq!(go(Motion::Home), (19, false));
        assert_eq!(go(Motion::Home), (0, false));
        assert_eq!(go(Motion::Up(1)), (0, false));
    }

    #[test]
    fn word_motion() {
        let (b, mut c) = setup("|foo.bar  baz\nq");
        let mut stops = Vec::new();
        for _ in 0..6 {
            c.move_by(&b, &Rows::default(), Motion::WordRight, false, 4);
            stops.push(c.primary().head);
        }
        assert_eq!(stops, vec![3, 4, 7, 12, 13, 14]);
    }

    #[test]
    fn tabs_and_wide_chars_have_columns() {
        let b = Buffer::from_text("\tx世y");
        assert_eq!(visual_column(&b, 1, 4), 4);
        assert_eq!(visual_column(&b, 3, 4), 7);
        assert_eq!(pos_at(&b, 0, 5, 4), 2);
        assert_eq!(pos_at(&b, 0, 99, 4), 4);
    }

    #[test]
    fn brackets_match_both_ways() {
        let b = Buffer::from_text("a(b[c]d)");
        assert_eq!(matching_bracket(&b, 1), Some((1, 7)));
        assert_eq!(matching_bracket(&b, 8), Some((7, 1)));
        assert_eq!(matching_bracket(&b, 0), None);
    }

    #[test]
    fn other_views_follow_edits() {
        let (mut b, mut c) = setup("abc|def");
        let mut other = Cursors::default();
        other.set(Selection::caret(5));
        c.insert(&mut b, "XX");
        other.sync(&b);
        assert_eq!(other.primary().head, 7);
    }

    #[test]
    fn paste_spreads_lines_over_cursors() {
        let (mut b, mut c) = setup("|\n|");
        c.insert(&mut b, "a\nb");
        assert_eq!(b.rope().to_string(), "a\nb");
    }

    #[test]
    fn comments_are_added_and_removed() {
        let (mut b, mut c) = setup("|// a\nb");
        c.select_all(&b);
        c.comment_lines(&mut b, &cx("rust"), Comment::Add);
        assert_eq!(b.rope().to_string(), "// // a\n// b");
        for expected in ["// a\nb", "a\nb", "a\nb"] {
            c.comment_lines(&mut b, &cx("rust"), Comment::Remove);
            assert_eq!(b.rope().to_string(), expected);
        }
        c.set(Selection::new(0, 1));
        for expected in ["/* a */\nb", "a\nb"] {
            assert!(c.toggle_block_comment(&mut b, &cx("rust")));
            assert_eq!(b.rope().to_string(), expected);
            assert_eq!(b.slice(c.primary().range()), "a");
        }
        assert!(!c.toggle_block_comment(&mut b, &cx("python")));
    }

    #[test]
    fn selections_grow_step_by_step() {
        let b = Buffer::from_text("x\n  call(\"one two\", [3]);\n");
        let mut c = Cursors::default();
        c.set(Selection::caret(11));
        let mut seen = Vec::new();
        for _ in 0..8 {
            c.expand(&b);
            seen.push(b.slice(c.primary().range()));
        }
        let line = "call(\"one two\", [3]);";
        let expected = [
            "one",
            "one two",
            "\"one two\"",
            "\"one two\", [3]",
            "(\"one two\", [3])",
            line,
            "  call(\"one two\", [3]);",
            "x\n  call(\"one two\", [3]);\n",
        ];
        assert_eq!(seen, expected);
    }

    #[test]
    fn occurrences_can_be_skipped() {
        let (b, mut c) = setup("|ab ab ab");
        for _ in 0..2 {
            c.add_next_occurrence(&b);
        }
        c.skip_occurrence(&b);
        let starts: Vec<usize> = c.all().iter().map(|s| s.start()).collect();
        assert_eq!(starts, [0, 6]);
        assert_eq!(c.primary().start(), 6);
    }

    #[test]
    fn carets_go_to_line_ends() {
        let (b, mut c) = setup("|ab\ncde\nf");
        c.set(Selection::new(1, 5));
        c.carets_at_line_ends(&b);
        assert_eq!(show(&b, &c), "ab|\ncd|e\nf");
    }

    #[test]
    fn detects_indentation() {
        let b = Buffer::from_text("a\n  b\n    c\n  d\n");
        assert_eq!(
            Indent::detect(&b, Indent::default()),
            Indent {
                size: 2,
                spaces: true
            }
        );
        let b = Buffer::from_text("a\n\tb\n");
        assert!(!Indent::detect(&b, Indent::default()).spaces);
    }

    #[test]
    fn a_word_with_two_cursors_changes_once() {
        let mut buffer = Buffer::from_text("abcdef gh");
        let mut cursors = Cursors::default();
        cursors.set_all(vec![
            Selection::caret(1),
            Selection::caret(4),
            Selection::caret(8),
        ]);
        cursors.transform(&mut buffer, str::to_uppercase);
        assert_eq!(buffer.rope().to_string(), "ABCDEF GH");
        cursors.set_all(vec![Selection::new(0, 2), Selection::caret(4)]);
        cursors.transform(&mut buffer, str::to_lowercase);
        assert_eq!(buffer.rope().to_string(), "abcdef GH");
    }

    #[test]
    fn cursors_move_with_many_edits() {
        let mut buffer = Buffer::from_text("abc def ghi");
        let mut cursors = Cursors::default();
        let carets = [0, 2, 4, 5, 9, 11].map(Selection::caret);
        cursors.set_all(carets.to_vec());
        let edits = [
            Edit::new(0..0, "--"),
            Edit::new(1..3, "X"),
            Edit::new(5..5, "+"),
            Edit::new(8..11, ""),
        ];
        cursors.apply_edits(&mut buffer, &edits);
        assert_eq!(buffer.rope().to_string(), "--aX d+ef ");
        let heads: Vec<usize> = cursors.all().iter().map(|s| s.head).collect();
        assert_eq!(heads, [2, 4, 5, 7, 10]);
    }

    #[test]
    fn long_words_are_not_searched_in_every_frame() {
        let buffer = Buffer::from_text(&format!("ab {} cd", "x".repeat(5_000)));
        assert_eq!(short_word_at(&buffer, 1), 0..2);
        assert_eq!(short_word_at(&buffer, 2_000), 2_000..2_000);
        assert_eq!(word_at(&buffer, 2_000), 3..5_003);
        assert_eq!(token_at(&buffer, 2), 0..2);
        assert_eq!(word_at(&buffer, buffer.len_chars()), 5_004..5_006);
    }
}
