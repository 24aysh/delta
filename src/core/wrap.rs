//! Word wrap: which rows of a view the lines of a text take.

use ropey::RopeSlice;

use super::buffer::Buffer;
use super::editing::char_cells;

/// As in VS Code, larger texts are not wrapped: going through all of it would be felt.
const MAX_BYTES: usize = 20 * 1024 * 1024;
const MAX_LINES: usize = 300_000;
/// A view that is narrower than this cuts text off instead of making one row per letter.
const MIN_COLUMNS: usize = 10;

/// Where a line continues on another row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Break {
    /// The first char of that row, counted from the start of the line.
    at: u32,
    /// The column that this char has in the unwrapped line. Tabs depend on it.
    column: u32,
    /// The column where the row is painted, below the first letter of the line.
    indent: u32,
}

/// A row of a view: a line or a part of one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub line: usize,
    /// The first char and the one after the last, counted from the start of the line.
    pub start: usize,
    pub end: usize,
    /// The column of the first char in the unwrapped line.
    pub column: usize,
    /// The column where the first char is painted.
    pub indent: usize,
    /// The line ends here.
    pub last: bool,
}

impl Row {
    /// Whether the line begins on an earlier row.
    pub fn continues(&self) -> bool {
        self.start > 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shape {
    columns: usize,
    tab: usize,
}

/// The rows of a view. Without word wrap they are the lines, and nothing is stored.
#[derive(Clone, Debug, Default)]
pub struct Rows {
    shape: Option<Shape>,
    version: u64,
    /// The first row of every line, and the number of rows at the end.
    starts: Vec<u32>,
    /// The breaks of all lines. A line has one less than rows, so those of a line begin at its
    /// first row minus its number.
    breaks: Vec<Break>,
}

impl Rows {
    /// The width in columns, or `None` without word wrap.
    pub fn columns(&self) -> Option<usize> {
        self.shape.map(|s| s.columns)
    }

    /// Wraps at another width. Returns whether that changed the rows.
    pub fn set_columns(&mut self, buffer: &Buffer, columns: Option<usize>, tab: usize) -> bool {
        let small = buffer.rope().len_bytes() <= MAX_BYTES && buffer.len_lines() <= MAX_LINES;
        let shape = columns.filter(|_| small).map(|columns| Shape {
            columns: columns.max(MIN_COLUMNS),
            tab: tab.max(1),
        });
        if shape == self.shape {
            self.sync(buffer);
            return false;
        }
        *self = Self {
            shape,
            ..Self::default()
        };
        self.sync(buffer);
        true
    }

    /// Follows the edits of the text. Only lines that changed are looked at.
    pub fn sync(&mut self, buffer: &Buffer) {
        let Some(shape) = self.shape else { return };
        let lines = buffer.len_lines();
        if self.version == buffer.version() && self.starts.len() == lines + 1 {
            return;
        }
        let (head, tail) = self.untouched(buffer).unwrap_or_else(|| {
            self.starts = vec![0];
            self.breaks.clear();
            (0, 0)
        });
        let old = self.starts.len() - 1 - tail;
        let mut row = self.starts[head];
        let old_row = self.starts[old];
        let old_breaks = row as usize - head..old_row as usize - old;
        let (mut starts, mut breaks) = (Vec::new(), Vec::new());
        for line in buffer.rope().lines_at(head).take(lines - tail - head) {
            starts.push(row);
            let before = breaks.len();
            find_breaks(line, shape, &mut breaks);
            row += 1 + (breaks.len() - before) as u32;
        }
        for start in &mut self.starts[old..] {
            *start = *start - old_row + row;
        }
        self.starts.splice(head..old, starts);
        self.breaks.splice(old_breaks, breaks);
        self.version = buffer.version();
    }

    /// How many lines at the start and at the end are the same as when this was last up to date.
    fn untouched(&self, buffer: &Buffer) -> Option<(usize, usize)> {
        let mut lines = self.starts.len().checked_sub(1)?;
        let (mut head, mut tail) = (lines, lines);
        for delta in buffer.deltas_since(self.version)? {
            head = head.min(delta.line);
            tail = tail.min(lines.checked_sub(delta.line + delta.lines_removed + 1)?);
            lines = (lines + delta.lines_inserted).checked_sub(delta.lines_removed)?;
        }
        (lines == buffer.len_lines() && head + tail < lines).then_some((head, tail))
    }

    pub fn len(&self, buffer: &Buffer) -> usize {
        match self.starts.last() {
            Some(rows) => *rows as usize,
            None => buffer.len_lines(),
        }
    }

    /// The first row of a line, or the number of rows for the line after the last.
    pub fn first_of(&self, line: usize) -> usize {
        match self.starts.last() {
            Some(rows) => *self.starts.get(line).unwrap_or(rows) as usize,
            None => line,
        }
    }

    fn line_of(&self, row: usize) -> usize {
        if self.starts.is_empty() {
            return row;
        }
        let after = self.starts.partition_point(|start| *start as usize <= row);
        after.saturating_sub(1).min(self.starts.len() - 2)
    }

    fn breaks_of(&self, line: usize) -> &[Break] {
        let Some([first, next]) = self.starts.get(line..line + 2) else {
            return &[];
        };
        &self.breaks[*first as usize - line..*next as usize - line - 1]
    }

    /// A row, or the last one for numbers beyond it.
    pub fn get(&self, buffer: &Buffer, row: usize) -> Row {
        let line = self.line_of(row).min(buffer.len_lines() - 1);
        let breaks = self.breaks_of(line);
        let part = row.saturating_sub(self.first_of(line)).min(breaks.len());
        let this = part.checked_sub(1).and_then(|i| breaks.get(i));
        let next = breaks.get(part);
        let len = buffer.line_len(line);
        Row {
            line,
            start: this.map_or(0, |b| b.at as usize).min(len),
            end: next.map_or(len, |b| b.at as usize).min(len),
            column: this.map_or(0, |b| b.column as usize),
            indent: this.map_or(0, |b| b.indent as usize),
            last: next.is_none(),
        }
    }

    /// The row of a position. The end of a wrapped row is also the start of the next one;
    /// `row_end` says which of the two is meant.
    pub fn row_of(&self, buffer: &Buffer, pos: usize, row_end: bool) -> usize {
        let line = buffer.line_of(pos);
        let first = self.first_of(line);
        let breaks = self.breaks_of(line);
        if breaks.is_empty() {
            return first;
        }
        let at = pos.min(buffer.len_chars()) - buffer.line_start(line);
        let part = breaks.partition_point(|b| (b.at as usize) < at + usize::from(!row_end));
        first + part
    }

    /// The row and the column at which a position is painted.
    pub fn place(&self, buffer: &Buffer, pos: usize, row_end: bool, tab: usize) -> (usize, usize) {
        let index = self.row_of(buffer, pos, row_end);
        let row = self.get(buffer, index);
        (index, column_in(buffer, &row, pos, tab))
    }

    /// The position on a row that is closest to a column, and whether it is the end of a row whose
    /// line goes on.
    pub fn pos_at(&self, buffer: &Buffer, row: usize, column: usize, tab: usize) -> (usize, bool) {
        let row = self.get(buffer, row);
        let start = buffer.line_start(row.line);
        let wanted = column.saturating_sub(row.indent) + row.column;
        let mut at = row.column;
        let mut pos = start + row.end;
        let chars = buffer
            .rope()
            .slice(start + row.start..start + row.end)
            .chars();
        for (i, c) in chars.enumerate() {
            let cells = char_cells(c, at, tab);
            if at + cells > wanted {
                // Snap to the nearer side of a wide character.
                let after = wanted.saturating_sub(at) * 2 > cells;
                pos = start + row.start + i + usize::from(after);
                break;
            }
            at += cells;
        }
        (pos, !row.last && pos == start + row.end)
    }
}

/// The column at which a position on a row is painted.
pub fn column_in(buffer: &Buffer, row: &Row, pos: usize, tab: usize) -> usize {
    let start = buffer.line_start(row.line) + row.start;
    let end = pos.min(buffer.len_chars()).max(start);
    let chars = buffer.rope().slice(start..end).chars();
    let column = chars.fold(row.column, |column, c| column + char_cells(c, column, tab));
    column - row.column + row.indent
}

/// Finds where a line has to be broken, by the rules of VS Code.
fn find_breaks(line: RopeSlice<'_>, shape: Shape, out: &mut Vec<Break>) {
    // No char takes more cells than bytes, except for tabs. That settles most lines.
    let has_tab = || line.chunks().any(|chunk| chunk.as_bytes().contains(&b'\t'));
    if line.len_bytes() <= shape.columns && !has_tab() {
        return;
    }
    let mut column = 0;
    let mut indent = None;
    // Where the current row begins, and where the next one could.
    let mut start = 0;
    let mut limit = shape.columns;
    let mut candidate: Option<(usize, usize)> = None;
    let mut previous = Class::Other;
    for (i, c) in line.chars().enumerate() {
        if c == '\n' {
            break;
        }
        if indent.is_none() && c != ' ' && c != '\t' {
            // Without room for a wide letter behind it, the indentation is given up.
            indent = Some(if column + 2 > shape.columns {
                0
            } else {
                column
            });
        }
        let class = class(c);
        let cells = char_cells(c, column, shape.tab);
        if i > start && cells > 0 && c != ' ' && can_break(previous, class) {
            candidate = Some((i, column));
        }
        if column + cells > limit && i > start {
            let hanging = indent.unwrap_or(0);
            let width = shape.columns - hanging;
            // The part after the candidate has to fit on the next row; else it is cut here.
            let (at, from) = candidate
                .filter(|(_, from)| column + cells - from <= width)
                .unwrap_or((i, column));
            out.push(Break {
                at: at as u32,
                column: from as u32,
                indent: hanging as u32,
            });
            start = at;
            limit = from + width;
            candidate = None;
        }
        column += cells;
        previous = class;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Other,
    /// A row may begin with it.
    Before,
    /// A row may end with it.
    After,
    /// Chinese and Japanese have no spaces: a row may begin or end with any of these.
    Ideograph,
}

/// The defaults of `editor.wordWrapBreakBeforeCharacters` and `editor.wordWrapBreakAfterCharacters`.
fn class(c: char) -> Class {
    match c {
        '(' | '[' | '{' | '+' | '£' | '¥' | '‘' | '“' | '〈' | '《' | '「' | '『' | '【' | '〔'
        | '（' | '［' | '｛' | '｢' | '＄' | '￡' | '￥' | '＋' => Class::Before,
        ' ' | '\t' | '}' | ')' | ']' | '?' | '|' | '/' | '&' | '.' | ',' | ';' | '¢' | '°'
        | '’' | '”' | '′' | '″' | '‰' | '℃' | '、' | '。' | '｡' | '､' | '￠' | '，' | '．'
        | '：' | '；' | '？' | '！' | '％' | '・' | '･' | 'ゝ' | 'ゞ' | 'ヽ' | 'ヾ' | 'ー'
        | '々' | '〻' | 'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ' | 'ッ' | 'ャ' | 'ュ' | 'ョ' | 'ヮ'
        | 'ヵ' | 'ヶ' | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ゃ' | 'ゅ' | 'ょ' | 'ゎ'
        | 'ゕ' | 'ゖ' | '〉' | '》' | '」' | '』' | '】' | '〕' | '）' | '］' | '｝' | '｣' => {
            Class::After
        }
        '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' => {
            Class::Ideograph
        }
        _ => Class::Other,
    }
}

fn can_break(previous: Class, next: Class) -> bool {
    match (previous, next) {
        (Class::After, next) => next != Class::After,
        (previous, Class::Before) => previous != Class::Before,
        (Class::Ideograph, next) => next != Class::After,
        (previous, Class::Ideograph) => previous != Class::Before,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::buffer::{Edit, EditKind};

    fn wrapped(text: &str, columns: usize) -> (Buffer, Rows) {
        let buffer = Buffer::from_text(text);
        let mut rows = Rows::default();
        assert!(rows.set_columns(&buffer, Some(columns), 4));
        (buffer, rows)
    }

    /// The rows as they are painted.
    fn show(buffer: &Buffer, rows: &Rows) -> Vec<String> {
        (0..rows.len(buffer))
            .map(|i| {
                let row = rows.get(buffer, i);
                let start = buffer.line_start(row.line);
                let text = buffer.slice(start + row.start..start + row.end);
                " ".repeat(row.indent) + &text
            })
            .collect()
    }

    fn rows_of(text: &str, columns: usize) -> Vec<String> {
        let (buffer, rows) = wrapped(text, columns);
        show(&buffer, &rows)
    }

    #[test]
    fn breaks_between_words() {
        let rows = rows_of("one two three four\n\nshort\n", 10);
        assert_eq!(rows, ["one two ", "three four", "", "short", ""]);
        assert_eq!(rows_of("foo(bar).baz", 10), ["foo(bar).", "baz"]);
        assert_eq!(rows_of("exactly 10", 10), ["exactly 10"]);
        assert_eq!(rows_of("exactly 10\n", 10), ["exactly 10", ""]);
    }

    #[test]
    fn cuts_words_that_are_too_long() {
        let rows = rows_of("a 0123456789012345678901234", 10);
        assert_eq!(rows, ["a ", "0123456789", "0123456789", "01234"][..]);
        assert_eq!(rows_of("0123456789012", 10), ["0123456789", "012"]);
    }

    #[test]
    fn rows_keep_the_indentation() {
        let rows = rows_of("    let a = b;", 10);
        assert_eq!(rows, ["    let a ", "    = b;"]);
        // Nothing would fit behind this one.
        let rows = rows_of("            let a = b;", 12);
        assert_eq!(rows, ["            ", "let a = b;"]);
    }

    #[test]
    fn tabs_and_wide_letters_take_their_cells() {
        let (buffer, rows) = wrapped("\tabcd efgh", 10);
        assert_eq!(rows.len(&buffer), 2);
        let row = rows.get(&buffer, 1);
        assert_eq!((row.start, row.column, row.indent), (6, 9, 4));
        // Tabs on a later row keep the width they have in the unwrapped line.
        let (buffer, rows) = wrapped("abcdefgh ijk\tx", 10);
        assert_eq!(rows.place(&buffer, 12, false, 4), (1, 3));
        assert_eq!(rows.place(&buffer, 13, false, 4), (1, 7));
        assert_eq!(rows_of("漢字漢字漢字漢", 10), ["漢字漢字漢", "字漢"]);
        assert_eq!(rows_of("漢字漢字漢。字", 10), ["漢字漢字", "漢。字"]);
    }

    #[test]
    fn both_sides_of_a_break_can_be_meant() {
        let (buffer, rows) = wrapped("one two three four", 10);
        assert_eq!(rows.place(&buffer, 8, false, 4), (1, 0));
        assert_eq!(rows.place(&buffer, 8, true, 4), (0, 8));
        // Everywhere else there is just one place.
        assert_eq!(rows.place(&buffer, 5, true, 4), (0, 5));
        assert_eq!(rows.place(&buffer, 0, true, 4), (0, 0));
        assert_eq!(rows.place(&buffer, 18, true, 4), (1, 10));
        assert_eq!(rows.pos_at(&buffer, 0, 99, 4), (8, true));
        assert_eq!(rows.pos_at(&buffer, 0, 3, 4), (3, false));
        assert_eq!(rows.pos_at(&buffer, 1, 0, 4), (8, false));
        assert_eq!(rows.pos_at(&buffer, 1, 99, 4), (18, false));
        assert_eq!(rows.pos_at(&buffer, 99, 99, 4), (18, false));
    }

    #[test]
    fn without_wrapping_rows_are_lines() {
        let buffer = Buffer::from_text("one two three\n\tfour\n");
        let rows = Rows::default();
        assert_eq!(rows.len(&buffer), 3);
        assert_eq!(rows.first_of(2), 2);
        assert_eq!(rows.place(&buffer, 15, false, 4), (1, 4));
        assert_eq!(rows.pos_at(&buffer, 1, 4, 4), (15, false));
        assert_eq!(rows.get(&buffer, 1).end, 5);
    }

    #[test]
    fn wrapping_can_be_turned_off() {
        let (buffer, mut rows) = wrapped("one two three four", 10);
        assert!(!rows.set_columns(&buffer, Some(10), 4));
        assert!(rows.set_columns(&buffer, Some(12), 4));
        assert!(rows.set_columns(&buffer, None, 4));
        assert_eq!(rows.len(&buffer), 1);
    }

    #[test]
    fn huge_texts_are_not_wrapped() {
        let (buffer, rows) = {
            let buffer = Buffer::from_text(&"\n".repeat(MAX_LINES + 1));
            let mut rows = Rows::default();
            rows.set_columns(&buffer, Some(10), 4);
            (buffer, rows)
        };
        assert_eq!(rows.columns(), None);
        assert_eq!(rows.len(&buffer), MAX_LINES + 2);
    }

    #[test]
    fn edits_give_the_same_rows_as_wrapping_again() {
        const PIECES: [&str; 7] = [
            "",
            "x",
            " ",
            "\n",
            "one two three four five",
            "\tab\n\n    a longer line that wraps\n",
            "漢字",
        ];
        let (mut buffer, mut rows) = wrapped(&"some words in a line\n\tand more\n".repeat(20), 12);
        // A simple generator, so that a failure can be repeated.
        let mut seed = 7_u64;
        let mut random = |below: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as usize % below
        };
        for step in 0..400 {
            for _ in 0..1 + random(3) {
                let at = random(buffer.len_chars() + 1);
                let end = (at + random(30)).min(buffer.len_chars());
                let edit = Edit::new(at..end, PIECES[random(PIECES.len())]);
                buffer.apply(&[edit], &[], &[], EditKind::Other);
            }
            if step % 5 == 0 {
                drop(buffer.undo());
            }
            rows.sync(&buffer);
            let mut fresh = Rows::default();
            fresh.set_columns(&buffer, Some(12), 4);
            assert_eq!(rows.starts, fresh.starts, "step {step}");
            assert_eq!(rows.breaks, fresh.breaks, "step {step}");
        }
    }

    #[test]
    fn rows_that_are_out_of_date_do_no_harm() {
        let (mut buffer, rows) = wrapped("one two three four\nfive six seven eight", 10);
        let edit = Edit::new(3..buffer.len_chars(), "");
        buffer.apply(&[edit], &[], &[], EditKind::Other);
        for row in 0..6 {
            rows.pos_at(&buffer, row, 5, 4);
        }
        assert_eq!(rows.place(&buffer, 40, false, 4), (0, 3));
    }
}
