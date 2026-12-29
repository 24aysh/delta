//! The icons of the activity bar: thin, round lines that are filled in when their view is open.

use std::f32::consts::{FRAC_PI_4, TAU};

use egui::{Color32, Painter, Pos2, Shape, Stroke, Vec2, vec2};

/// The icons are drawn on a square of this size, in points.
const SIZE: f32 = 24.0;
const LINE: f32 = 1.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityIcon {
    Files,
    Search,
    SourceControl,
    Extensions,
    Gear,
}

impl ActivityIcon {
    pub fn paint(self, painter: &Painter, center: Pos2, color: Color32) {
        self.draw(&Pen::new(painter, center, color, None));
    }

    /// The icon of the open view. `background` is what shows through its gaps.
    pub fn paint_filled(
        self,
        painter: &Painter,
        center: Pos2,
        color: Color32,
        background: Color32,
    ) {
        self.draw(&Pen::new(painter, center, color, Some(background)));
    }

    fn draw(self, pen: &Pen<'_>) {
        match self {
            Self::Files => {
                pen.outline(&[
                    (7.4, 2.75, 2.6),
                    (15.9, 2.75, 1.4),
                    (20.5, 7.35, 1.4),
                    (20.5, 18.0, 2.6),
                    (7.4, 18.0, 2.6),
                ]);
                pen.line(&round(
                    &[(4.0, 6.6, 0.0), (4.0, 21.3, 3.7), (16.4, 21.3, 0.0)],
                    false,
                ));
                let fold = [(15.4, 3.2, 0.0), (15.4, 7.8, 1.6), (20.0, 7.8, 0.0)];
                match pen.background {
                    Some(color) => pen.polygon(round(&fold, false), color, Stroke::NONE),
                    None => pen.line(&round(&fold, false)),
                }
                let writing = Pen {
                    color: pen.background.unwrap_or(pen.color),
                    ..*pen
                };
                writing.line(&[vec2(10.9, 11.0), vec2(14.0, 11.0)]);
                writing.line(&[vec2(10.9, 14.2), vec2(17.0, 14.2)]);
            }
            Self::Search => {
                // A lens has nothing to fill, so its line gets stronger.
                let pen = Pen {
                    width: if pen.background.is_some() { 2.1 } else { LINE },
                    background: None,
                    ..*pen
                };
                pen.circle(vec2(10.6, 10.6), 7.6);
                pen.line(&[vec2(16.1, 16.1), vec2(21.0, 21.0)]);
            }
            Self::SourceControl => {
                pen.line(&[vec2(6.2, 7.8), vec2(6.2, 16.2)]);
                pen.line(&round(
                    &[(6.2, 8.4, 0.0), (6.2, 13.9, 5.5), (15.6, 13.9, 0.0)],
                    false,
                ));
                for center in [vec2(6.2, 5.0), vec2(6.2, 19.0), vec2(18.4, 13.9)] {
                    pen.circle(center, 2.8);
                }
            }
            Self::Extensions => {
                for (x, y) in [(8.6, 3.0), (2.2, 14.2), (15.0, 14.2)] {
                    let (right, bottom) = (x + 6.8, y + 6.8);
                    pen.outline(&[
                        (x, y, 1.6),
                        (right, y, 1.6),
                        (right, bottom, 1.6),
                        (x, bottom, 1.6),
                    ]);
                }
            }
            Self::Gear => {
                let mut teeth = Vec::new();
                for tooth in 0..8 {
                    let middle = tooth as f32 * FRAC_PI_4;
                    for (turn, radius) in [(-0.27, 7.3), (-0.17, 9.6), (0.17, 9.6), (0.27, 7.3)] {
                        let at = Vec2::splat(SIZE / 2.0) + Vec2::angled(middle + turn) * radius;
                        teeth.push((at.x, at.y, 0.7));
                    }
                }
                pen.outline(&teeth);
                pen.circle(Vec2::splat(SIZE / 2.0), 3.0);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Pen<'a> {
    painter: &'a Painter,
    corner: Pos2,
    color: Color32,
    width: f32,
    /// What is behind a filled icon.
    background: Option<Color32>,
}

impl<'a> Pen<'a> {
    fn new(
        painter: &'a Painter,
        center: Pos2,
        color: Color32,
        background: Option<Color32>,
    ) -> Self {
        Self {
            painter,
            corner: center - Vec2::splat(SIZE / 2.0),
            color,
            width: LINE,
            background,
        }
    }

    fn stroke(&self) -> Stroke {
        Stroke::new(self.width, self.color)
    }

    fn fill(&self) -> Color32 {
        self.background.map_or(Color32::TRANSPARENT, |_| self.color)
    }

    /// An open line with round ends.
    fn line(&self, points: &[Vec2]) {
        let points: Vec<_> = points.iter().map(|p| self.corner + *p).collect();
        for end in points.first().into_iter().chain(points.last()) {
            self.painter
                .circle_filled(*end, self.width / 2.0, self.color);
        }
        self.painter.add(Shape::line(points, self.stroke()));
    }

    /// A closed shape with round corners, which may only be filled if it is convex.
    fn outline(&self, corners: &[(f32, f32, f32)]) {
        self.polygon(round(corners, true), self.fill(), self.stroke());
    }

    fn polygon(&self, points: Vec<Vec2>, fill: Color32, stroke: Stroke) {
        let points = points.into_iter().map(|p| self.corner + p).collect();
        self.painter.add(if fill == Color32::TRANSPARENT {
            Shape::closed_line(points, stroke)
        } else {
            Shape::convex_polygon(points, fill, stroke)
        });
    }

    fn circle(&self, center: Vec2, radius: f32) {
        let steps = 32;
        let points = (0..steps)
            .map(|i| center + Vec2::angled(i as f32 / steps as f32 * TAU) * radius)
            .collect();
        self.polygon(points, self.fill(), self.stroke());
    }
}

/// Rounds the corners of a line. Each one has the distance from which on it is round.
fn round(corners: &[(f32, f32, f32)], closed: bool) -> Vec<Vec2> {
    const STEPS: usize = 6;
    let n = corners.len();
    let at = |i: usize| vec2(corners[i % n].0, corners[i % n].1);
    let mut points = Vec::new();
    for (i, &(x, y, distance)) in corners.iter().enumerate() {
        let corner = vec2(x, y);
        let is_end = !closed && (i == 0 || i + 1 == n);
        if is_end || distance <= 0.0 {
            points.push(corner);
            continue;
        }
        let from = corner + (at(i + n - 1) - corner).normalized() * distance;
        let to = corner + (at(i + 1) - corner).normalized() * distance;
        // A curve that is very close to a part of a circle.
        const PULL: f32 = 0.552;
        let (a, b) = (from + (corner - from) * PULL, to + (corner - to) * PULL);
        points.extend((0..=STEPS).map(|step| {
            let t = step as f32 / STEPS as f32;
            let u = 1.0 - t;
            from * (u * u * u) + a * (3.0 * u * u * t) + b * (3.0 * u * t * t) + to * (t * t * t)
        }));
    }
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_stay_on_their_square() {
        let ctx = egui::Context::default();
        let icons = [
            ActivityIcon::Files,
            ActivityIcon::Search,
            ActivityIcon::SourceControl,
            ActivityIcon::Extensions,
            ActivityIcon::Gear,
        ];
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for icon in icons {
                let center = Pos2::new(100.0, 100.0);
                icon.paint(ui.painter(), center, Color32::WHITE);
                icon.paint_filled(ui.painter(), center, Color32::WHITE, Color32::BLACK);
            }
        });
        let square = egui::Rect::from_center_size(Pos2::new(100.0, 100.0), Vec2::splat(SIZE));
        assert!(output.shapes.len() > 2 * icons.len());
        for clipped in &output.shapes {
            let bounds = clipped.shape.visual_bounding_rect();
            assert!(square.contains_rect(bounds), "{bounds:?}");
        }
    }

    #[test]
    fn corners_are_round() {
        let points = round(
            &[(0.0, 0.0, 0.0), (10.0, 0.0, 4.0), (10.0, 10.0, 0.0)],
            false,
        );
        assert_eq!(points.first(), Some(&vec2(0.0, 0.0)));
        assert_eq!(points.last(), Some(&vec2(10.0, 10.0)));
        // The middle of the curve is as far from the center of the circle as its ends.
        let middle = points[points.len() / 2] - vec2(6.0, 4.0);
        assert!((middle.length() - 4.0).abs() < 0.01, "{middle:?}");
    }
}
