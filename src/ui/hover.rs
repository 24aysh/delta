//! Popups at the text: information about the word under the pointer, and help with a call.

use std::ops::Range;

use egui::{Area, Id, Order, Pos2, Rect, Sense, Ui, WidgetType, pos2, vec2};

use super::document::{DocId, Grid};
use super::draw::{self, Text};
use super::fonts;
use super::markdown::{Look, Markdown};
use super::problems::{Problem, severity_icon};
use super::theme::Theme;
use crate::core::buffer::Buffer;
use crate::core::wrap::Rows;
use crate::lsp::{Severity, Signature};

const WIDTH: f32 = 560.0;
const HEIGHT: f32 = 320.0;
const PADDING: f32 = 8.0;

struct Notice {
    severity: Severity,
    text: String,
    origin: String,
}

/// What is known about a piece of text.
pub struct Hover {
    pub doc: DocId,
    pub tab: u64,
    pub version: u64,
    pub range: Range<usize>,
    notices: Vec<Notice>,
    texts: Vec<Markdown>,
    /// Asked for with the keyboard, so it does not depend on the pointer.
    pub pinned: bool,
    pub can_fix: bool,
    scroll: f32,
    rect: Option<Rect>,
}

pub enum HoverClick {
    Link(String),
    Fix,
}

impl Hover {
    pub fn new(doc: DocId, tab: u64, version: u64, range: Range<usize>, pinned: bool) -> Self {
        Self {
            doc,
            tab,
            version,
            range,
            notices: Vec::new(),
            texts: Vec::new(),
            pinned,
            can_fix: false,
            scroll: 0.0,
            rect: None,
        }
    }

    pub fn add_problem(&mut self, problem: &Problem) {
        self.notices.push(Notice {
            severity: problem.inner.severity,
            text: problem.inner.message.clone(),
            origin: problem.origin(),
        });
    }

    pub fn add_text(&mut self, markdown: &str) {
        let text = Markdown::parse(markdown);
        if !text.is_empty() {
            self.texts.push(text);
        }
    }

    pub fn has_problems(&self) -> bool {
        !self.notices.is_empty()
    }

    /// Whether the pointer is still at the text or in the popup.
    pub fn holds(&self, pointer: Pos2, buffer: &Buffer, rows: &Rows, grid: &Grid) -> bool {
        self.rect.is_some_and(|r| r.expand(6.0).contains(pointer))
            || grid
                .at(buffer, rows, pointer)
                .is_some_and(|at| self.range.contains(&at))
    }

    pub fn show(
        &mut self,
        ui: &Ui,
        anchor: Rect,
        theme: &Theme,
        code_size: f32,
    ) -> Option<HoverClick> {
        if self.notices.is_empty() && self.texts.is_empty() {
            self.rect = None;
            return None;
        }
        let screen = ui.ctx().content_rect();
        let width = WIDTH.min(screen.width() - 40.0);
        let inner = width - 2.0 * PADDING;
        let look = Look {
            theme,
            size: draw::UI_SIZE,
            code_size,
            page: false,
        };
        let painter = ui.painter();

        // Notices are plain text, whatever chars they contain.
        let notices: Vec<_> = self
            .notices
            .iter()
            .map(|n| {
                let mut job = egui::text::LayoutJob::default();
                job.append(n.text.trim_end(), 0.0, Text::new(theme.foreground).format());
                if !n.origin.is_empty() {
                    job.append(
                        &format!("  {}", n.origin),
                        0.0,
                        Text::new(theme.description).format(),
                    );
                }
                job.wrap.max_width = inner - 22.0;
                (n.severity, painter.layout_job(job))
            })
            .collect();
        let sizes: Vec<_> = self
            .texts
            .iter_mut()
            .map(|t| t.measure(ui, inner, &look))
            .collect();
        let mut widest = notices
            .iter()
            .map(|(_, g)| g.size().x + 22.0)
            .fold(0.0, f32::max);
        widest = sizes.iter().map(|s| s.x).fold(widest, f32::max);
        let fix = self.can_fix && !notices.is_empty();
        let mut content = notices.iter().map(|(_, g)| g.size().y + 6.0).sum::<f32>();
        content += sizes.iter().map(|s| s.y + 6.0).sum::<f32>();
        let parts = usize::from(!notices.is_empty()) + sizes.len();
        content += parts.saturating_sub(1) as f32 * 7.0;
        let footer = if fix { 26.0 } else { 0.0 };

        // Above the line, so that it does not hide what comes next; below if there is no room.
        let wanted = content + 2.0 * PADDING - 6.0 + footer;
        let above = anchor.top() - screen.top();
        let below = screen.bottom() - anchor.bottom();
        let up = above >= wanted.min(HEIGHT) || above > below;
        let height = wanted.min(HEIGHT).min(above.max(below) - 4.0).max(24.0);
        let size = vec2(
            (widest + 2.0 * PADDING).clamp(if fix { 200.0 } else { 40.0 }, width),
            height,
        );
        let y = if up {
            anchor.top() - height
        } else {
            anchor.bottom()
        };
        let x = anchor
            .left()
            .min(screen.right() - size.x - 4.0)
            .max(screen.left() + 4.0);
        let rect = Rect::from_min_size(pos2(x, y), size);
        self.rect = Some(rect);

        let mut click = None;
        let texts = &mut self.texts;
        let scroll = &mut self.scroll;
        Area::new(Id::new("hover"))
            .order(Order::Foreground)
            .fixed_pos(rect.min)
            .fade_in(false)
            .show(ui.ctx(), |ui| {
                ui.allocate_exact_size(size, Sense::click());
                draw::floating_box(ui.painter(), rect, 3, theme.hover_bg, theme);
                let body = rect.with_max_y(rect.bottom() - footer);
                *scroll -= draw::wheel(ui, body).y;
                *scroll = scroll.clamp(
                    0.0,
                    (content + 2.0 * PADDING - 6.0 - body.height()).max(0.0),
                );
                draw::region(ui, body.shrink(1.0), "hover-text", |ui| {
                    let left = rect.left() + PADDING;
                    let mut y = rect.top() + PADDING - *scroll;
                    for (severity, galley) in notices {
                        let (glyph, color) = severity_icon(severity, theme);
                        draw::icon(ui.painter(), pos2(left + 7.0, y + 8.0), glyph, 14.0, color);
                        let next = y + galley.size().y + 6.0;
                        ui.painter()
                            .galley(pos2(left + 22.0, y), galley, theme.foreground);
                        y = next;
                    }
                    let mut first = y <= rect.top() + PADDING - *scroll;
                    for (text, size) in texts.iter_mut().zip(&sizes) {
                        if !std::mem::take(&mut first) {
                            let line =
                                Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), 1.0));
                            draw::fill(ui.painter(), line, theme.widget_border);
                            y += 7.0;
                        }
                        if let Some(link) = text.show(ui, pos2(left, y), inner, &look) {
                            click = Some(HoverClick::Link(link));
                        }
                        y += size.y + 6.0;
                    }
                });
                if fix {
                    let bar = rect
                        .with_min_y(rect.bottom() - footer)
                        .shrink2(vec2(1.0, 1.0));
                    draw::border_top(ui.painter(), bar, theme.widget_border);
                    let response = ui.interact(bar, Id::new("hover-fix"), Sense::click());
                    draw::name(&response, WidgetType::Button, "Quick Fix");
                    let mut text = Text::new(theme.link);
                    text = if response.hovered() {
                        text.bold()
                    } else {
                        text
                    };
                    text.left(
                        ui.painter(),
                        bar.shrink2(vec2(PADDING, 0.0)),
                        "Quick Fix... (Ctrl+.)",
                    );
                    if response.clicked() {
                        click = Some(HoverClick::Fix);
                    }
                }
            });
        click
    }
}

/// The function whose arguments are being typed.
pub struct Call {
    pub doc: DocId,
    pub tab: u64,
    /// Cursor and version of the text that the answer belongs to.
    pub seen: (usize, u64),
    signature: Signature,
    docs: Option<Markdown>,
}

impl Call {
    pub fn new(doc: DocId, tab: u64, seen: (usize, u64), signature: Signature) -> Self {
        let docs = signature.documentation.as_deref().map(Markdown::parse);
        Self {
            doc,
            tab,
            seen,
            signature,
            docs: docs.filter(|d| !d.is_empty()),
        }
    }

    pub fn show(&mut self, ui: &Ui, caret: Rect, theme: &Theme, code_size: f32) {
        let screen = ui.ctx().content_rect();
        let width = WIDTH.min(screen.width() - 40.0);
        let font = fonts::editor(code_size);
        let format = |color, underline: bool| egui::TextFormat {
            font_id: font.clone(),
            color,
            underline: if underline {
                egui::Stroke::new(1.0, color)
            } else {
                egui::Stroke::NONE
            },
            ..Default::default()
        };
        let mut job = egui::text::LayoutJob::default();
        let marked = self.signature.parameter.clone().unwrap_or(0..0);
        let (mut part, mut lit) = (String::new(), false);
        for (i, c) in self.signature.label.chars().enumerate() {
            if marked.contains(&i) != lit {
                let color = if lit {
                    theme.list_highlight
                } else {
                    theme.foreground
                };
                job.append(&std::mem::take(&mut part), 0.0, format(color, lit));
                lit = !lit;
            }
            part.push(c);
        }
        job.append(
            &part,
            0.0,
            format(
                if lit {
                    theme.list_highlight
                } else {
                    theme.foreground
                },
                lit,
            ),
        );
        let counter = (self.signature.count > 1)
            .then(|| format!("{}/{}", self.signature.index + 1, self.signature.count));
        let counter_width = if counter.is_some() { 34.0 } else { 0.0 };
        job.wrap.max_width = width - 2.0 * PADDING - counter_width;
        fonts::note_text(&job.text);
        let label = ui.painter().layout_job(job);
        let look = Look {
            theme,
            size: draw::UI_SIZE,
            code_size,
            page: false,
        };
        let docs = self
            .docs
            .as_mut()
            .map(|d| d.measure(ui, width - 2.0 * PADDING, &look));
        let docs_height = docs.map_or(0.0, |s| s.y.min(120.0) + 9.0);
        let widest = (label.size().x + counter_width).max(docs.map_or(0.0, |s| s.x));
        let size = vec2(widest + 2.0 * PADDING, label.size().y + 8.0 + docs_height);
        let y = if caret.top() - size.y > screen.top() {
            caret.top() - size.y
        } else {
            caret.bottom() + 2.0
        };
        let x = caret
            .left()
            .min(screen.right() - size.x - 4.0)
            .max(screen.left() + 4.0);
        let rect = Rect::from_min_size(pos2(x, y), size);
        Area::new(Id::new("signature"))
            .order(Order::Foreground)
            .fixed_pos(rect.min)
            .interactable(false)
            .fade_in(false)
            .show(ui.ctx(), |ui| {
                ui.allocate_exact_size(size, Sense::hover());
                draw::floating_box(ui.painter(), rect, 3, theme.hover_bg, theme);
                let mut at = rect.min + vec2(PADDING, 4.0);
                if let Some(counter) = counter {
                    let area = Rect::from_min_size(at, vec2(counter_width, 18.0));
                    Text::new(theme.description)
                        .size(12.0)
                        .left(ui.painter(), area, &counter);
                    at.x += counter_width;
                }
                let bottom = at.y + label.size().y + 4.0;
                ui.painter().galley(at, label, theme.foreground);
                if let Some(docs) = &mut self.docs {
                    let line =
                        Rect::from_min_size(pos2(rect.left(), bottom), vec2(rect.width(), 1.0));
                    draw::fill(ui.painter(), line, theme.widget_border);
                    let body = rect.with_min_y(bottom + 1.0).shrink(1.0);
                    draw::region(ui, body, "signature-docs", |ui| {
                        docs.show(
                            ui,
                            pos2(rect.left() + PADDING, bottom + 5.0),
                            width - 2.0 * PADDING,
                            &look,
                        );
                    });
                }
            });
    }
}
