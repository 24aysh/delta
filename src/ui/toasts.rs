//! Notifications in the bottom right corner.

use std::time::{Duration, Instant};

use egui::{Align2, Area, Id, Order, Rect, Sense, Ui, Vec2, pos2, vec2};

use super::app::App;
use super::codicon;
use super::draw::{self, IconButton, Text};
use super::fonts;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Info,
    Error,
}

struct Toast {
    severity: Severity,
    text: String,
    at: Instant,
}

#[derive(Default)]
pub struct Toasts {
    all: Vec<Toast>,
}

impl Toasts {
    pub fn push(&mut self, severity: Severity, text: String) {
        self.all.retain(|t| t.text != text);
        self.all.push(Toast {
            severity,
            text,
            at: Instant::now(),
        });
        if self.all.len() > 4 {
            self.all.remove(0);
        }
    }

    pub fn len(&self) -> usize {
        self.all.len()
    }

    pub fn clear(&mut self) {
        self.all.clear();
    }

    #[cfg(test)]
    pub fn errors(&self) -> impl Iterator<Item = &str> {
        self.all
            .iter()
            .filter(|t| t.severity == Severity::Error)
            .map(|t| t.text.as_str())
    }
}

impl App {
    pub(super) fn show_toasts(&mut self, ui: &Ui) {
        // Errors stay until they are dismissed.
        const LIFE: Duration = Duration::from_secs(8);
        self.toasts
            .all
            .retain(|t| t.severity == Severity::Error || t.at.elapsed() < LIFE);
        if self.toasts.all.is_empty() {
            return;
        }
        ui.ctx().request_repaint_after(Duration::from_millis(500));
        let theme = self.theme.clone();
        let screen = ui.ctx().content_rect();
        let width = 450.0_f32.min(screen.width() - 40.0);
        let mut bottom = screen.bottom() - 32.0;
        let mut dismissed = None;
        for (i, toast) in self.toasts.all.iter().enumerate().rev() {
            let mut job = egui::text::LayoutJob::default();
            job.append(&toast.text, 0.0, Text::new(theme.notification_fg).format());
            job.wrap.max_width = width - 80.0;
            job.wrap.max_rows = 8;
            fonts::note_text(&job.text);
            let galley = ui.painter().layout_job(job);
            let height = (galley.size().y + 24.0).max(42.0);
            let pos = pos2(screen.right() - width - 14.0, bottom - height);
            Area::new(Id::new(("toast", i)))
                .order(Order::Foreground)
                .fixed_pos(pos)
                .show(ui.ctx(), |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
                    let painter = ui.painter();
                    draw::floating_box(painter, rect, 5, theme.notification_bg, &theme);
                    let (glyph, color) = match toast.severity {
                        Severity::Info => (codicon::INFO, theme.info),
                        Severity::Error => (codicon::ERROR, theme.error),
                    };
                    let y = rect.top() + 21.0;
                    draw::icon(painter, pos2(rect.left() + 20.0, y), glyph, 16.0, color);
                    let area = Rect::from_min_max(
                        pos2(rect.left() + 38.0, rect.top()),
                        pos2(rect.right() - 40.0, rect.bottom()),
                    );
                    let fg = theme.notification_fg;
                    draw::paint_galley(painter, area, Align2::LEFT_CENTER, galley, fg);
                    let close =
                        Rect::from_center_size(pos2(rect.right() - 20.0, y), Vec2::splat(22.0));
                    let button = IconButton::new(codicon::CLOSE, "Clear Notification");
                    if button.show(ui, close, &theme).clicked() {
                        dismissed = Some(i);
                    }
                });
            bottom -= height + 8.0;
        }
        if let Some(i) = dismissed {
            self.toasts.all.remove(i);
        }
    }
}
