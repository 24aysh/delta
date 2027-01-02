//! The text editor widget: painting, mouse and keyboard handling for one view of a document.

use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use egui::emath::GuiRounding as _;
use egui::{
    Color32, CursorIcon, Event, EventFilter, Id, Key, Mesh, Modifiers, Painter, PointerButton,
    Pos2, Rect, Sense, Ui, Vec2, WidgetInfo, WidgetType, pos2, vec2,
};

use super::document::{Document, Drag, DragMode, Grid, MinimapKey, Reveal, View};
use super::draw::{self, Scrollbar};
use super::grid::{Line, Metrics, Style};
use super::problems::{self, Problem};
use super::snippets::{Trigger, Variables};
use super::suggest::{self, Accepted};
use super::theme::Theme;
use crate::core::buffer::{Buffer, Selection};
use crate::core::diff::ChangeKind;
use crate::core::editing::{self, Motion, char_cells};
use crate::core::settings::Settings;
use crate::core::snippet::Session;
use crate::core::syntax::{Highlighter, Span};
use crate::core::wrap::{Row, Rows};
use crate::lsp::Severity;

const SCROLLBAR: f32 = 14.0;
pub const MINIMAP: f32 = 110.0;
pub const MINIMAP_LINE: f32 = 2.0;
/// Columns that can be seen after the widest line.
const SPARE: usize = 5;
/// Columns beyond this are never painted.
const MAX_COLUMNS: usize = 20_000;

pub struct EditorCx<'a> {
    pub theme: &'a Theme,
    pub settings: &'a Settings,
    pub metrics: &'a Metrics,
    pub id: Id,
    pub find_matches: &'a [Range<usize>],
    pub find_current: Option<usize>,
    pub clipboard: &'a mut Clipboard,
    pub root: Option<&'a Path>,
    /// Characters after which a language server offers suggestions.
    pub triggers: &'a [char],
    /// Characters after which it explains the parameters of a call.
    pub call_triggers: &'a [char],
    pub problems: &'a [Problem],
    /// Text that leads somewhere when it is clicked while Ctrl is held.
    pub link: Option<Range<usize>>,
    /// A popup about the text is open, which Escape closes.
    pub popup: bool,
    /// The find box is open above this text. Escape closes it too, as soon as nothing else uses it.
    pub finding: bool,
}

/// The last text that was copied in Delta.
#[derive(Default)]
pub struct Clipboard {
    pub text: String,
    /// It was copied as whole lines, without a selection; pasting it inserts lines.
    pub lines: bool,
}

pub enum EditorEvent {
    ContextMenu(Pos2),
    /// The user typed or changed the text through the keyboard.
    Edited,
    /// Suggestions are wanted at the cursor.
    Suggest(Trigger),
    /// The current stop of a snippet has values to choose from.
    Choices,
    /// A suggestion of a language server was inserted.
    Accepted(Accepted),
    /// A char was typed after which the parameters of a call are explained.
    Call(char),
    /// The link was clicked.
    Follow,
    /// Closes the popups about the text.
    Dismiss,
    CloseFind,
}

struct Geometry {
    gutter: Rect,
    text: Rect,
    minimap: Option<Rect>,
    scrollbar: Rect,
    numbers_right: f32,
}

impl Geometry {
    fn new(rect: Rect, lines: usize, m: &Metrics, settings: &Settings) -> Self {
        let digits = (lines.max(1).ilog10() + 1).max(3) as f32;
        let numbers = if settings.line_numbers {
            digits * m.width
        } else {
            0.0
        };
        let gutter = m.height + numbers + 26.0;
        let minimap_width = if settings.minimap && rect.width() > 420.0 {
            MINIMAP
        } else {
            0.0
        };
        let scrollbar = rect.with_min_x(rect.right() - SCROLLBAR);
        let text_right = scrollbar.left() - minimap_width;
        Self {
            gutter: rect.with_max_x(rect.left() + gutter),
            text: Rect::from_min_max(
                pos2(rect.left() + gutter, rect.top()),
                pos2(text_right.max(rect.left() + gutter), rect.bottom()),
            ),
            minimap: (minimap_width > 0.0).then(|| {
                Rect::from_min_max(
                    pos2(text_right, rect.top()),
                    pos2(scrollbar.left(), rect.bottom()),
                )
            }),
            numbers_right: rect.left() + m.height + numbers,
            scrollbar,
        }
    }
}

pub fn show(
    ui: &mut Ui,
    rect: Rect,
    doc: &mut Document,
    view: &mut View,
    cx: &mut EditorCx<'_>,
) -> Vec<EditorEvent> {
    let mut events = Vec::new();
    let theme = cx.theme;
    let m = cx.metrics;
    let tab = doc.indent.size;
    let time = ui.input(|i| i.time);
    view.cursors.sync(&doc.buffer);

    let geo = Geometry::new(rect, doc.buffer.len_lines(), m, cx.settings);
    // One pixel more than the cursor needs at the end of a full row.
    let columns = ((geo.text.width() - 3.0) / m.width) as usize;
    let columns = cx.settings.word_wrap.then_some(columns);
    wrap(&doc.buffer, view, columns, tab, m);
    let response = ui.interact(geo.gutter.union(geo.text), cx.id, Sense::click_and_drag());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, "Editor content"));
    let focused = response.has_focus();
    if focused {
        let filter = EventFilter {
            tab: true,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        };
        ui.memory_mut(|mem| mem.set_focus_lock_filter(cx.id, filter));
        let before = doc.buffer.version();
        let head = view.cursors.primary();
        handle_keyboard(ui, geo.text, doc, view, cx, &mut events);
        view.rows.sync(&doc.buffer);
        if doc.buffer.version() != before {
            events.push(EditorEvent::Edited);
        }
        if view.cursors.primary() != head || doc.buffer.version() != before {
            view.active_at = time;
        }
        view.note_cursors(doc.buffer.version());
    } else {
        view.suggest = None;
        view.preedit.clear();
    }
    if let Some(snippet) = &mut view.snippet
        && !(snippet.sync(&doc.buffer) && snippet.holds(&view.cursors))
    {
        view.snippet = None;
    }

    let grid = Grid {
        text: geo.text,
        scroll: view.shift(),
        cell: vec2(m.width, m.height),
        tab,
    };
    if handle_mouse(
        ui,
        &response,
        &geo,
        &grid,
        doc,
        view,
        cx.link.as_ref(),
        time,
    ) {
        events.push(EditorEvent::Follow);
    }
    if response.secondary_clicked()
        && let Some(pos) = response.interact_pointer_pos()
    {
        events.push(EditorEvent::ContextMenu(pos));
    }
    if response.hovered() {
        let over_text = ui
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|p| geo.text.contains(p));
        if over_text {
            let on_link = cx.link.is_some();
            ui.set_cursor_icon(if on_link {
                CursorIcon::PointingHand
            } else {
                CursorIcon::Text
            });
        }
    }

    // ----- scrolling ----------------------------------------------------------------------------
    let row_count = view.rows.len(&doc.buffer);
    let content_height = (row_count.saturating_sub(1)) as f32 * m.height + rect.height();
    let mut wheel = draw::wheel(ui, rect);
    if ui.input(|i| i.modifiers.alt) {
        wheel *= 5.0;
    }
    view.scroll.y -= wheel.y;
    // Not left to the scrollbar, which only comes after the text: it would jump back and forth.
    let wrapped = view.rows.columns().is_some();
    let content_width = |view: &View| {
        if wrapped {
            0.0
        } else {
            (view.widest + SPARE) as f32 * m.width
        }
    };
    if wrapped {
        view.scroll.x = 0.0;
    }
    let side = content_width(view) - geo.text.width();
    view.stretch
        .scroll(ui, rect, &mut view.scroll.x, -wheel.x, side);
    if wheel != Vec2::ZERO {
        view.suggest = None;
    }
    if let Some(how) = view.reveal.take() {
        scroll_to_cursor(how, &doc.buffer, view, &geo, m, tab);
    }
    let bar = Scrollbar {
        vertical: true,
        content: content_height,
        viewport: rect.height(),
    };
    // Clamp before painting; the bar itself is painted last.
    view.scroll.y = view
        .scroll
        .y
        .clamp(0.0, (content_height - rect.height()).max(0.0));
    let shift = view.shift();
    view.grid = Some(Grid {
        scroll: shift,
        ..grid
    });
    let first = (view.scroll.y / m.height) as usize;
    let last = (first + (rect.height() / m.height) as usize + 2).min(row_count);
    let visible = first..last;
    let visible_rows: Vec<Row> = visible
        .clone()
        .map(|row| view.rows.get(&doc.buffer, row))
        .collect();
    let visible_lines =
        visible_rows.first().map_or(0, |r| r.line)..visible_rows.last().map_or(0, |r| r.line + 1);

    // ----- syntax -------------------------------------------------------------------------------
    let minimap = geo.minimap.map(|map| Minimap {
        id: cx.id,
        rect: map,
        text: rect,
        rows: row_count,
        total: content_height / m.height,
        metrics: m,
        theme,
    });
    let minimap_rows = minimap.as_ref().map(|map| map.range(view.scroll.y));
    let parse_until = minimap_rows.as_ref().map_or(0, |r| {
        view.rows.get(&doc.buffer, r.end.saturating_sub(1)).line + 1
    });
    let parse_until = parse_until.max(visible_lines.end);
    if doc.highlighter.advance(
        &doc.buffer,
        &theme.tokens,
        parse_until,
        Duration::from_millis(6),
    ) {
        ui.ctx().request_repaint();
    }

    // ----- painting -----------------------------------------------------------------------------
    draw::fill(ui.painter(), rect, theme.editor_bg);
    let y_of = |row: usize| (rect.top() + row as f32 * m.height - view.scroll.y).round();
    let text_painter = ui.painter_at(geo.text.expand2(vec2(1.0, 0.0)));
    // On whole pixels, or the text and what is painted around it would round differently.
    let x0 = (geo.text.left() - shift.x).round_to_pixels(ui.pixels_per_point());
    let first_column = (shift.x / m.width) as usize;
    let columns = first_column..first_column + (geo.text.width() / m.width) as usize + 2;
    let primary = view.cursors.primary();
    let primary_line = doc.buffer.line_of(primary.head);
    // The cell of a cursor, if it is not scrolled out of view.
    let cell_of = |pos: usize, row_end: bool| {
        let (row, column) = view.rows.place(&doc.buffer, pos, row_end, tab);
        let corner = pos2(x0 + column as f32 * m.width, y_of(row));
        (row, Rect::from_min_size(corner, vec2(m.width, m.height)))
    };

    if focused && !view.cursors.has_selection() && visible_lines.contains(&primary_line) {
        let row = Rect::from_min_max(
            pos2(
                geo.gutter.left(),
                y_of(view.rows.first_of(primary_line)).max(rect.top() - m.height),
            ),
            pos2(
                geo.text.right(),
                y_of(view.rows.first_of(primary_line + 1)).min(rect.bottom() + m.height),
            ),
        );
        draw::border_top(ui.painter(), row, theme.line_border);
        draw::border_bottom(ui.painter(), row, theme.line_border);
    }

    // The visible parts of a range, one for each row, and whether the range goes on after the end
    // of the line.
    let (buffer, y_at) = (&doc.buffer, &y_of);
    // What of each row is between the left and the right edge. Counting the columns of a very long
    // line from its start for each match in it would take seconds.
    let shown: Vec<Shown> = visible_rows
        .iter()
        .map(|row| Shown::new(buffer, row, &columns, tab))
        .collect();
    let parts_of = |range: Range<usize>| {
        let from = view.rows.row_of(buffer, range.start, false);
        // A range that ends where a row wraps has nothing on the next one.
        let to = view.rows.row_of(buffer, range.end, !range.is_empty());
        let shown = &shown;
        let rows = visible_rows.iter().enumerate();
        let rows = rows.map(move |(i, row)| (first + i, row, &shown[i]));
        rows.filter(move |(index, ..)| (from..=to).contains(index))
            .map(move |(index, row, shown)| {
                let line = buffer.line_start(row.line);
                let start = range.start.max(line + row.start);
                let end = range.end.min(line + row.end).max(start);
                let x = |pos| x0 + shown.column(buffer, pos, tab) as f32 * m.width;
                let y = y_at(index);
                let r = Rect::from_min_max(pos2(x(start), y), pos2(x(end), y + m.height));
                (r, row.last && range.end > line + row.end)
            })
    };
    // Whether there can be something of a range in the window.
    let is_shown = |range: &Range<usize>| {
        let after = shown.partition_point(|s| s.range.end < range.start);
        shown.get(after).is_some_and(|s| s.range.start <= range.end)
    };
    let paint_range = |range: Range<usize>, color: Color32, eol: bool, radius: f32| {
        for (mut r, goes_on) in parts_of(range) {
            if eol && goes_on {
                r.max.x += m.width * 0.7;
            }
            text_painter.rect_filled(r, radius, color);
        }
    };

    let edge = |row: Option<&Row>, at: fn(&Row) -> usize| {
        row.map_or(0, |row| doc.buffer.line_start(row.line) + at(row))
    };
    let offsets = edge(visible_rows.first(), |r| r.start)..edge(visible_rows.last(), |r| r.end);
    let from = cx.find_matches.partition_point(|r| r.end < offsets.start);
    for (i, range) in cx.find_matches.iter().enumerate().skip(from) {
        if range.start > offsets.end {
            break;
        }
        if !is_shown(range) {
            continue;
        }
        let color = if cx.find_current == Some(i) {
            theme.find_match
        } else {
            theme.find_other
        };
        paint_range(range.clone(), color, false, 2.0);
    }
    if cx.find_matches.is_empty() {
        for range in similar_words(
            &doc.buffer,
            primary,
            &visible_lines,
            view.cursors.all().len(),
        ) {
            let color = if primary.is_empty() {
                theme.word_highlight
            } else {
                theme.selection_highlight
            };
            paint_range(range, color, false, 0.0);
        }
    }
    let selection_color = if focused {
        theme.selection
    } else {
        theme.selection_inactive
    };
    for sel in view.cursors.all().iter().filter(|s| !s.is_empty()) {
        if is_shown(&sel.range()) {
            paint_range(sel.range(), selection_color, true, 3.0);
        }
    }

    for (_, range) in view.snippet.iter().flat_map(Session::ranges) {
        if is_shown(range) {
            // An empty stop still shows as a thin mark.
            paint_range(range.clone(), theme.snippet_stop, range.is_empty(), 2.0);
        }
    }

    paint_indent_guides(
        &text_painter,
        doc,
        visible.start,
        &visible_rows,
        primary_line,
        x0,
        &y_of,
        m,
        theme,
    );

    if focused
        && view.cursors.all().len() == 1
        && primary.is_empty()
        && let Some((a, b)) = editing::matching_bracket(&doc.buffer, primary.head)
    {
        for pos in [a, b] {
            let (row, r) = cell_of(pos, false);
            if visible.contains(&row) {
                text_painter.rect_filled(r, 0.0, theme.bracket_bg);
                draw::outline(&text_painter, r, 0.0, theme.bracket_border);
            }
        }
    }

    let mut widest = 0;
    for (index, row) in visible.clone().zip(&visible_rows) {
        let origin = pos2(x0, y_of(index));
        let width = paint_row(
            &text_painter,
            m,
            &doc.buffer,
            &doc.highlighter,
            row,
            origin,
            &columns,
            tab,
            theme,
        );
        widest = widest.max(width);
    }

    for problem in cx.problems {
        if problem.range.start > offsets.end {
            break;
        }
        if problem.range.end < offsets.start || !is_shown(&problem.range) {
            continue;
        }
        if problem.inner.unnecessary {
            paint_range(
                problem.range.clone(),
                theme.editor_bg.gamma_multiply(0.45),
                false,
                0.0,
            );
        }
        for (part, _) in parts_of(problem.range.clone()) {
            let (from, to) = (part.left(), part.right());
            if problem.inner.deprecated {
                let y = part.top() + m.height * 0.55;
                let r = Rect::from_min_max(pos2(from, y), pos2(to, y + 1.0));
                text_painter.rect_filled(r, 0.0, theme.editor_fg.gamma_multiply(0.7));
            }
            if problem.inner.severity != Severity::Hint {
                let (_, color) = problems::severity_icon(problem.inner.severity, theme);
                problems::squiggle(&text_painter, from, to, part.bottom() - 1.0, color);
            }
        }
    }
    if let Some(link) = &cx.link {
        for (part, _) in parts_of(link.clone()) {
            let y = part.bottom() - 2.0;
            let r = Rect::from_min_max(pos2(part.left(), y), pos2(part.right(), y + 1.0));
            text_painter.rect_filled(r, 0.0, theme.link);
        }
    }

    paint_gutter(
        ui.painter(),
        &geo,
        doc,
        view,
        &visible_lines,
        &y_of,
        cx,
        focused,
    );

    // ----- cursors ------------------------------------------------------------------------------
    let window_focused = ui.input(|i| i.focused);
    if focused && window_focused {
        let phase = (time - view.active_at).rem_euclid(1.0);
        let blink = cx.settings.cursor_blink;
        if blink {
            let next = if phase < 0.5 {
                0.5 - phase
            } else {
                1.0 - phase
            };
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(next + 0.01));
        }
        if !blink || phase < 0.5 {
            let is_visible = |sel: &&Selection| is_shown(&(sel.head..sel.head));
            for sel in view.cursors.all().iter().filter(is_visible) {
                let (row, cell) = cell_of(sel.head, sel.row_end);
                if visible.contains(&row) {
                    let corner = pos2(cell.left().round(), cell.top());
                    let r = Rect::from_min_size(corner, vec2(2.0, m.height));
                    text_painter.rect_filled(r, 0.0, theme.cursor);
                }
            }
        }
    }
    let caret = cell_of(primary.head, primary.row_end).1.min;
    if focused {
        ui.output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                rect: geo.text,
                cursor_rect: Rect::from_min_size(caret, vec2(1.0, m.height)),
                should_interrupt_composition: false,
            });
        });
        if !view.preedit.is_empty() {
            let galley =
                text_painter.layout_no_wrap(view.preedit.clone(), m.font.clone(), theme.editor_fg);
            let r = Rect::from_min_size(caret, vec2(galley.size().x, m.height));
            text_painter.rect_filled(r, 0.0, theme.editor_bg);
            draw::border_bottom(&text_painter, r, theme.editor_fg);
            text_painter.galley(caret, galley, theme.editor_fg);
        }
    }

    if !wrapped {
        view.widest = view.widest.max(widest);
    }
    if view.scroll.x > 0.0 {
        // Soft edge that shows there is text to the left.
        let edge = Rect::from_min_size(geo.text.left_top(), vec2(4.0, rect.height()));
        draw::fill(
            ui.painter(),
            edge.with_max_x(edge.left() + 1.0),
            theme.shadow,
        );
    }

    if let (Some(map), Some(range)) = (minimap, minimap_rows) {
        let key = MinimapKey {
            doc: doc.id,
            generation: doc.highlighter.generation(),
            version: doc.buffer.version(),
            columns: view.rows.columns(),
            first: range.start,
            rect: map.rect,
            dark: theme.dark,
        };
        let (rows, corner) = (&view.rows, map.rect.min);
        // Not part of the mesh that is kept: they change without the text.
        let marks = minimap_marks(&range, map.rect, doc, rows, cx.problems, theme);
        ui.painter_at(map.rect).add(marks);
        map.show(ui, &mut view.scroll.y, &mut view.minimap, key, |range| {
            let mut mesh = Mesh::default();
            for (i, index) in range.enumerate() {
                let row = rows.get(&doc.buffer, index);
                let at = (corner.x, corner.y + i as f32 * MINIMAP_LINE);
                add_ink(
                    &mut mesh,
                    &row,
                    &doc.buffer,
                    &doc.highlighter,
                    at,
                    tab,
                    theme,
                );
            }
            mesh
        });
    }

    // ----- scrollbars ---------------------------------------------------------------------------
    draw::border_left(ui.painter(), geo.scrollbar, theme.ruler_border);
    paint_ruler(ui.painter(), geo.scrollbar, doc, view, cx);
    bar.show(
        ui,
        cx.id.with("v"),
        geo.scrollbar,
        &mut view.scroll.y,
        theme,
    );
    let track = Rect::from_min_max(
        pos2(geo.text.left(), geo.text.bottom() - 12.0),
        geo.text.right_bottom(),
    );
    let bar = Scrollbar {
        vertical: false,
        content: content_width(view),
        viewport: geo.text.width(),
    };
    bar.show(ui, cx.id.with("h"), track, &mut view.scroll.x, theme);

    if focused && geo.text.expand(1.0).contains(caret) {
        let place = suggest::Place {
            id: cx.id,
            caret,
            cell: m.width,
            line_height: m.height,
            font_size: cx.settings.font_size,
            theme,
        };
        let clicked = view
            .suggest
            .as_mut()
            .is_some_and(|s| suggest::show(ui, s, &place));
        if clicked {
            accept(doc, view, cx, &mut events);
            ui.memory_mut(|mem| mem.request_focus(cx.id));
        }
    }
    events
}

/// Spreads the lines over rows. The text at the top stays there when the width changes.
fn wrap(buffer: &Buffer, view: &mut View, columns: Option<usize>, tab: usize, m: &Metrics) {
    view.rows.sync(buffer);
    let y = view.scroll.y / m.height;
    let row = view.rows.get(buffer, y as usize);
    if view.rows.set_columns(buffer, columns, tab) {
        let top = buffer.line_start(row.line) + row.start;
        let row = view.rows.row_of(buffer, top, false);
        view.scroll.y = (row as f32 + y.fract()) * m.height;
    }
}

/// Inserts the selected suggestion.
fn accept(doc: &mut Document, view: &mut View, cx: &EditorCx<'_>, events: &mut Vec<EditorEvent>) {
    let variables = Variables::new(doc, view, cx.root, &cx.clipboard.text);
    let accepted = suggest::accept(doc, view, &|name| variables.get(name));
    events.extend(accepted.map(EditorEvent::Accepted));
    if view
        .snippet
        .as_ref()
        .is_some_and(|s| !s.choices().is_empty())
    {
        events.push(EditorEvent::Choices);
    }
    view.reveal(Reveal::Minimal);
}

fn scroll_to_cursor(
    how: Reveal,
    buffer: &Buffer,
    view: &mut View,
    geo: &Geometry,
    m: &Metrics,
    tab: usize,
) {
    let primary = view.cursors.primary();
    let (row, column) = view.rows.place(buffer, primary.head, primary.row_end, tab);
    let y = row as f32 * m.height;
    let height = geo.text.height();
    let hidden = y < view.scroll.y || y + m.height > view.scroll.y + height;
    match how {
        Reveal::Center if hidden => view.scroll.y = y - (height - m.height) / 2.0,
        Reveal::Center => {}
        Reveal::Minimal => {
            let low = (y + 2.0 * m.height - height).min(y);
            view.scroll.y = view.scroll.y.clamp(low, y);
        }
    }
    if view.rows.columns().is_some() {
        return;
    }
    let x = column as f32 * m.width;
    let margin = 4.0 * m.width;
    let low = (x + margin - geo.text.width()).max(0.0);
    view.scroll.x = view.scroll.x.clamp(low, (x - margin).max(low));
    if x + margin < geo.text.width() {
        view.scroll.x = view.scroll.x.min((x - margin).max(0.0));
    }
}

/// The part of a row that is between the left and the right edge of the window.
struct Shown {
    /// The chars, counted from the start of the text.
    range: Range<usize>,
    /// The columns where they begin and end.
    from: usize,
    to: usize,
    /// The column of the first one in the unwrapped line, on which tabs depend.
    column: usize,
}

impl Shown {
    fn new(buffer: &Buffer, row: &Row, columns: &Range<usize>, tab: usize) -> Self {
        let start = buffer.line_start(row.line);
        let mut this = Self {
            range: start + row.start..start + row.start,
            from: row.indent,
            to: row.indent,
            column: row.column,
        };
        let text = buffer.rope().slice(start + row.start..start + row.end);
        for c in text.chars() {
            let cells = editing::char_cells(c, this.column + this.to - this.from, tab);
            if this.to + cells < columns.start {
                this.from += cells;
                this.column += cells;
                this.range.start += 1;
            }
            this.to += cells;
            this.range.end += 1;
            if this.to > columns.end {
                break;
            }
        }
        this
    }

    /// The column of a char, or of the edge that it is behind.
    fn column(&self, buffer: &Buffer, pos: usize, tab: usize) -> usize {
        if pos >= self.range.end {
            return self.to;
        }
        let start = self.range.start;
        let text = buffer.rope().slice(start..pos.max(start));
        let end = text.chars().fold(self.column, |column, c| {
            column + editing::char_cells(c, column, tab)
        });
        self.from + end - self.column
    }
}

/// Paints a whole line, however long it is, and returns its width in columns.
#[expect(clippy::too_many_arguments, reason = "plain painting parameters")]
pub fn paint_line(
    painter: &Painter,
    m: &Metrics,
    buffer: &Buffer,
    highlighter: &Highlighter,
    line: usize,
    origin: Pos2,
    columns: &Range<usize>,
    tab: usize,
    theme: &Theme,
) -> usize {
    let row = Rows::default().get(buffer, line);
    paint_row(
        painter,
        m,
        buffer,
        highlighter,
        &row,
        origin,
        columns,
        tab,
        theme,
    )
}

/// Paints the part of a line that is on one row, and returns where it ends, in columns.
#[expect(clippy::too_many_arguments, reason = "plain painting parameters")]
fn paint_row(
    painter: &Painter,
    m: &Metrics,
    buffer: &Buffer,
    highlighter: &Highlighter,
    row: &Row,
    origin: Pos2,
    columns: &Range<usize>,
    tab: usize,
    theme: &Theme,
) -> usize {
    let mut out = Line::new(m);
    // Tabs need the column in the unwrapped line.
    let mut column = row.column;
    for (c, span) in spanned(buffer, highlighter, row) {
        let cells = char_cells(c, column, tab);
        let at = column - row.column + row.indent;
        if at + cells >= columns.start && c != '\t' {
            let style = span.map_or(Style::plain(theme.editor_fg), |s| Style {
                color: s
                    .color
                    .map_or(theme.editor_fg, |[r, g, b]| Color32::from_rgb(r, g, b)),
                bold: s.bold,
                italic: s.italic,
                underline: s.underline,
                strike: false,
            });
            out.push(at, c, cells, style);
        }
        column += cells;
        if at + cells > columns.end.min(MAX_COLUMNS) {
            // The rest is out of view, but the total width matters for the scrollbar.
            column += (row.end - row.start).saturating_sub(at + cells);
            break;
        }
    }
    out.paint(painter, origin);
    column - row.column + row.indent
}

/// The chars of a row, each with the span that it belongs to.
fn spanned<'a>(
    buffer: &'a Buffer,
    highlighter: &'a Highlighter,
    row: &Row,
) -> impl Iterator<Item = (char, Option<&'a Span>)> {
    let mut spans = highlighter.spans(row.line).iter();
    let mut span = spans.next();
    let mut left = span.map_or(0, |s| s.len as usize);
    let mut skip = row.start;
    let start = buffer.line_start(row.line);
    let text = buffer.rope().slice(start + row.start..start + row.end);
    text.chars().map(move |c| {
        while span.is_some() && left <= skip {
            skip -= left;
            span = spans.next();
            left = span.map_or(0, |s| s.len as usize);
        }
        left = left.saturating_sub(skip + 1);
        skip = 0;
        (c, span)
    })
}

/// Other occurrences of the word under the cursor, or of the selected text.
fn similar_words(
    buffer: &Buffer,
    primary: Selection,
    visible: &Range<usize>,
    cursors: usize,
) -> Vec<Range<usize>> {
    let (range, whole_word) = if primary.is_empty() {
        (editing::short_word_at(buffer, primary.head), true)
    } else {
        (primary.range(), false)
    };
    if range.is_empty() || range.len() > 200 || cursors > 1 {
        return Vec::new();
    }
    let needle = buffer.slice(range.clone());
    if needle.contains('\n') || needle.trim().is_empty() {
        return Vec::new();
    }
    let len = range.len();
    let mut out = Vec::new();
    for line in visible.clone() {
        let text = buffer.line_text(line);
        if text.len() > 10_000 {
            continue;
        }
        let start = buffer.line_start(line);
        for (byte, _) in text.match_indices(&needle) {
            let at = start + text[..byte].chars().count();
            let boundary = |p: Option<usize>| {
                p.and_then(|p| buffer.char_at(p))
                    .is_none_or(|c| !editing::is_word(c))
            };
            let whole = boundary(at.checked_sub(1)) && boundary(Some(at + len));
            if (!whole_word || whole) && (whole_word || at != range.start) {
                out.push(at..at + len);
            }
        }
    }
    out
}

#[expect(clippy::too_many_arguments, reason = "plain painting parameters")]
fn paint_indent_guides(
    painter: &Painter,
    doc: &Document,
    first: usize,
    rows: &[Row],
    cursor_line: usize,
    x0: f32,
    y_of: &impl Fn(usize) -> f32,
    m: &Metrics,
    theme: &Theme,
) {
    let size = doc.indent.size.max(1);
    let lines = doc.buffer.len_lines();
    let visible = rows.first().map_or(0, |r| r.line)..rows.last().map_or(0, |r| r.line + 1);
    let own = |line: usize| -> Option<usize> {
        let mut column = 0;
        for c in doc.buffer.rope().line(line).chars() {
            match c {
                ' ' | '\t' => column += char_cells(c, column, size),
                '\n' => return None,
                _ => return Some(column),
            }
        }
        None
    };
    // Blank lines continue the guides of the block around them.
    let near = |mut range: Box<dyn Iterator<Item = usize>>| range.find_map(own).unwrap_or(0);
    let indent = |line: usize| {
        own(line).unwrap_or_else(|| {
            let above = near(Box::new((line.saturating_sub(100)..line).rev()));
            let below = near(Box::new(line + 1..lines.min(line + 100)));
            above.min(below)
        })
    };
    let here = indent(cursor_line);
    let opens = cursor_line + 1 < lines && indent(cursor_line + 1) > here;
    let active = if opens {
        Some(here / size)
    } else {
        here.div_ceil(size).checked_sub(1)
    };
    let active_lines = active.map(|level| {
        let inside = |line: usize| indent(line) > level * size;
        let (mut top, mut bottom) = (cursor_line, cursor_line);
        if opens {
            top += 1;
            bottom += 1;
        }
        while top > visible.start && inside(top - 1) {
            top -= 1;
        }
        while bottom + 1 < visible.end && inside(bottom + 1) {
            bottom += 1;
        }
        top..bottom + 1
    });
    for (i, row) in rows.iter().enumerate() {
        let line = row.line;
        let mut columns = indent(line);
        if row.continues() {
            // Rows without room for the indentation have text there.
            columns = columns.min(row.indent);
        }
        let y = y_of(first + i);
        for level in 0..columns.div_ceil(size) {
            let lit =
                active == Some(level) && active_lines.as_ref().is_some_and(|r| r.contains(&line));
            let color = if lit {
                theme.indent_guide_active
            } else {
                theme.indent_guide
            };
            let x = (x0 + (level * size) as f32 * m.width).round();
            let r = Rect::from_min_size(pos2(x, y), vec2(1.0, m.height));
            painter.rect_filled(r, 0.0, color);
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "plain painting parameters")]
fn paint_gutter(
    painter: &Painter,
    geo: &Geometry,
    doc: &Document,
    view: &View,
    visible: &Range<usize>,
    y_of: &impl Fn(usize) -> f32,
    cx: &EditorCx<'_>,
    focused: bool,
) {
    let (m, theme) = (cx.metrics, cx.theme);
    if cx.settings.line_numbers {
        let active: Vec<usize> = view
            .cursors
            .all()
            .iter()
            .map(|s| doc.buffer.line_of(s.head))
            .collect();
        for line in visible.clone() {
            let lit = focused && active.contains(&line);
            let color = if lit {
                theme.line_number_active
            } else {
                theme.line_number
            };
            let number = (line + 1).to_string();
            let x = geo.numbers_right - number.len() as f32 * m.width;
            let mut out = Line::new(m);
            for (i, c) in number.chars().enumerate() {
                out.push(i, c, 1, Style::plain(color));
            }
            out.paint(painter, pos2(x, y_of(view.rows.first_of(line))));
        }
    }
    let x = geo.numbers_right + 7.0;
    for change in &doc.changes {
        if change.end < visible.start || change.start > visible.end {
            continue;
        }
        let from = y_of(view.rows.first_of(change.start));
        match change.kind {
            ChangeKind::Deleted => {
                let tip = vec![
                    pos2(x, from - 4.0),
                    pos2(x + 5.0, from),
                    pos2(x, from + 4.0),
                ];
                painter.add(egui::Shape::convex_polygon(
                    tip,
                    theme.gutter_deleted,
                    egui::Stroke::NONE,
                ));
            }
            kind => {
                let color = if kind == ChangeKind::Added {
                    theme.gutter_added
                } else {
                    theme.gutter_modified
                };
                let r = Rect::from_min_max(
                    pos2(x, from),
                    pos2(x + 3.0, y_of(view.rows.first_of(change.end))),
                );
                painter.rect_filled(r, 0.0, color);
            }
        }
    }
}

fn paint_ruler(painter: &Painter, rect: Rect, doc: &Document, view: &View, cx: &EditorCx<'_>) {
    let theme = cx.theme;
    let rows = &view.rows;
    let count = rows.len(&doc.buffer).max(1) as f32;
    let y_of = |row: usize| rect.top() + (row as f32 / count) * rect.height();
    let mark = |from: usize, to: usize, x: Range<f32>, color: Color32| {
        let top = y_of(from);
        let bottom = y_of(to).max(top + 3.0);
        let r = Rect::from_min_max(
            pos2(rect.left() + x.start, top),
            pos2(rect.left() + x.end, bottom),
        );
        painter.rect_filled(r, 0.0, color);
    };
    for change in &doc.changes {
        let color = match change.kind {
            ChangeKind::Added => theme.gutter_added,
            ChangeKind::Modified => theme.gutter_modified,
            ChangeKind::Deleted => theme.gutter_deleted,
        };
        mark(
            rows.first_of(change.start),
            rows.first_of(change.end),
            1.0..5.0,
            color.gamma_multiply(0.6),
        );
    }
    let mut previous = usize::MAX;
    for range in cx.find_matches.iter().take(5_000) {
        let row = rows.row_of(&doc.buffer, range.start, false);
        if row != previous {
            mark(
                row,
                row,
                5.0..10.0,
                Color32::from_rgba_unmultiplied(0xD1, 0x86, 0x16, 0x7E),
            );
            previous = row;
        }
    }
    for problem in cx
        .problems
        .iter()
        .filter(|p| p.inner.severity <= Severity::Warning)
    {
        let (_, color) = problems::severity_icon(problem.inner.severity, theme);
        let row = rows.first_of(problem.line);
        mark(row, row, 10.0..14.0, color);
    }
    let primary = view.cursors.primary();
    let y = y_of(rows.row_of(&doc.buffer, primary.head, primary.row_end));
    let r = Rect::from_min_size(pos2(rect.left() + 1.0, y), vec2(rect.width() - 1.0, 2.0));
    painter.rect_filled(r, 0.0, theme.cursor.gamma_multiply(0.6));
}

// ----- minimap ----------------------------------------------------------------------------------

/// The minimap of a text, or of a comparison.
pub struct Minimap<'a> {
    pub id: Id,
    pub rect: Rect,
    /// Where the text is.
    pub text: Rect,
    pub rows: usize,
    /// How far the text can be scrolled, counted in rows and including the last page.
    pub total: f32,
    pub metrics: &'a Metrics,
    pub theme: &'a Theme,
}

impl Minimap<'_> {
    /// Rows shown in the minimap. It scrolls proportionally when the file is taller than the map.
    pub fn range(&self, scroll: f32) -> Range<usize> {
        let fits = (self.rect.height() / MINIMAP_LINE) as usize;
        if self.rows <= fits {
            return 0..self.rows;
        }
        let height = self.metrics.height;
        let max_scroll = (self.total * height - self.text.height()).max(1.0);
        let first = (scroll / max_scroll * (self.total - fits as f32)) as usize;
        let first = first.min(self.rows - 1);
        first..(first + fits).min(self.rows)
    }

    /// Paints what `mesh` returns, unless nothing has changed, and scrolls with the mouse.
    pub fn show(
        &self,
        ui: &Ui,
        scroll: &mut f32,
        cache: &mut Option<(MinimapKey, Arc<Mesh>)>,
        key: MinimapKey,
        mesh: impl FnOnce(Range<usize>) -> Mesh,
    ) {
        let (map, theme, height) = (self.rect, self.theme, self.metrics.height);
        let range = self.range(*scroll);
        let cached = cache.as_ref().filter(|(k, _)| *k == key);
        let mesh = match cached {
            Some((_, mesh)) => Arc::clone(mesh),
            None => {
                let mesh = Arc::new(mesh(range.clone()));
                *cache = Some((key, Arc::clone(&mesh)));
                mesh
            }
        };
        let painter = ui.painter_at(map);
        let response = ui.interact(map, self.id.with("minimap"), Sense::click_and_drag());

        let top_row = *scroll / height;
        let page = self.text.height() / height;
        let slider = Rect::from_min_size(
            pos2(
                map.left(),
                map.top() + (top_row - range.start as f32) * MINIMAP_LINE,
            ),
            vec2(map.width(), page * MINIMAP_LINE),
        );
        painter.add(egui::Shape::mesh(mesh));
        if ui.rect_contains_pointer(map) || response.dragged() {
            let color = if response.hovered() {
                theme.minimap_slider_hover
            } else {
                theme.minimap_slider
            };
            painter.rect_filled(slider, 0.0, color);
        }
        if let Some(pos) = response.interact_pointer_pos() {
            let shown = (range.len() as f32 * MINIMAP_LINE).max(1.0);
            let target = if response.drag_started() || response.clicked() {
                range.start as f32 + (pos.y - map.top()) / MINIMAP_LINE - page / 2.0
            } else {
                let by = response.drag_delta().y / shown * self.rows as f32;
                top_row + by
            };
            *scroll = (target * height).max(0.0);
        }
    }
}

/// Lines with changes, warnings and errors in the part of a text that a minimap shows. They are
/// colored over the whole width, because two pixels of text are easily missed.
fn minimap_marks(
    range: &Range<usize>,
    map: Rect,
    doc: &Document,
    rows: &Rows,
    problems: &[Problem],
    theme: &Theme,
) -> Mesh {
    const BAR: f32 = 3.0;
    let mut mesh = Mesh::default();
    let mut mark = |from: usize, to: usize, width: f32, color: Color32| {
        let to = to.max(from + 1);
        if from >= range.end || to <= range.start {
            return;
        }
        let y_of = |row: usize| map.top() + (row - range.start) as f32 * MINIMAP_LINE;
        let part = Rect::from_min_max(
            pos2(map.left(), y_of(from.max(range.start))),
            pos2(map.left() + width, y_of(to.min(range.end))),
        );
        mesh.add_colored_rect(part, color);
    };
    for change in &doc.changes {
        let color = match change.kind {
            ChangeKind::Added => theme.gutter_added,
            ChangeKind::Modified => theme.gutter_modified,
            ChangeKind::Deleted => theme.gutter_deleted,
        };
        let (from, to) = (rows.first_of(change.start), rows.first_of(change.end));
        mark(from, to, map.width(), color.gamma_multiply(0.25));
        mark(from, to, BAR, color);
    }
    // Errors come last, so that no warning in the same line hides them.
    for (severity, color) in [
        (Severity::Warning, theme.minimap_warning),
        (Severity::Error, theme.minimap_error),
    ] {
        for problem in problems.iter().filter(|p| p.inner.severity == severity) {
            let (from, to) = (rows.first_of(problem.line), rows.first_of(problem.line + 1));
            mark(from, to, map.width(), color);
        }
    }
    mesh
}

/// Adds one row of text to a minimap, as bars in the colors of the text.
pub fn add_ink(
    mesh: &mut Mesh,
    row: &Row,
    buffer: &Buffer,
    highlighter: &Highlighter,
    (left, y): (f32, f32),
    tab: usize,
    theme: &Theme,
) {
    let max = (MINIMAP - 6.0) as usize;
    let mut column = row.indent;
    // Start column and color of the current run of ink.
    let mut run: Option<(usize, Color32)> = None;
    let mut close = |run: &mut Option<(usize, Color32)>, end: usize| {
        if let Some((start, color)) = run.take() {
            let x = left + 4.0;
            mesh.add_colored_rect(
                Rect::from_min_max(
                    pos2(x + start as f32, y),
                    pos2(x + end as f32, y + MINIMAP_LINE * 0.75),
                ),
                color,
            );
        }
    };
    for (c, span) in spanned(buffer, highlighter, row) {
        if column >= max {
            break;
        }
        let color = span
            .and_then(|s| s.color)
            .map_or(theme.editor_fg, |[r, g, b]| Color32::from_rgb(r, g, b))
            .gamma_multiply(0.5);
        if c.is_whitespace() {
            close(&mut run, column);
        } else if run.is_none_or(|(_, current)| current != color) {
            close(&mut run, column);
            run = Some((column, color));
        }
        let in_line = column - row.indent + row.column;
        column += char_cells(c, in_line, tab);
    }
    close(&mut run, column.min(max));
}

// ----- mouse ------------------------------------------------------------------------------------

/// Returns whether the link was clicked.
#[expect(clippy::too_many_arguments, reason = "plain event parameters")]
fn handle_mouse(
    ui: &Ui,
    response: &egui::Response,
    geo: &Geometry,
    grid: &Grid,
    doc: &Document,
    view: &mut View,
    link: Option<&Range<usize>>,
    time: f64,
) -> bool {
    let buffer = &doc.buffer;
    let (pressed, secondary, pointer, mods) = ui.input(|i| {
        (
            i.pointer.button_pressed(PointerButton::Primary),
            i.pointer.button_pressed(PointerButton::Secondary),
            i.pointer.interact_pos(),
            i.modifiers,
        )
    });
    let Some(pointer) = pointer else { return false };
    let on_editor = response.contains_pointer();
    if on_editor && (pressed || secondary) {
        response.request_focus();
        view.suggest = None;
        view.active_at = time;
    }
    if on_editor
        && pressed
        && mods.ctrl
        && link.is_some_and(|link| {
            grid.at(buffer, &view.rows, pointer)
                .is_some_and(|at| link.contains(&at))
        })
    {
        return true;
    }
    if on_editor && secondary {
        let (at, _) = grid.nearest(buffer, &view.rows, pointer);
        let inside = view
            .cursors
            .all()
            .iter()
            .any(|s| !s.is_empty() && s.range().contains(&at));
        if !inside {
            view.cursors.set(Selection::caret(at));
        }
    }
    if on_editor && pressed {
        let (at, row_end) = grid.nearest(buffer, &view.rows, pointer);
        let clicks = count_clicks(ui, response.id, pointer, time);
        let in_gutter = geo.gutter.contains(pointer);
        let (mode, origin) = if in_gutter || clicks == 3 {
            (DragMode::Line, line_range(buffer, at))
        } else if clicks == 2 {
            (DragMode::Word, editing::token_at(buffer, at))
        } else {
            (DragMode::Char, at..at)
        };
        let row_end = row_end && mode == DragMode::Char;
        if mods.shift && clicks == 1 && !in_gutter {
            let anchor = view.cursors.primary().anchor;
            view.cursors.set(Selection {
                row_end,
                ..Selection::new(anchor, at)
            });
            let origin = anchor..anchor;
            view.drag = Some(Drag { mode, origin });
        } else {
            let sel = Selection {
                row_end,
                ..Selection::new(origin.start, origin.end)
            };
            if mods.alt {
                view.cursors.add(sel);
            } else {
                view.cursors.set(sel);
            }
            view.drag = Some(Drag { mode, origin });
        }
        return false;
    }
    let Some(drag) = view.drag.clone() else {
        return false;
    };
    if !response.is_pointer_button_down_on() {
        view.drag = None;
        view.cursors.normalize();
        return false;
    }
    if !ui.input(|i| i.pointer.is_moving()) && geo.text.y_range().contains(pointer.y) {
        return false;
    }
    // Keep scrolling while the pointer is held outside.
    let overshoot = if pointer.y < geo.text.top() {
        pointer.y - geo.text.top()
    } else {
        (pointer.y - geo.text.bottom()).max(0.0)
    };
    if overshoot != 0.0 {
        let step = overshoot.clamp(-60.0, 60.0) * ui.input(|i| i.stable_dt).min(0.05) * 15.0;
        view.scroll.y = (view.scroll.y + step).max(0.0);
        ui.ctx().request_repaint();
    }
    let (at, row_end) = Grid {
        scroll: view.shift(),
        ..*grid
    }
    .nearest(buffer, &view.rows, pointer);
    let here = match drag.mode {
        DragMode::Char => at..at,
        DragMode::Word => editing::token_at(buffer, at),
        DragMode::Line => line_range(buffer, at),
    };
    let sel = if here.start < drag.origin.start {
        Selection::new(drag.origin.end, here.start)
    } else {
        Selection::new(drag.origin.start, here.end.max(drag.origin.end))
    };
    view.cursors.set_primary(Selection {
        row_end: row_end && drag.mode == DragMode::Char,
        ..sel
    });
    view.active_at = time;
    false
}

fn line_range(buffer: &Buffer, at: usize) -> Range<usize> {
    let line = buffer.line_of(at);
    let end = if line + 1 < buffer.len_lines() {
        buffer.line_start(line + 1)
    } else {
        buffer.len_chars()
    };
    buffer.line_start(line)..end
}

/// Counts quick presses at one spot, cycling through 1, 2 and 3.
fn count_clicks(ui: &Ui, id: Id, pos: Pos2, time: f64) -> u8 {
    let id = id.with("clicks");
    let last: Option<(f64, Pos2, u8)> = ui.data(|d| d.get_temp(id));
    let count = match last {
        Some((t, p, n)) if time - t < 0.4 && p.distance(pos) < 5.0 => n % 3 + 1,
        _ => 1,
    };
    ui.data_mut(|d| d.insert_temp(id, (time, pos, count)));
    count
}

// ----- keyboard ---------------------------------------------------------------------------------

fn handle_keyboard(
    ui: &Ui,
    text_rect: Rect,
    doc: &mut Document,
    view: &mut View,
    cx: &mut EditorCx<'_>,
    out: &mut Vec<EditorEvent>,
) {
    let events = ui.input(|i| {
        i.filtered_events(&EventFilter {
            tab: true,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        })
    });
    let page = ((text_rect.height() / cx.metrics.height) as usize)
        .saturating_sub(1)
        .max(1);
    let edit = doc.edit_context(cx.settings);
    let tab = doc.indent.size;
    for event in events {
        let before = (doc.buffer.version(), view.cursors.primary());
        let mut typed = None;
        match event {
            Event::Text(text) => {
                let mut chars = text.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => {
                        view.cursors.type_char(&mut doc.buffer, c, &edit);
                        typed = Some(c);
                    }
                    _ => view.cursors.insert(&mut doc.buffer, &text),
                }
            }
            Event::Ime(egui::ImeEvent::Commit(text)) => {
                view.preedit.clear();
                view.cursors.insert(&mut doc.buffer, &text);
            }
            Event::Ime(egui::ImeEvent::Preedit { text, .. }) => view.preedit = text,
            Event::Copy => {
                let (text, lines) = view.cursors.copy(&doc.buffer);
                copy(ui, text, lines, cx);
            }
            Event::Cut => {
                let (text, lines) = view.cursors.cut(&mut doc.buffer);
                copy(ui, text, lines, cx);
            }
            Event::Paste(text) => paste(doc, view, &text, cx.clipboard),
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                if popup_key(key, modifiers, doc, view, cx, out) {
                    continue;
                }
                let plain = matches!(modifiers, Modifiers::NONE | Modifiers::SHIFT);
                if key == Key::Escape && cx.finding && plain {
                    out.push(EditorEvent::CloseFind);
                    continue;
                }
                view.rows.sync(&doc.buffer);
                handle_key(key, modifiers, doc, view, &edit, page, tab);
            }
            _ => continue,
        }
        let head = view.cursors.primary().head;
        if before == (doc.buffer.version(), view.cursors.primary()) {
            continue;
        }
        view.reveal(Reveal::Minimal);
        if view
            .suggest
            .as_mut()
            .is_some_and(|s| !s.follow(&doc.buffer, head))
        {
            view.suggest = None;
        }
        if let Some(c) = typed.filter(|c| cx.call_triggers.contains(c)) {
            out.push(EditorEvent::Call(c));
        }
        let trigger = match typed {
            Some(c) if cx.triggers.contains(&c) => Some(Trigger::Char(c)),
            Some(c) if editing::is_word(c) && view.suggest.is_none() => Some(Trigger::Typing),
            _ => None,
        };
        if let Some(trigger) = trigger.filter(|_| cx.settings.quick_suggestions) {
            // Only the last one matters when several keys arrive at once.
            out.retain(|e| !matches!(e, EditorEvent::Suggest(_)));
            out.push(EditorEvent::Suggest(trigger));
        }
    }
}

/// Keys that belong to the suggestions or to the snippet being filled in. Returns whether the key
/// is used up.
fn popup_key(
    key: Key,
    modifiers: Modifiers,
    doc: &mut Document,
    view: &mut View,
    cx: &EditorCx<'_>,
    out: &mut Vec<EditorEvent>,
) -> bool {
    if modifiers == Modifiers::NONE
        && let Some(suggest) = view.suggest.as_mut().filter(|s| s.is_visible())
    {
        match key {
            Key::Escape => view.suggest = None,
            // A line break is meant when there is nothing left to complete.
            Key::Enter if suggest.changes_nothing() => {
                view.suggest = None;
                return false;
            }
            Key::Enter | Key::Tab => accept(doc, view, cx, out),
            _ => return suggest.key(key),
        }
        return true;
    }
    if key == Key::Escape && cx.popup {
        out.push(EditorEvent::Dismiss);
        return true;
    }
    let Some(snippet) = &mut view.snippet else {
        return false;
    };
    match key {
        Key::Escape if modifiers == Modifiers::NONE => view.snippet = None,
        Key::Tab if modifiers == Modifiers::NONE || modifiers == Modifiers::SHIFT => {
            view.suggest = None;
            if !snippet.step(!modifiers.shift, &mut doc.buffer, &mut view.cursors) {
                view.snippet = None;
            } else if !snippet.choices().is_empty() {
                out.push(EditorEvent::Choices);
            }
            view.reveal(Reveal::Minimal);
        }
        _ => return false,
    }
    true
}

fn copy(ui: &Ui, text: String, lines: bool, cx: &mut EditorCx<'_>) {
    if text.is_empty() {
        return;
    }
    *cx.clipboard = Clipboard {
        text: text.clone(),
        lines,
    };
    ui.ctx().copy_text(text);
}

pub fn paste(doc: &mut Document, view: &mut View, text: &str, clipboard: &Clipboard) {
    let text = text.replace("\r\n", "\n");
    if clipboard.lines && clipboard.text == text && !view.cursors.has_selection() {
        view.cursors.insert_lines(&mut doc.buffer, &text);
    } else {
        view.cursors.insert(&mut doc.buffer, &text);
    }
}

fn handle_key(
    key: Key,
    mods: Modifiers,
    doc: &mut Document,
    view: &mut View,
    edit: &editing::EditContext,
    page: usize,
    tab: usize,
) {
    let word = mods.ctrl || mods.command;
    let cursors = &mut view.cursors;
    let buffer = &mut doc.buffer;
    let motion = match key {
        Key::ArrowLeft if word => Motion::WordLeft,
        Key::ArrowRight if word => Motion::WordRight,
        Key::ArrowLeft => Motion::Left,
        Key::ArrowRight => Motion::Right,
        Key::ArrowUp if !word => Motion::Up(1),
        Key::ArrowDown if !word => Motion::Down(1),
        Key::PageUp => Motion::Up(page),
        Key::PageDown => Motion::Down(page),
        Key::Home if word => Motion::DocStart,
        Key::End if word => Motion::DocEnd,
        Key::Home => Motion::Home,
        Key::End => Motion::End,
        Key::Enter => return cursors.newline(buffer, edit),
        Key::Backspace => return cursors.backspace(buffer, word, edit),
        Key::Delete => return cursors.delete(buffer, word),
        Key::Tab if mods.shift => return cursors.outdent_lines(buffer, edit),
        Key::Tab if !word => return cursors.indent(buffer, edit),
        Key::Escape => {
            cursors.collapse();
            return;
        }
        _ => return,
    };
    if !mods.alt {
        cursors.move_by(buffer, &view.rows, motion, mods.shift, tab);
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;
    use eframe::App as _;
    use egui::{Context, Event, MouseWheelUnit, RawInput, Shape, TouchPhase};

    use super::*;
    use crate::core::diff;
    use crate::core::settings::Paths;
    use crate::lsp::{Diagnostic, Encoding, Position, Span};
    use crate::ui::document::{Content, DiffView};
    use crate::ui::{App, Launch};

    /// The application without a window, with one file.
    struct Window {
        ctx: Context,
        app: App,
        time: f64,
        _dir: tempfile::TempDir,
    }

    impl Window {
        fn new(text: &str) -> anyhow::Result<Self> {
            let dir = tempfile::tempdir()?;
            let file = dir.path().join("a.txt");
            std::fs::write(&file, text)?;
            let launch = Launch {
                folder: None,
                files: vec![(file, None)],
                fresh: false,
                paths: Paths::inside(dir.path()),
            };
            let ctx = Context::default();
            let app = App::new(&ctx, launch);
            let mut window = Self {
                ctx,
                app,
                time: 0.0,
                _dir: dir,
            };
            for _ in 0..5 {
                window.frame(vec![Event::PointerMoved(pos2(700.0, 300.0))]);
            }
            Ok(window)
        }

        /// Runs a frame and returns where the line that starts with "here" is painted.
        fn frame(&mut self, events: Vec<Event>) -> Option<Pos2> {
            self.time += 1.0 / 60.0;
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0))),
                time: Some(self.time),
                focused: true,
                events,
                ..RawInput::default()
            };
            self.app.raw_input_hook(&self.ctx, &mut input);
            let output = self.ctx.run_ui(input, |ui| self.app.frame(ui));
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    Shape::Text(text) if text.galley.text().starts_with("here") => Some(text.pos),
                    _ => None,
                })
        }

        fn fingers(&mut self, phase: TouchPhase, x: f32, y: f32) -> Option<Pos2> {
            self.frame(vec![Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(x, y),
                phase,
                modifiers: egui::Modifiers::NONE,
            }])
        }
    }

    const FITS: &str = "      here is a line that fits\n";

    #[test]
    fn swiping_sideways_is_calm() -> anyhow::Result<()> {
        swipe(Window::new(FITS)?)
    }

    #[test]
    fn swiping_a_comparison_is_calm() -> anyhow::Result<()> {
        let mut window = Window::new("")?;
        let group = &mut window.app.groups[0];
        let diff = {
            let rows = diff::side_by_side("before\n", FITS);
            DiffView::new("a.txt".into(), false, "before\n", FITS, rows)
        };
        group.tabs[group.active].content = Content::Diff(Box::new(diff));
        swipe(window)
    }

    #[test]
    fn comparisons_have_a_minimap() -> anyhow::Result<()> {
        let mut window = Window::new("")?;
        let old: String = (0..2_000).map(|n| format!("line {n}\n")).collect();
        let new = old.replace("line 1500\n", "line 1500\nadded\n");
        let rows = diff::side_by_side(&old, &new);
        let group = &mut window.app.groups[0];
        let diff = DiffView::new("a.txt".into(), false, &old, &new, rows);
        assert_eq!(diff.changes.len(), 1);
        assert_eq!(diff.changes[0].rows, 1501..1502);
        assert!(diff.changes[0].adds && !diff.changes[0].removes);
        group.tabs[group.active].content = Content::Diff(Box::new(diff));
        window.frame(Vec::new());
        window.frame(Vec::new());
        let map = |window: &mut Window| {
            let group = &mut window.app.groups[0];
            let view = &group.tabs[group.active].view;
            view.minimap
                .as_ref()
                .map(|(key, _)| (key.rect, view.scroll.y))
        };
        let (rect, scroll) = map(&mut window).context("there is no minimap")?;
        assert_eq!(scroll, 0.0);
        // A click goes there.
        let button = |pressed| Event::PointerButton {
            pos: rect.center(),
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        window.frame(vec![Event::PointerMoved(rect.center())]);
        window.frame(vec![button(true)]);
        window.frame(vec![button(false)]);
        assert!(map(&mut window).context("the minimap is gone")?.1 > 100.0);

        let settings = &mut window.app.settings;
        settings.minimap = false;
        let group = &mut window.app.groups[0];
        group.tabs[group.active].view.minimap = None;
        window.frame(Vec::new());
        assert!(map(&mut window).is_none());
        Ok(())
    }

    /// Swipes to both sides over text that has nowhere to go.
    fn swipe(mut window: Window) -> anyhow::Result<()> {
        const SWIPE: [f32; 8] = [6.0, 14.0, 9.0, 22.0, 12.0, 17.0, 5.0, 11.0];
        let start = window.frame(Vec::new()).context("no text")?;
        for direction in [-1.0, 1.0] {
            let mut moved = Vec::new();
            let mut note = |at: Option<Pos2>| -> anyhow::Result<()> {
                let by = at.context("the text is gone")? - start;
                assert_eq!(by.y, 0.0);
                moved.push(by.x * direction);
                Ok(())
            };
            note(window.fingers(TouchPhase::Start, 0.0, 0.0))?;
            for by in SWIPE {
                note(window.fingers(TouchPhase::Move, by * direction, 2.0))?;
            }
            let farthest = SWIPE.len();
            note(window.fingers(TouchPhase::End, 0.0, 0.0))?;
            for _ in 0..30 {
                note(window.frame(Vec::new()))?;
            }
            assert!(moved[farthest] > 5.0 && moved[farthest] < 25.0, "{moved:?}");
            assert!(moved[..=farthest].is_sorted(), "{moved:?}");
            assert!(moved[farthest..].is_sorted_by(|a, b| a >= b), "{moved:?}");
            assert_eq!(moved.last(), Some(&0.0));
        }
        Ok(())
    }

    #[test]
    fn long_lines_follow_the_fingers() -> anyhow::Result<()> {
        let mut window = Window::new(&format!("here{}\n", " word".repeat(100)))?;
        let start = window.frame(Vec::new()).context("no text")?;
        window.fingers(TouchPhase::Start, 0.0, 0.0);
        // Slowly, because letters that are out of view are not painted.
        for i in 1..=8 {
            let at = window.fingers(TouchPhase::Move, -1.0, 0.0);
            assert_eq!(at.context("no text")?.x, start.x - i as f32);
        }
        Ok(())
    }

    impl Window {
        /// Presses a key together with the text that the system sends for it.
        fn press(&mut self, key: Key, modifiers: Modifiers, text: Option<&str>) {
            let mut events = vec![Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers,
            }];
            events.extend(text.map(|t| Event::Text(t.to_owned())));
            self.frame(events);
            self.frame(Vec::new());
        }

        fn toggle_wrap(&mut self) {
            self.press(Key::Z, Modifiers::ALT, Some("z"));
        }

        fn click(&mut self, pos: Pos2) {
            for pressed in [true, false] {
                self.frame(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ]);
            }
        }

        fn editor(&mut self) -> anyhow::Result<(&mut Document, &mut View)> {
            self.app.active_editor().context("no editor")
        }

        /// The middle of the cell at a column of a row.
        fn cell(&mut self, row: usize, column: usize) -> anyhow::Result<Pos2> {
            let grid = self.editor()?.1.grid.context("not painted")?;
            let cell = vec2(column as f32 + 0.1, row as f32 + 0.5) * grid.cell;
            Ok(grid.text.left_top() + cell - grid.scroll)
        }
    }

    #[test]
    fn alt_z_toggles_word_wrap() -> anyhow::Result<()> {
        let text = format!("here{}\nend", " word".repeat(100));
        let mut window = Window::new(&text)?;
        let pos = window.cell(0, 2)?;
        window.click(pos);
        assert_eq!(window.editor()?.1.rows.columns(), None);
        window.toggle_wrap();
        assert!(window.app.settings.word_wrap);
        let (doc, view) = window.editor()?;
        assert_eq!(doc.buffer.slice(0..doc.buffer.len_chars()), text);
        let columns = view.rows.columns().context("not wrapped")?;
        assert_eq!(
            view.rows.len(&doc.buffer),
            504_usize.div_ceil(columns / 5 * 5) + 1
        );
        // It is a setting, so the next window has it too.
        let settings = std::fs::read_to_string(&window.app.paths.settings)?;
        assert!(
            settings.contains(r#""editor.wordWrap": "on""#),
            "{settings}"
        );
        window.toggle_wrap();
        let (doc, view) = window.editor()?;
        assert_eq!(view.rows.len(&doc.buffer), 2);
        assert_eq!(doc.buffer.version(), 0);
        Ok(())
    }

    #[test]
    fn wrapped_text_can_be_clicked_and_edited() -> anyhow::Result<()> {
        let mut window = Window::new(&format!("    here{}\nend", " word".repeat(100)))?;
        window.toggle_wrap();
        let (doc, view) = window.editor()?;
        let second = view.rows.get(&doc.buffer, 1);
        assert_eq!((second.line, second.indent), (0, 4));
        // Three cells after the indentation of the second row.
        let pos = window.cell(1, 7)?;
        window.click(pos);
        assert_eq!(window.editor()?.1.cursors.primary().head, second.start + 3);
        window.frame(vec![Event::Text("X".into())]);
        window.frame(Vec::new());
        let at = second.start + 3;
        assert_eq!(window.editor()?.0.buffer.slice(at..at + 1), "X");
        // To the right of a full row is its end, not the start of the next one.
        let pos = pos2(window.cell(0, 0)?.x + 5000.0, window.cell(0, 0)?.y);
        let right = window.editor()?.1.grid.context("not painted")?.text.right();
        window.click(pos2(right - 1.0, pos.y));
        let (doc, view) = window.editor()?;
        let first = view.rows.get(&doc.buffer, 0);
        let primary = view.cursors.primary();
        assert_eq!((primary.head, primary.row_end), (first.end, true));
        // Down goes to the next row of the same line.
        window.press(Key::Home, Modifiers::NONE, None);
        window.press(Key::ArrowDown, Modifiers::NONE, None);
        let (doc, view) = window.editor()?;
        assert_eq!(doc.buffer.line_of(view.cursors.primary().head), 0);
        assert_eq!(view.cursors.primary().head, second.start);
        Ok(())
    }

    #[test]
    fn wrapped_text_stays_in_place() -> anyhow::Result<()> {
        let line = format!("{}\n", "some words ".repeat(40));
        let mut window = Window::new(&line.repeat(200))?;
        let height = window.app.editor_metrics.height;
        window.editor()?.1.scroll.y = 100.0 * height;
        let top = |window: &mut Window| -> anyhow::Result<usize> {
            let (doc, view) = window.editor()?;
            let row = (view.scroll.y / height).round() as usize;
            Ok(view.rows.get(&doc.buffer, row).line)
        };
        window.frame(Vec::new());
        assert_eq!(top(&mut window)?, 100);
        window.toggle_wrap();
        assert_eq!(top(&mut window)?, 100);
        // Half the width, in both views of the same file.
        window.app.split_editor();
        window.frame(Vec::new());
        window.frame(Vec::new());
        assert_eq!(top(&mut window)?, 100);
        // The last row can be reached, and nothing moves sideways.
        window.press(Key::End, Modifiers::CTRL, None);
        window.fingers(TouchPhase::Start, 0.0, 0.0);
        window.fingers(TouchPhase::Move, -50.0, 0.0);
        let (doc, view) = window.editor()?;
        assert_eq!(view.scroll.x, 0.0);
        let rows = view.rows.len(&doc.buffer);
        assert!(
            rows > 600 && view.scroll.y > (rows - 60) as f32 * height,
            "{rows}"
        );
        window.toggle_wrap();
        assert_eq!(window.editor()?.1.rows.len(&Buffer::from_text("")), 1);
        Ok(())
    }

    #[test]
    fn the_minimap_marks_changes_and_problems() -> anyhow::Result<()> {
        let text = "line\n".repeat(1_000);
        let mut window = Window::new(&text)?;
        let app = &mut window.app;
        let doc = app.docs.values_mut().next().context("no document")?;
        doc.changes = vec![
            change(5..8, ChangeKind::Added),
            change(20..20, ChangeKind::Deleted),
            change(900..950, ChangeKind::Modified),
        ];
        let problem = |line, severity| Diagnostic {
            span: Span {
                start: Position { line, character: 0 },
                end: Position { line, character: 4 },
            },
            severity,
            message: String::new(),
            source: String::new(),
            code: String::new(),
            unnecessary: false,
            deprecated: false,
            raw: serde_json::Value::Null,
        };
        let items = vec![
            problem(30, Severity::Error),
            problem(30, Severity::Warning),
            problem(40, Severity::Warning),
            problem(41, Severity::Hint),
        ];
        let path = doc.path.clone().context("no path")?;
        app.problems.set(1, Encoding::Utf16, path, items, Some(doc));

        let (theme, map) = (
            &app.theme,
            Rect::from_min_size(pos2(100.0, 50.0), vec2(MINIMAP, 200.0)),
        );
        let problems = app.problems.of(doc);
        let marks = |range| minimap_marks(&range, map, doc, &Rows::default(), problems, theme);
        // Where the color of the last rectangle at a height comes from is what can be seen there.
        let at = |mesh: &Mesh, line: usize, x: f32| {
            let point = pos2(map.left() + x, map.top() + line as f32 * MINIMAP_LINE + 1.0);
            mesh.vertices.chunks(4).rev().find_map(|corners| {
                let part = Rect::from_points(&corners.iter().map(|v| v.pos).collect::<Vec<_>>());
                part.contains(point).then(|| corners[0].color)
            })
        };
        let mesh = marks(0..100);
        assert_eq!(at(&mesh, 4, 1.0), None);
        for line in 5..8 {
            assert_eq!(at(&mesh, line, 1.0), Some(theme.gutter_added));
            assert!(at(&mesh, line, 80.0).is_some());
        }
        assert_eq!(at(&mesh, 8, 1.0), None);
        assert_eq!(at(&mesh, 20, 1.0), Some(theme.gutter_deleted));
        assert_eq!(at(&mesh, 30, 80.0), Some(theme.minimap_error));
        assert_eq!(at(&mesh, 40, 80.0), Some(theme.minimap_warning));
        assert_eq!(at(&mesh, 41, 80.0), None);
        // Further down, and cut off at the end of the map.
        let mesh = marks(880..940);
        assert_eq!(at(&mesh, 20, 1.0), Some(theme.gutter_modified));
        assert_eq!(at(&mesh, 59, 1.0), Some(theme.gutter_modified));
        assert_eq!(at(&mesh, 61, 1.0), None);
        Ok(())
    }

    fn change(lines: Range<usize>, kind: ChangeKind) -> diff::Change {
        diff::Change {
            start: lines.start,
            end: lines.end,
            kind,
        }
    }
}
