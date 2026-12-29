//! Small painting and widget helpers shared by every part of the workbench.

use std::sync::Arc;

use std::f32::consts::FRAC_PI_2;

use egui::emath::GuiRounding as _;
use egui::epaint::text::VariationCoords;
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Galley, Id, Key, Mesh, Modifiers, Painter, Pos2,
    Rect, Response, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType, pos2,
    vec2,
};

use super::fonts;
use super::theme::Theme;

pub const UI_SIZE: f32 = 13.0;

/// How to lay out one line of interface text.
#[derive(Clone, Copy)]
pub struct Text {
    pub size: f32,
    pub color: Color32,
    pub weight: f32,
    pub italics: bool,
    pub strike: bool,
}

impl Text {
    pub fn new(color: Color32) -> Self {
        Self {
            size: UI_SIZE,
            color,
            weight: 400.0,
            italics: false,
            strike: false,
        }
    }

    pub fn size(self, size: f32) -> Self {
        Self { size, ..self }
    }

    pub fn bold(self) -> Self {
        Self {
            weight: 600.0,
            ..self
        }
    }

    pub fn italics(self, italics: bool) -> Self {
        Self { italics, ..self }
    }

    pub fn strike(self, strike: bool) -> Self {
        Self { strike, ..self }
    }

    pub fn format(&self) -> TextFormat {
        TextFormat {
            font_id: fonts::ui(self.size),
            color: self.color,
            italics: self.italics,
            coords: weight(self.weight),
            strikethrough: if self.strike {
                Stroke::new(1.0, self.color)
            } else {
                Stroke::NONE
            },
            ..Default::default()
        }
    }

    pub fn layout(&self, painter: &Painter, text: &str, max_width: f32) -> Arc<Galley> {
        fonts::note_text(text);
        let mut job = LayoutJob::default();
        job.append(text, 0.0, self.format());
        truncate(&mut job, max_width);
        painter.layout_job(job)
    }

    /// Draws vertically centered in `rect`, truncated to its width. Returns the text's rect.
    pub fn left(&self, painter: &Painter, rect: Rect, text: &str) -> Rect {
        self.aligned(painter, rect, Align2::LEFT_CENTER, text)
    }

    pub fn center(&self, painter: &Painter, rect: Rect, text: &str) -> Rect {
        self.aligned(painter, rect, Align2::CENTER_CENTER, text)
    }

    pub fn right(&self, painter: &Painter, rect: Rect, text: &str) -> Rect {
        self.aligned(painter, rect, Align2::RIGHT_CENTER, text)
    }

    fn aligned(&self, painter: &Painter, rect: Rect, align: Align2, text: &str) -> Rect {
        let galley = self.layout(painter, text, rect.width());
        paint_galley(painter, rect, align, galley, self.color)
    }

    pub fn width(&self, painter: &Painter, text: &str) -> f32 {
        self.layout(painter, text, f32::INFINITY).size().x
    }
}

pub fn weight(value: f32) -> VariationCoords {
    VariationCoords::new([(b"wght", value)])
}

pub fn truncate(job: &mut LayoutJob, max_width: f32) {
    job.wrap = if max_width.is_finite() {
        TextWrapping::truncate_at_width(max_width.max(0.0))
    } else {
        TextWrapping::no_max_width()
    };
}

pub fn paint_galley(
    painter: &Painter,
    rect: Rect,
    align: Align2,
    galley: Arc<Galley>,
    color: Color32,
) -> Rect {
    let placed = align.align_size_within_rect(galley.size(), rect);
    let ppp = painter.pixels_per_point();
    let min = pos2(
        (placed.min.x * ppp).round() / ppp,
        (placed.min.y * ppp).round() / ppp,
    );
    painter.galley(min, galley, color);
    placed
}

/// Text where the chars at `positions` use another color, as in fuzzy match results.
pub fn highlighted(text: &str, positions: &[usize], normal: Text, highlight: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    let strong = Text {
        color: highlight,
        ..normal
    }
    .bold();
    let mut run = String::new();
    let mut run_is_hit = false;
    let mut flush = |run: &mut String, hit: bool| {
        if !run.is_empty() {
            let format = if hit {
                strong.format()
            } else {
                normal.format()
            };
            job.append(run, 0.0, format);
            run.clear();
        }
    };
    for (i, c) in text.chars().enumerate() {
        let hit = positions.binary_search(&i).is_ok();
        if hit != run_is_hit {
            flush(&mut run, run_is_hit);
            run_is_hit = hit;
        }
        run.push(c);
    }
    flush(&mut run, run_is_hit);
    job
}

pub fn icon(painter: &Painter, center: Pos2, glyph: char, size: f32, color: Color32) {
    painter.text(
        center,
        Align2::CENTER_CENTER,
        glyph,
        fonts::codicon(size),
        color,
    );
}

pub fn file_icon(painter: &Painter, center: Pos2, (glyph, color): (char, Color32)) {
    painter.text(
        center,
        Align2::CENTER_CENTER,
        glyph,
        fonts::seti(19.0),
        color,
    );
}

pub fn fill(painter: &Painter, rect: Rect, color: Color32) {
    painter.rect_filled(rect, 0.0, color);
}

/// One physical-pixel-aligned border line along a side of `rect`, inside it.
pub fn border_top(painter: &Painter, rect: Rect, color: Color32) {
    fill(
        painter,
        Rect::from_min_size(rect.min, vec2(rect.width(), 1.0)),
        color,
    );
}

pub fn border_bottom(painter: &Painter, rect: Rect, color: Color32) {
    let min = pos2(rect.min.x, rect.max.y - 1.0);
    fill(
        painter,
        Rect::from_min_size(min, vec2(rect.width(), 1.0)),
        color,
    );
}

pub fn border_left(painter: &Painter, rect: Rect, color: Color32) {
    fill(
        painter,
        Rect::from_min_size(rect.min, vec2(1.0, rect.height())),
        color,
    );
}

pub fn border_right(painter: &Painter, rect: Rect, color: Color32) {
    let min = pos2(rect.max.x - 1.0, rect.min.y);
    fill(
        painter,
        Rect::from_min_size(min, vec2(1.0, rect.height())),
        color,
    );
}

/// Gives a finished area round corners and a border. egui can only clip to rectangles, so the
/// corners are painted over with the color of the window.
pub fn card(painter: &Painter, rect: Rect, window: Color32, border: Color32) {
    const RADIUS: f32 = 8.0;
    const STEPS: u32 = 10;
    let rect = rect.round_to_pixels(painter.pixels_per_point());
    for (corner, x, y) in [
        (rect.left_top(), 1.0, 1.0),
        (rect.right_top(), -1.0, 1.0),
        (rect.left_bottom(), 1.0, -1.0),
        (rect.right_bottom(), -1.0, -1.0),
    ] {
        let mut mesh = Mesh::default();
        mesh.colored_vertex(corner, window);
        for step in 0..=STEPS {
            let (sin, cos) = (step as f32 / STEPS as f32 * FRAC_PI_2).sin_cos();
            let on_arc = vec2(x * (1.0 - cos), y * (1.0 - sin)) * RADIUS;
            mesh.colored_vertex(corner + on_arc, window);
            if step > 0 {
                mesh.add_triangle(0, step, step + 1);
            }
        }
        painter.add(mesh);
    }
    outline(painter, rect, RADIUS, border);
}

/// The part of a row in a list that is highlighted.
fn row_area(rect: Rect) -> Rect {
    rect.shrink2(vec2(4.0, 0.0))
}

const ROW_RADIUS: f32 = 4.0;

/// Highlights a row of a list.
pub fn row(painter: &Painter, rect: Rect, color: Color32) {
    painter.rect_filled(row_area(rect), ROW_RADIUS, color);
}

/// Shows that a row has the keyboard focus.
pub fn row_outline(painter: &Painter, rect: Rect, color: Color32) {
    outline(painter, row_area(rect), ROW_RADIUS, color);
}

pub fn outline(painter: &Painter, rect: Rect, radius: f32, color: Color32) {
    painter.rect_stroke(rect, radius, Stroke::new(1.0, color), StrokeKind::Inside);
}

/// A floating box with VS Code's shadow and border.
pub fn floating_box(painter: &Painter, rect: Rect, radius: u8, bg: Color32, theme: &Theme) {
    let shadow = egui::Shadow {
        offset: [0, 2],
        blur: 12,
        spread: 0,
        color: theme.shadow,
    };
    painter.add(shadow.as_shape(rect, CornerRadius::same(radius)));
    painter.rect(
        rect,
        CornerRadius::same(radius),
        bg,
        Stroke::new(1.0, theme.widget_border),
        StrokeKind::Inside,
    );
}

/// Runs `f` in a child ui that covers `rect` and is clipped to it.
pub fn region<R>(ui: &mut Ui, rect: Rect, salt: &str, f: impl FnOnce(&mut Ui) -> R) -> R {
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect).id_salt(salt));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    f(&mut child)
}

/// Gives a custom-painted widget an accessible name, and the pointer a hand over what can be clicked.
pub fn name(response: &Response, kind: WidgetType, label: &str) {
    name_if(response, kind, label, true);
}

/// Like `name`, for something that cannot always be clicked.
pub fn name_if(response: &Response, kind: WidgetType, label: &str, enabled: bool) {
    response.widget_info(|| WidgetInfo::labeled(kind, enabled, label));
    let is_clickable = matches!(
        kind,
        WidgetType::Button | WidgetType::Link | WidgetType::CollapsingHeader
    );
    if enabled && is_clickable && response.hovered() {
        response.ctx.set_cursor_icon(CursorIcon::PointingHand);
    }
}

pub struct IconButton<'a> {
    pub glyph: char,
    pub label: &'a str,
    pub size: f32,
    pub color: Option<Color32>,
    pub enabled: bool,
    /// Tells equal buttons in different rows apart.
    pub salt: usize,
}

impl<'a> IconButton<'a> {
    pub fn new(glyph: char, label: &'a str) -> Self {
        Self {
            glyph,
            label,
            size: 16.0,
            color: None,
            enabled: true,
            salt: 0,
        }
    }

    pub fn salt(self, salt: usize) -> Self {
        Self { salt, ..self }
    }

    pub fn color(self, color: Color32) -> Self {
        Self {
            color: Some(color),
            ..self
        }
    }

    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    pub fn show(self, ui: &Ui, rect: Rect, theme: &Theme) -> Response {
        let id = ui.id().with(("icon-button", self.label, self.salt));
        let response = ui.interact(rect, id, Sense::click());
        name_if(&response, WidgetType::Button, self.label, self.enabled);
        let painter = ui.painter();
        if response.is_pointer_button_down_on() {
            painter.rect_filled(rect, 5.0, theme.toolbar_active);
        } else if response.hovered() {
            painter.rect_filled(rect, 5.0, theme.toolbar_hover);
        }
        let color = self.color.unwrap_or(theme.icon);
        icon(painter, rect.center(), self.glyph, self.size, color);
        response.on_hover_text(self.label)
    }
}

/// Lays out 22px icon buttons from right to left.
pub struct ToolbarRight {
    x: f32,
    y: f32,
}

impl ToolbarRight {
    pub fn new(rect: Rect, padding: f32) -> Self {
        Self {
            x: rect.right() - padding,
            y: rect.center().y,
        }
    }

    pub fn next(&mut self) -> Rect {
        let rect = Rect::from_center_size(pos2(self.x - 11.0, self.y), Vec2::splat(22.0));
        self.x -= 24.0;
        rect
    }

    /// Left edge of what was used so far.
    pub fn left(&self) -> f32 {
        self.x
    }
}

pub fn button(ui: &Ui, rect: Rect, label: &str, primary: bool, theme: &Theme) -> Response {
    let response = ui.interact(rect, ui.id().with(("button", label)), Sense::click());
    name(&response, WidgetType::Button, label);
    let (bg, hover, fg) = if primary {
        (theme.button_bg, theme.button_hover, theme.button_fg)
    } else {
        (theme.button2_bg, theme.button2_hover, theme.button2_fg)
    };
    let painter = ui.painter();
    let bg = if response.hovered() { hover } else { bg };
    painter.rect_filled(rect, 4.0, bg);
    outline(painter, rect, 4.0, theme.button_border);
    Text::new(fg).center(painter, rect, label);
    if response.has_focus() {
        outline(painter, rect.expand(2.0), 5.0, theme.focus);
    }
    response
}

/// A bordered single-line text field. `trailing` is space kept free for buttons on the right.
pub struct Input<'a> {
    pub id: Id,
    pub hint: &'a str,
    pub trailing: f32,
    pub error: bool,
    pub rows: usize,
}

impl<'a> Input<'a> {
    pub fn new(id: Id, hint: &'a str) -> Self {
        Self {
            id,
            hint,
            trailing: 0.0,
            error: false,
            rows: 1,
        }
    }

    pub fn trailing(self, trailing: f32) -> Self {
        Self { trailing, ..self }
    }

    pub fn error(self, error: bool) -> Self {
        Self { error, ..self }
    }

    pub fn rows(self, rows: usize) -> Self {
        Self { rows, ..self }
    }

    pub fn show(self, ui: &mut Ui, rect: Rect, text: &mut String, theme: &Theme) -> Response {
        ui.painter().rect_filled(rect, 4.0, theme.input_bg);
        let mut inner = rect.shrink2(vec2(6.0, 0.0));
        inner.max.x -= self.trailing;
        let font = fonts::ui(UI_SIZE);
        let row = ui.ctx().fonts_mut(|f| f.row_height(&font));
        let top = if self.rows > 1 {
            rect.top() + 4.0
        } else {
            (rect.center().y - row / 2.0).round()
        };
        inner.min.y = top;
        let edit = if self.rows > 1 {
            egui::TextEdit::multiline(text)
        } else {
            egui::TextEdit::singleline(text)
        };
        let response = region(ui, rect.with_max_x(inner.max.x), "input", |ui| {
            ui.place(
                inner,
                edit.id(self.id)
                    .font(font)
                    .text_color(theme.input_fg)
                    .frame(egui::Frame::NONE)
                    .margin(0.0)
                    .desired_width(inner.width())
                    .desired_rows(self.rows),
            )
        });
        if text.is_empty() {
            // egui would wrap a long hint; this one is cut off with an ellipsis.
            let line = inner.with_max_y(inner.top() + row);
            Text::new(theme.input_placeholder).left(ui.painter(), line, self.hint);
        }
        let border = if self.error {
            theme.error
        } else if response.has_focus() {
            theme.focus
        } else {
            theme.input_border
        };
        outline(ui.painter(), rect, 4.0, border);
        response
    }
}

/// Makes Tab go from one input to another instead of to the buttons in between.
/// Call it after both have been shown.
pub fn tab_between(ui: &Ui, inputs: [Id; 2]) {
    for (from, to) in [(inputs[0], inputs[1]), (inputs[1], inputs[0])] {
        if !ui.memory(|m| m.has_focus(from)) {
            continue;
        }
        let tab = ui.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::Tab) || i.consume_key(Modifiers::SHIFT, Key::Tab)
        });
        ui.memory_mut(|m| {
            // Without this egui itself moves the focus before anybody sees the key.
            let filter = egui::EventFilter {
                tab: true,
                ..Default::default()
            };
            m.set_focus_lock_filter(from, filter);
            if tab {
                m.request_focus(to);
            }
        });
        return;
    }
}

/// The small toggles inside search fields.
pub fn option_toggle(
    ui: &Ui,
    rect: Rect,
    glyph: char,
    label: &str,
    on: &mut bool,
    theme: &Theme,
) -> bool {
    let response = ui.interact(rect, ui.id().with(("toggle", label)), Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, *on, label));
    let painter = ui.painter();
    if *on {
        painter.rect_filled(rect, 3.0, theme.option_active_bg);
        outline(painter, rect, 3.0, theme.option_active_border);
    } else if response.hovered() {
        painter.rect_filled(rect, 3.0, theme.toolbar_hover);
    }
    icon(painter, rect.center(), glyph, 16.0, theme.icon);
    let clicked = response.clicked();
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response.on_hover_text(label);
    if clicked {
        *on = !*on;
    }
    clicked
}

/// A VS Code style scrollbar. `offset` is clamped to the content. Returns whether it is dragged.
pub struct Scrollbar {
    pub vertical: bool,
    pub content: f32,
    pub viewport: f32,
}

impl Scrollbar {
    pub fn show(&self, ui: &Ui, id: Id, track: Rect, offset: &mut f32, theme: &Theme) -> bool {
        let max = (self.content - self.viewport).max(0.0);
        *offset = offset.clamp(0.0, max);
        if max <= 0.5 {
            return false;
        }
        let length = if self.vertical {
            track.height()
        } else {
            track.width()
        };
        let thumb = (length * self.viewport / self.content).clamp(20.0_f32.min(length), length);
        let travel = (length - thumb).max(1.0);
        let start = *offset / max * travel;
        let along = |a: f32, b: f32| {
            if self.vertical {
                Rect::from_min_max(
                    pos2(track.left(), track.top() + a),
                    pos2(track.right(), track.top() + b),
                )
            } else {
                Rect::from_min_max(
                    pos2(track.left() + a, track.top()),
                    pos2(track.left() + b, track.bottom()),
                )
            }
        };
        let response = ui.interact(track, id, Sense::click_and_drag());
        let axis = |p: Pos2| {
            if self.vertical {
                p.y - track.top()
            } else {
                p.x - track.left()
            }
        };
        let grab_id = id.with("grab");
        if let Some(pointer) = response.interact_pointer_pos() {
            let at = axis(pointer);
            let grab = if ui.input(|i| i.pointer.primary_pressed()) {
                // Clicking the track jumps there; grabbing the thumb keeps its position.
                let inside = (start..start + thumb).contains(&at);
                let grab = if inside { at - start } else { thumb / 2.0 };
                ui.data_mut(|d| d.insert_temp(grab_id, grab));
                grab
            } else {
                ui.data(|d| d.get_temp(grab_id)).unwrap_or(thumb / 2.0)
            };
            *offset = ((at - grab) / travel * max).clamp(0.0, max);
        }
        let start = *offset / max * travel;
        let hovering = ui.rect_contains_pointer(ui.clip_rect());
        let dragged = response.is_pointer_button_down_on();
        let color = if dragged {
            theme.scrollbar_active
        } else if response.hovered() {
            theme.scrollbar_hover
        } else if hovering {
            theme.scrollbar
        } else {
            Color32::TRANSPARENT
        };
        // Some space around it, unless the bar is only a line.
        let thickness = if self.vertical {
            track.width()
        } else {
            track.height()
        };
        let space = (thickness * 0.22).floor();
        let thumb = along(start, start + thumb).shrink(space);
        ui.painter()
            .rect_filled(thumb, thickness / 2.0 - space, color);
        dragged
    }
}

/// Scroll wheel movement when the pointer is over `rect`.
pub fn wheel(ui: &Ui, rect: Rect) -> Vec2 {
    if ui.rect_contains_pointer(rect) {
        ui.input(|i| i.smooth_scroll_delta)
    } else {
        Vec2::ZERO
    }
}

/// A scrolling list of equally high rows where only the visible ones are drawn.
pub struct List {
    pub id: Id,
    pub row_height: f32,
    pub len: usize,
}

impl List {
    /// Calls `row(ui, index, rect)` for visible rows. `reveal` scrolls an index into view.
    pub fn show(
        &self,
        ui: &mut Ui,
        rect: Rect,
        scroll: &mut f32,
        reveal: Option<usize>,
        theme: &Theme,
        mut row: impl FnMut(&mut Ui, usize, Rect),
    ) {
        *scroll -= wheel(ui, rect).y;
        let content = self.len as f32 * self.row_height;
        if let Some(index) = reveal {
            let top = index as f32 * self.row_height;
            *scroll = scroll.clamp((top + self.row_height - rect.height()).min(top), top);
        }
        *scroll = scroll.clamp(0.0, (content - rect.height()).max(0.0));
        region(ui, rect, "list", |ui| {
            let first = (*scroll / self.row_height) as usize;
            let count = (rect.height() / self.row_height).ceil() as usize + 1;
            for index in first..self.len.min(first + count) {
                let top = rect.top() + index as f32 * self.row_height - *scroll;
                let row_rect = Rect::from_min_size(
                    pos2(rect.left(), top.round()),
                    vec2(rect.width(), self.row_height),
                );
                row(ui, index, row_rect);
            }
            let bar = Scrollbar {
                vertical: true,
                content,
                viewport: rect.height(),
            };
            let track = rect.with_min_x(rect.right() - 10.0);
            bar.show(ui, self.id.with("scrollbar"), track, scroll, theme);
        });
    }
}

/// Moves a list selection with the arrow and page keys. Returns true if it moved.
pub fn list_keys(ui: &Ui, selected: &mut usize, len: usize, page: usize, wrap: bool) -> bool {
    if len == 0 {
        return false;
    }
    let before = *selected;
    let last = len - 1;
    ui.input_mut(|i| {
        let mut pressed = |key| i.consume_key(egui::Modifiers::NONE, key);
        if pressed(Key::ArrowDown) {
            *selected = if *selected >= last && wrap {
                0
            } else {
                (*selected + 1).min(last)
            };
        }
        if pressed(Key::ArrowUp) {
            *selected = match *selected {
                0 if wrap => last,
                n => n.saturating_sub(1),
            };
        }
        if pressed(Key::PageDown) {
            *selected = (*selected + page).min(last);
        }
        if pressed(Key::PageUp) {
            *selected = selected.saturating_sub(page);
        }
    });
    *selected != before
}

#[cfg(test)]
mod tests {
    use egui::{Context, Event, RawInput};

    use super::*;

    #[test]
    fn a_hand_over_what_can_be_clicked() {
        let pointer_over = |kind: WidgetType, enabled: bool| {
            let ctx = Context::default();
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(100.0));
            let mut icon = CursorIcon::Default;
            // Only the second frame knows the widgets that the pointer can be over.
            for _ in 0..2 {
                let input = RawInput {
                    screen_rect: Some(rect),
                    events: vec![Event::PointerMoved(pos2(50.0, 50.0))],
                    ..RawInput::default()
                };
                let output = ctx.run_ui(input, |ui| {
                    let response = ui.interact(rect, Id::new("widget"), Sense::click());
                    name_if(&response, kind, "Widget", enabled);
                });
                icon = output.platform_output.cursor_icon;
            }
            icon
        };
        assert_eq!(
            pointer_over(WidgetType::Button, true),
            CursorIcon::PointingHand
        );
        assert_eq!(
            pointer_over(WidgetType::Link, true),
            CursorIcon::PointingHand
        );
        assert_eq!(pointer_over(WidgetType::Button, false), CursorIcon::Default);
        assert_eq!(pointer_over(WidgetType::Other, true), CursorIcon::Default);
    }
}
