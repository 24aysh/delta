//! Paints a terminal and feeds it keyboard and mouse input.

use std::collections::HashMap;
use std::ops::Range;
use std::time::Duration;

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{TermMode, viewport_to_point};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use egui::emath::GuiRounding as _;
use egui::{
    Color32, CursorIcon, Event, EventFilter, Id, Key, Modifiers, Painter, PointerButton, Pos2,
    Rect, Sense, Stroke, Ui, WidgetInfo, WidgetType, pos2, vec2,
};

use super::draw::{self, Scrollbar};
use super::grid::{Line, Metrics, Style};
use super::terminal::{Mouse, Size, Terminal, encode_key, encode_mouse, shape_of};
use super::theme::Theme;
use crate::core::settings::InactiveCursor;

const PADDING: f32 = 10.0;

pub struct TerminalCx<'a> {
    pub theme: &'a Theme,
    pub metrics: &'a Metrics,
    pub inactive_cursor: InactiveCursor,
    pub id: Id,
}

pub enum TerminalEvent {
    ContextMenu(Pos2),
}

pub fn show(
    ui: &mut Ui,
    rect: Rect,
    terminal: &mut Terminal,
    cx: &TerminalCx<'_>,
) -> Option<TerminalEvent> {
    let (m, theme) = (cx.metrics, cx.theme);
    let response = ui.interact(rect, cx.id, Sense::click_and_drag());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, "Terminal"));
    let area = Rect::from_min_max(
        pos2(rect.left() + PADDING, rect.top() + 2.0),
        pos2(rect.right() - 14.0, rect.bottom() - 2.0),
    );
    let size = Size {
        columns: ((area.width() / m.width) as usize).max(2),
        lines: ((area.height() / m.height) as usize).max(1),
    };
    terminal.resize(size, (m.width, m.height));

    if response.contains_pointer() && ui.input(|i| i.pointer.any_pressed()) {
        response.request_focus();
    }
    let focused = response.has_focus();
    let mode = *terminal.term.lock().mode();
    if focused {
        ui.memory_mut(|mem| mem.set_focus_lock_filter(cx.id, ALL_KEYS));
        keyboard(ui, terminal, mode);
    }
    let menu = mouse(ui, &response, area, terminal, mode, cx);
    let shape = cursor_shape(ui, terminal, focused, cx.inactive_cursor);
    paint(ui, area, terminal, cx, focused, shape);

    // The scrollbar works on the distance from the top of the history.
    let (history, offset) = {
        let term = terminal.term.lock();
        (term.history_size(), term.grid().display_offset())
    };
    let mut from_top = (history - offset.min(history)) as f32 * m.height;
    let bar = Scrollbar {
        vertical: true,
        content: (history + size.lines) as f32 * m.height,
        viewport: size.lines as f32 * m.height,
    };
    let track = rect.with_min_x(rect.right() - 10.0);
    if bar.show(ui, cx.id.with("scrollbar"), track, &mut from_top, theme) {
        let target = history as i32 - (from_top / m.height).round() as i32;
        let delta = target - offset as i32;
        terminal.term.lock().scroll_display(Scroll::Delta(delta));
    }
    menu
}

const ALL_KEYS: EventFilter = EventFilter {
    tab: true,
    horizontal_arrows: true,
    vertical_arrows: true,
    escape: true,
};

fn keyboard(ui: &Ui, terminal: &Terminal, mode: TermMode) {
    // The clipboard keys come without modifiers, and a quick press is over by the end of the frame.
    let mods = ui.input(|i| {
        let has = |keys: [Key; 2]| {
            let mut events = i.events.iter();
            events.any(|e| matches!(e, Event::Key { key, .. } if keys.contains(key)))
        };
        Modifiers {
            shift: i.modifiers.shift || has([Key::ShiftLeft, Key::ShiftRight]),
            ctrl: i.modifiers.ctrl || has([Key::ControlLeft, Key::ControlRight]),
            ..i.modifiers
        }
    });
    for event in ui.input(|i| i.filtered_events(&ALL_KEYS)) {
        match event {
            Event::Text(text) | Event::Ime(egui::ImeEvent::Commit(text)) => {
                let prefix = if mods.alt { "\x1b" } else { "" };
                terminal.input(format!("{prefix}{text}").into_bytes());
            }
            // egui turns Ctrl+C, X and V into clipboard events. In a terminal they are control
            // characters, and only the Shift variants use the clipboard. On Windows, terminals also
            // copy with Ctrl+C if something is selected, and paste with Ctrl+V.
            Event::Copy if mods.shift => copy(ui, terminal),
            Event::Copy if cfg!(windows) && terminal.selected_text().is_some() => {
                copy(ui, terminal);
                terminal.term.lock().selection = None;
            }
            Event::Copy => terminal.input(vec![0x03]),
            Event::Cut => terminal.input(vec![0x18]),
            Event::Paste(text) if mods.shift || !mods.ctrl || cfg!(windows) => {
                terminal.paste(&text);
            }
            Event::Paste(_) => terminal.input(vec![0x16]),
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                let page = terminal.size().lines.saturating_sub(1) as i32;
                let scroll = match key {
                    _ if !modifiers.shift || mode.contains(TermMode::ALT_SCREEN) => None,
                    Key::PageUp => Some(Scroll::Delta(page)),
                    Key::PageDown => Some(Scroll::Delta(-page)),
                    Key::Home => Some(Scroll::Top),
                    Key::End => Some(Scroll::Bottom),
                    _ => None,
                };
                if let Some(scroll) = scroll {
                    terminal.term.lock().scroll_display(scroll);
                } else if let Some(bytes) = encode_key(key, modifiers, mode) {
                    terminal.input(bytes);
                }
            }
            _ => {}
        }
    }
}

pub fn copy(ui: &Ui, terminal: &Terminal) {
    if let Some(text) = terminal.selected_text() {
        ui.ctx().copy_text(text);
    }
}

fn mouse(
    ui: &Ui,
    response: &egui::Response,
    area: Rect,
    terminal: &mut Terminal,
    mode: TermMode,
    cx: &TerminalCx<'_>,
) -> Option<TerminalEvent> {
    let m = cx.metrics;
    let size = terminal.size();
    let (pointer, mods) = ui.input(|i| (i.pointer.latest_pos(), i.modifiers));
    let pointer = pointer?;
    let x = ((pointer.x - area.left()) / m.width).max(0.0);
    let y = ((pointer.y - area.top()) / m.height).max(0.0);
    let cell = (
        (x as usize).min(size.columns - 1),
        (y as usize).min(size.lines - 1),
    );
    let side = if x.fract() < 0.5 {
        Side::Left
    } else {
        Side::Right
    };
    let over = response.contains_pointer();
    let reporting = mode.intersects(TermMode::MOUSE_MODE) && !mods.shift;

    if over {
        let wheel = ui.input(|i| i.smooth_scroll_delta.y);
        terminal.scroll_rest += wheel / m.height;
        let lines = terminal.scroll_rest.trunc();
        terminal.scroll_rest -= lines;
        let lines = lines as i32;
        if lines != 0 {
            let steps = lines.unsigned_abs() as usize;
            if reporting {
                let event = if lines > 0 {
                    Mouse::WheelUp
                } else {
                    Mouse::WheelDown
                };
                if let Some(bytes) = encode_mouse(event, cell, mods, mode) {
                    terminal.write(bytes.repeat(steps));
                }
            } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
                let key = if lines > 0 {
                    Key::ArrowUp
                } else {
                    Key::ArrowDown
                };
                if let Some(bytes) = encode_key(key, egui::Modifiers::NONE, mode) {
                    terminal.write(bytes.repeat(steps));
                }
            } else {
                terminal.term.lock().scroll_display(Scroll::Delta(lines));
            }
        }
    }

    if reporting {
        report_mouse(ui, terminal, over, cell, mode);
        if over {
            ui.set_cursor_icon(CursorIcon::Default);
        }
        return None;
    }

    let link = if over && (mods.ctrl || mods.command) {
        link_at(terminal, cell)
    } else {
        None
    };
    if over {
        let icon = if link.is_some() {
            CursorIcon::PointingHand
        } else {
            CursorIcon::Text
        };
        ui.set_cursor_icon(icon);
    }
    if let Some((columns, url)) = &link {
        let y = area.top() + (cell.1 as f32 + 1.0) * m.height - 1.0;
        let left = area.left() + columns.start as f32 * m.width;
        let right = area.left() + columns.end as f32 * m.width;
        let line = Rect::from_min_max(pos2(left, y - 1.0), pos2(right, y));
        // Painted on top of the text, which comes later in this frame.
        ui.ctx()
            .layer_painter(egui::LayerId::new(egui::Order::Middle, cx.id.with("link")))
            .rect_filled(line, 0.0, cx.theme.link);
        if ui.input(|i| i.pointer.primary_pressed()) {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            return None;
        }
    }

    let mut term = terminal.term.lock();
    let offset = term.grid().display_offset();
    let point = viewport_to_point(offset, Point::new(cell.1, Column(cell.0)));
    if over && ui.input(|i| i.pointer.primary_pressed()) {
        let clicks = ui.input(|i| i.time);
        let kind = match click_count(ui, cx.id, pointer, clicks) {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        if mods.shift
            && let Some(selection) = &mut term.selection
        {
            selection.update(point, side);
        } else {
            term.selection = Some(Selection::new(kind, point, side));
        }
    } else if response.dragged_by(PointerButton::Primary) {
        if let Some(selection) = &mut term.selection {
            selection.update(point, side);
        }
        if pointer.y < area.top() || pointer.y > area.bottom() {
            let delta = if pointer.y < area.top() { 1 } else { -1 };
            term.scroll_display(Scroll::Delta(delta));
            ui.ctx().request_repaint();
        }
    }
    drop(term);
    if response.secondary_clicked() {
        return Some(TerminalEvent::ContextMenu(pointer));
    }
    None
}

fn click_count(ui: &Ui, id: Id, pos: Pos2, time: f64) -> u8 {
    let id = id.with("clicks");
    let last: Option<(f64, Pos2, u8)> = ui.data(|d| d.get_temp(id));
    let count = match last {
        Some((t, p, n)) if time - t < 0.4 && p.distance(pos) < 5.0 => n % 3 + 1,
        _ => 1,
    };
    ui.data_mut(|d| d.insert_temp(id, (time, pos, count)));
    count
}

fn report_mouse(
    ui: &Ui,
    terminal: &mut Terminal,
    over: bool,
    cell: (usize, usize),
    mode: TermMode,
) {
    let mut out = Vec::new();
    let mut held = None;
    ui.input(|i| {
        for event in &i.events {
            if let Event::PointerButton {
                button,
                pressed,
                modifiers,
                ..
            } = event
                && (over || !pressed)
            {
                let event = if *pressed {
                    Mouse::Press(*button)
                } else {
                    Mouse::Release(*button)
                };
                out.extend(encode_mouse(event, cell, *modifiers, mode).unwrap_or_default());
            }
        }
        for button in [
            PointerButton::Primary,
            PointerButton::Middle,
            PointerButton::Secondary,
        ] {
            if i.pointer.button_down(button) {
                held = Some(button);
            }
        }
        if over && terminal.mouse_cell != Some(cell) {
            out.extend(
                encode_mouse(Mouse::Move(held), cell, i.modifiers, mode).unwrap_or_default(),
            );
        }
    });
    if over {
        terminal.mouse_cell = Some(cell);
    }
    terminal.write(out);
}

/// The web address under a cell, with the columns it spans.
fn link_at(terminal: &Terminal, (column, line): (usize, usize)) -> Option<(Range<usize>, String)> {
    let term = terminal.term.lock();
    let row = viewport_to_point(term.grid().display_offset(), Point::new(line, Column(0))).line;
    let text: Vec<char> = (0..term.columns())
        .map(|c| term.grid()[row][Column(c)].c)
        .collect();
    find_link(&text, column)
}

fn find_link(text: &[char], column: usize) -> Option<(Range<usize>, String)> {
    let stops = |c: &char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | '\0');
    let start = text[..=column].iter().rposition(stops).map_or(0, |i| i + 1);
    let end = text[column..]
        .iter()
        .position(stops)
        .map_or(text.len(), |i| column + i);
    let word: String = text.get(start..end)?.iter().collect();
    let at = word.find("https://").or_else(|| word.find("http://"))?;
    let skipped = word[..at].chars().count();
    let mut url = word[at..].trim_end_matches(['.', ',', ':', ';', '!', '?']);
    if !url.contains('(') {
        url = url.trim_end_matches(')');
    }
    let range = start + skipped..start + skipped + url.chars().count();
    range.contains(&column).then(|| (range, url.to_owned()))
}

// ----- painting ---------------------------------------------------------------------------------

struct Palette<'a> {
    theme: &'a Theme,
    colors: &'a Colors,
    background: Color32,
}

fn from_rgb(c: Rgb) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

/// The colors that programs in the terminal can ask for.
pub fn colors(theme: &Theme) -> super::terminal::Colors {
    let palette = (0..=255).map(|index| indexed(theme, index));
    palette
        .chain([theme.terminal_fg, theme.panel_bg, theme.terminal_cursor])
        .map(|c| Rgb {
            r: c.r(),
            g: c.g(),
            b: c.b(),
        })
        .collect()
}

/// Color for one of the 256 palette entries.
pub fn indexed(theme: &Theme, index: u8) -> Color32 {
    match index {
        0..=15 => theme.ansi[index as usize],
        16..=231 => {
            let n = index - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color32::from_rgb(level(n / 36), level(n / 6 % 6), level(n % 6))
        }
        232..=255 => Color32::from_gray(8 + (index - 232) * 10),
    }
}

impl Palette<'_> {
    fn resolve(&self, color: Color, bold: bool) -> Color32 {
        match color {
            Color::Spec(rgb) => from_rgb(rgb),
            Color::Indexed(i) => {
                self.colors[i as usize].map_or_else(|| indexed(self.theme, i), from_rgb)
            }
            Color::Named(name) => {
                if let Some(rgb) = self.colors[name] {
                    return from_rgb(rgb);
                }
                let n = name as usize;
                match name {
                    NamedColor::Background => self.background,
                    NamedColor::Cursor => self.theme.terminal_cursor,
                    // Bold text uses the bright variant, as in VS Code.
                    _ if n < 8 && bold => self.theme.ansi[n + 8],
                    _ if n < 16 => self.theme.ansi[n],
                    NamedColor::DimBlack
                    | NamedColor::DimRed
                    | NamedColor::DimGreen
                    | NamedColor::DimYellow
                    | NamedColor::DimBlue
                    | NamedColor::DimMagenta
                    | NamedColor::DimCyan
                    | NamedColor::DimWhite => {
                        self.theme.ansi[n - NamedColor::DimBlack as usize].gamma_multiply(0.7)
                    }
                    _ => self.theme.terminal_fg,
                }
            }
        }
    }
}

fn luminance(c: Color32) -> f32 {
    let channel = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Moves `fg` away from `bg` until it is readable (VS Code's `minimumContrastRatio` of 4.5).
pub fn readable(fg: Color32, bg: Color32) -> Color32 {
    if contrast(fg, bg) >= 4.5 {
        return fg;
    }
    let target = if luminance(bg) > 0.18 {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    (1..=10)
        .map(|step| fg.lerp_to_gamma(target, step as f32 / 10.0))
        .find(|c| contrast(*c, bg) >= 4.5)
        .unwrap_or(target)
}

/// What the cursor looks like at this moment. Asks for the next frame if it blinks.
fn cursor_shape(
    ui: &Ui,
    terminal: &mut Terminal,
    focused: bool,
    inactive: InactiveCursor,
) -> CursorShape {
    const HALF: f64 = 0.5;
    let (cursor, blinks) = {
        let term = terminal.term.lock();
        (
            term.renderable_content().cursor,
            term.cursor_style().blinking,
        )
    };
    let (window_focused, now) = ui.input(|i| (i.focused, i.time));
    if !focused || !window_focused {
        terminal.cursor_since = None;
        return match inactive {
            _ if cursor.shape == CursorShape::Hidden => CursorShape::Hidden,
            InactiveCursor::None => CursorShape::Hidden,
            InactiveCursor::Outline => CursorShape::HollowBlock,
            InactiveCursor::Style(style) => shape_of(style),
        };
    }
    if !blinks || cursor.shape == CursorShape::Hidden {
        return cursor.shape;
    }
    // Where it has just moved to, it has to be seen.
    let since = match terminal.cursor_since {
        Some((point, since)) if point == cursor.point => since,
        _ => now,
    };
    terminal.cursor_since = Some((cursor.point, since));
    let phase = (now - since).rem_euclid(2.0 * HALF);
    let rest = HALF - phase % HALF;
    ui.ctx()
        .request_repaint_after(Duration::from_secs_f64(rest + 0.01));
    if phase < HALF {
        cursor.shape
    } else {
        CursorShape::Hidden
    }
}

fn paint(
    ui: &Ui,
    area: Rect,
    terminal: &Terminal,
    cx: &TerminalCx<'_>,
    focused: bool,
    shape: CursorShape,
) {
    let (m, theme) = (cx.metrics, cx.theme);
    let painter = ui.painter_at(area.expand2(vec2(PADDING, 2.0)));
    let term = terminal.term.lock();
    let content = term.renderable_content();
    let palette = Palette {
        theme,
        colors: content.colors,
        background: theme.panel_bg,
    };
    let offset = content.display_offset as i32;
    let cursor = content.cursor;
    let selection = content.selection;
    let selection_color = if focused {
        theme.terminal_selection
    } else {
        theme.terminal_selection_inactive
    };
    let origin = |line: usize| pos2(area.left(), area.top() + line as f32 * m.height);
    let cell_rect = |line: usize, columns: Range<usize>| {
        let o = origin(line);
        Rect::from_min_max(
            pos2(o.x + columns.start as f32 * m.width, o.y),
            pos2(o.x + columns.end as f32 * m.width, o.y + m.height),
        )
    };

    let mut readable_cache: HashMap<(Color32, Color32), Color32> = HashMap::new();
    let mut row: Option<(usize, Line<'_>)> = None;
    // Background run being collected: line, columns, color.
    let mut run: Option<(usize, Range<usize>, Color32)> = None;
    let mut glyphs: Vec<(Rect, char, Color32)> = Vec::new();
    let mut rows: Vec<(usize, Line<'_>)> = Vec::with_capacity(terminal.size().lines);
    for cell in content.display_iter {
        let Ok(line) = usize::try_from(cell.point.line.0 + offset) else {
            continue;
        };
        let column = cell.point.column.0;
        let flags = cell.flags;
        let bold = flags.contains(Flags::BOLD);
        let mut fg = palette.resolve(cell.fg, bold);
        let mut bg = palette.resolve(cell.bg, false);
        if flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if selection.is_some_and(|s| s.contains(cell.point)) {
            bg = selection_color;
        }
        let block = shape == CursorShape::Block && cursor.point == cell.point;
        if block {
            bg = theme.terminal_cursor;
            fg = theme.panel_bg;
        }
        if bg != palette.background {
            match &mut run {
                Some((l, columns, color))
                    if *l == line && columns.end == column && *color == bg =>
                {
                    columns.end += 1;
                }
                _ => {
                    if let Some((l, columns, color)) = run.take() {
                        painter.rect_filled(cell_rect(l, columns), 0.0, color);
                    }
                    run = Some((line, column..column + 1, bg));
                }
            }
        }
        if row.as_ref().is_none_or(|(l, _)| *l != line) {
            rows.extend(row.replace((line, Line::new(m))));
        }
        let hidden = Flags::HIDDEN | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
        if flags.intersects(hidden) {
            continue;
        }
        let underline = flags.intersects(Flags::ALL_UNDERLINES);
        let strike = flags.contains(Flags::STRIKEOUT);
        let c = if cell.c == '\t' || cell.c == '\0' {
            ' '
        } else {
            cell.c
        };
        if c == ' ' && !underline && !strike {
            continue;
        }
        if !block && !is_shape(c) {
            fg = *readable_cache
                .entry((fg, bg))
                .or_insert_with(|| readable(fg, bg));
        }
        if flags.contains(Flags::DIM) {
            fg = fg.lerp_to_gamma(bg, 0.4);
        }
        if is_shape(c) {
            glyphs.push((cell_rect(line, column..column + 1), c, fg));
            continue;
        }
        if let Some((_, out)) = &mut row {
            let cells = if flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            let style = Style {
                color: fg,
                bold,
                italic: flags.contains(Flags::ITALIC),
                underline,
                strike,
            };
            out.push(column, c, cells, style);
            for mark in cell.zerowidth().into_iter().flatten() {
                out.push(column, *mark, 0, style);
            }
        }
    }
    rows.extend(row);
    if let Some((l, columns, color)) = run {
        painter.rect_filled(cell_rect(l, columns), 0.0, color);
    }
    for (rect, c, color) in glyphs {
        paint_shape(&painter, rect, c, color);
    }
    for (line, out) in rows {
        out.paint(&painter, origin(line));
    }

    let Ok(line) = usize::try_from(cursor.point.line.0 + offset) else {
        return;
    };
    if line >= terminal.size().lines || cursor.shape == CursorShape::Hidden {
        return;
    }
    let r = cell_rect(line, cursor.point.column.0..cursor.point.column.0 + 1);
    let color = theme.terminal_cursor;
    match shape {
        CursorShape::Beam => {
            painter.rect_filled(r.with_max_x(r.left() + 2.0), 0.0, color);
        }
        CursorShape::Underline => {
            painter.rect_filled(r.with_min_y(r.bottom() - 2.0), 0.0, color);
        }
        CursorShape::HollowBlock => draw::outline(&painter, r, 0.0, color),
        CursorShape::Block | CursorShape::Hidden => {}
    }
    if focused {
        ui.output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                rect: area,
                cursor_rect: r,
                should_interrupt_composition: false,
            });
        });
    }
}

/// Arms of a box drawing character as (left, right, up, down) stroke weights.
fn box_arms(c: char) -> Option<[u8; 4]> {
    Some(match c {
        '─' => [1, 1, 0, 0],
        '━' => [2, 2, 0, 0],
        '│' => [0, 0, 1, 1],
        '┃' => [0, 0, 2, 2],
        '┌' | '╭' => [0, 1, 0, 1],
        '┐' | '╮' => [1, 0, 0, 1],
        '└' | '╰' => [0, 1, 1, 0],
        '┘' | '╯' => [1, 0, 1, 0],
        '├' => [0, 1, 1, 1],
        '┤' => [1, 0, 1, 1],
        '┬' => [1, 1, 0, 1],
        '┴' => [1, 1, 1, 0],
        '┼' => [1, 1, 1, 1],
        '┏' => [0, 2, 0, 2],
        '┓' => [2, 0, 0, 2],
        '┗' => [0, 2, 2, 0],
        '┛' => [2, 0, 2, 0],
        '┣' => [0, 2, 2, 2],
        '┫' => [2, 0, 2, 2],
        '┳' => [2, 2, 0, 2],
        '┻' => [2, 2, 2, 0],
        '╋' => [2, 2, 2, 2],
        '╴' => [1, 0, 0, 0],
        '╵' => [0, 0, 1, 0],
        '╶' => [0, 1, 0, 0],
        '╷' => [0, 0, 0, 1],
        _ => return None,
    })
}

/// Part of the cell covered by a block element, as fractions (x0, y0, x1, y1).
fn block_part(c: char) -> Option<[f32; 4]> {
    let n = c as u32;
    Some(match n {
        0x2580 => [0.0, 0.0, 1.0, 0.5],
        0x2581..=0x2588 => [0.0, 1.0 - (n - 0x2580) as f32 / 8.0, 1.0, 1.0],
        0x2589..=0x258F => [0.0, 0.0, 1.0 - (n - 0x2588) as f32 / 8.0, 1.0],
        0x2590 => [0.5, 0.0, 1.0, 1.0],
        0x2594 => [0.0, 0.0, 1.0, 0.125],
        0x2595 => [0.875, 0.0, 1.0, 1.0],
        0x2596 => [0.0, 0.5, 0.5, 1.0],
        0x2597 => [0.5, 0.5, 1.0, 1.0],
        0x2598 => [0.0, 0.0, 0.5, 0.5],
        0x259D => [0.5, 0.0, 1.0, 0.5],
        _ => return None,
    })
}

/// The corner of the cell that a triangle leaves empty, counted clockwise from the top left.
fn empty_corner(c: char) -> Option<usize> {
    "◢◣◤◥".chars().position(|triangle| triangle == c)
}

/// Characters that have to touch their neighbours are drawn as shapes instead of glyphs.
fn is_shape(c: char) -> bool {
    box_arms(c).is_some()
        || block_part(c).is_some()
        || empty_corner(c).is_some()
        || matches!(c, '\u{E0B0}' | '\u{E0B2}')
}

fn paint_shape(painter: &Painter, r: Rect, c: char, color: Color32) {
    if let Some([x0, y0, x1, y1]) = block_part(c) {
        let at = |x: f32, y: f32| {
            let p = pos2(r.left() + r.width() * x, r.top() + r.height() * y);
            p.round_to_pixels(painter.pixels_per_point())
        };
        painter.rect_filled(Rect::from_min_max(at(x0, y0), at(x1, y1)), 0.0, color);
    } else if let Some([left, right, up, down]) = box_arms(c) {
        let center = pos2(r.center().x.floor(), r.center().y.floor());
        let bar = |weight: u8, horizontal: bool, from: f32, to: f32| {
            if weight == 0 {
                return;
            }
            let w = f32::from(weight);
            let rect = if horizontal {
                Rect::from_min_max(pos2(from, center.y), pos2(to, center.y + w))
            } else {
                Rect::from_min_max(pos2(center.x, from), pos2(center.x + w, to))
            };
            painter.rect_filled(rect, 0.0, color);
        };
        bar(left, true, r.left(), center.x + f32::from(left));
        bar(right, true, center.x, r.right());
        bar(up, false, r.top(), center.y + f32::from(up));
        bar(down, false, center.y, r.bottom());
    } else if let Some(empty) = empty_corner(c) {
        // The same pixels as for blocks, so that no gap shows where the two meet.
        let r = r.round_to_pixels(painter.pixels_per_point());
        let mut corners = vec![
            r.left_top(),
            r.right_top(),
            r.right_bottom(),
            r.left_bottom(),
        ];
        corners.remove(empty);
        painter.add(egui::Shape::convex_polygon(corners, color, Stroke::NONE));
    } else {
        let points = if c == '\u{E0B0}' {
            vec![r.left_top(), r.right_center(), r.left_bottom()]
        } else {
            vec![r.right_top(), r.right_bottom(), r.left_center()]
        };
        painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_colors_are_adjusted() {
        let yellow = Color32::from_rgb(0xE5, 0xE5, 0x10);
        assert!(contrast(readable(yellow, Color32::WHITE), Color32::WHITE) >= 4.5);
        assert_eq!(readable(Color32::BLACK, Color32::WHITE), Color32::BLACK);
    }

    #[test]
    fn finds_links_under_the_pointer() {
        let text: Vec<char> = "see (https://a.dev/x?y=1). ok".chars().collect();
        let (range, url) = find_link(&text, 8).unwrap();
        assert_eq!(url, "https://a.dev/x?y=1");
        assert_eq!(range, 5..24);
        assert_eq!(find_link(&text, 0), None);
        assert_eq!(find_link(&text, 27), None);
    }

    #[test]
    fn every_shape_can_be_drawn() {
        for c in ['─', '╭', '█', '▌', '◢', '◥', '\u{E0B0}'] {
            assert!(is_shape(c));
        }
        // The triangle at the bottom right leaves the top left empty.
        assert_eq!((empty_corner('◢'), empty_corner('◤')), (Some(0), Some(2)));
        assert!(!is_shape('═') && !is_shape('a') && !is_shape('░'));
    }
}
