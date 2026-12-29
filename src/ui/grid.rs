//! Monospace cell grid shared by the editor, the diff view and the terminal.
//!
//! ASCII runs are laid out in one go. Everything else is placed cell by cell, so glyphs from
//! fallback fonts can never push the rest of a line off the grid.

use egui::epaint::text::ByteIndex;
use egui::text::{LayoutJob, LayoutSection, TextFormat, TextWrapping};
use egui::{Color32, Context, FontId, Painter, Pos2, Stroke, pos2};

use super::draw::weight;
use super::fonts;

#[derive(Clone, Debug, PartialEq)]
pub struct Metrics {
    pub font: FontId,
    /// Cell size in points; the width is a whole number of pixels.
    pub width: f32,
    pub height: f32,
    spacing: f32,
    text_offset: f32,
    weight: f32,
    ligatures: bool,
}

impl Metrics {
    /// Used until the first frame knows the real fonts.
    pub fn placeholder() -> Self {
        Self {
            font: super::fonts::ui(14.0),
            width: 8.0,
            height: 19.0,
            spacing: 0.0,
            text_offset: 0.0,
            weight: 400.0,
            ligatures: false,
        }
    }

    /// `line_height` is in points.
    pub fn new(
        ctx: &Context,
        font: FontId,
        line_height: f32,
        weight: f32,
        ligatures: bool,
    ) -> Self {
        let ppp = ctx.pixels_per_point();
        let (natural, row) = ctx.fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
        let width = (natural * ppp).round().max(1.0) / ppp;
        let height = (line_height * ppp).round().max(1.0) / ppp;
        Self {
            width,
            height,
            spacing: width - natural,
            text_offset: ((height - row) / 2.0 * ppp).round() / ppp,
            font,
            weight,
            ligatures,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub color: Color32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

impl Style {
    pub fn plain(color: Color32) -> Self {
        Self {
            color,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
        }
    }
}

struct Piece {
    column: usize,
    /// Column right after this piece.
    end: usize,
    ascii: bool,
    job: LayoutJob,
    style: Option<Style>,
}

/// Collects the styled characters of one line and paints them on the grid.
pub struct Line<'a> {
    metrics: &'a Metrics,
    pieces: Vec<Piece>,
    run: String,
    run_style: Option<Style>,
}

impl<'a> Line<'a> {
    pub fn new(metrics: &'a Metrics) -> Self {
        Self {
            metrics,
            pieces: Vec::new(),
            run: String::new(),
            run_style: None,
        }
    }

    /// Adds `c` at `column`, occupying `cells` cells. Columns must not decrease.
    pub fn push(&mut self, column: usize, c: char, cells: usize, style: Style) {
        let ascii = c.is_ascii() && !c.is_ascii_control();
        fonts::note_char(c);
        if cells == 0 && !ascii {
            // Combining mark: belongs to the previous character.
            if let Some(style) = self.run_style {
                self.run.push(c);
                self.run_style = Some(style);
            }
            return;
        }
        let blank = c == ' ' && !style.underline && !style.strike;
        let extends = self
            .pieces
            .last()
            .is_some_and(|p| p.ascii && ascii && p.end == column);
        if !extends {
            if blank {
                return;
            }
            self.flush();
            self.pieces.push(Piece {
                column,
                end: column,
                ascii,
                job: LayoutJob {
                    wrap: TextWrapping::no_max_width(),
                    ..Default::default()
                },
                style: None,
            });
        }
        // Text is shaped per section, so ending the section keeps two symbols from joining.
        if !self.metrics.ligatures
            && c.is_ascii_punctuation()
            && self.run.ends_with(|last: char| last.is_ascii_punctuation())
        {
            let current = self.run_style;
            self.flush();
            self.run_style = current;
        }
        // Blanks take over the style around them, which keeps runs long.
        if self.run_style != Some(style) && !blank {
            self.flush();
            self.run_style = Some(style);
        }
        self.run.push(c);
        if let Some(piece) = self.pieces.last_mut() {
            piece.end = column + cells;
        }
    }

    fn flush(&mut self) {
        if let (Some(style), Some(piece)) = (self.run_style, self.pieces.last_mut())
            && !self.run.is_empty()
        {
            let m = self.metrics;
            let line = |on| {
                if on {
                    Stroke::new(1.0, style.color)
                } else {
                    Stroke::NONE
                }
            };
            let format = TextFormat {
                font_id: m.font.clone(),
                extra_letter_spacing: if piece.ascii { m.spacing } else { 0.0 },
                color: style.color,
                italics: style.italic,
                underline: line(style.underline),
                strikethrough: line(style.strike),
                coords: weight(if style.bold {
                    m.weight.max(700.0)
                } else {
                    m.weight
                }),
                ..Default::default()
            };
            // Not `append`: it merges equal sections, and text is shaped per section, so symbols
            // that were split on purpose would join into ligatures again.
            let start = piece.job.text.len();
            piece.job.text.push_str(&self.run);
            piece.job.sections.push(LayoutSection {
                leading_space: 0.0,
                byte_range: ByteIndex(start)..ByteIndex(piece.job.text.len()),
                format,
            });
            piece.style = Some(style);
        }
        self.run.clear();
        self.run_style = None;
    }

    /// Paints with column 0 of the line at `origin`.
    pub fn paint(mut self, painter: &Painter, origin: Pos2) {
        self.flush();
        for piece in self.pieces {
            let Some(style) = piece.style else { continue };
            let x = origin.x + piece.column as f32 * self.metrics.width;
            let galley = painter.layout_job(piece.job);
            let pos = pos2(x, origin.y + self.metrics.text_offset);
            painter.galley(pos, galley, style.color);
        }
    }
}
