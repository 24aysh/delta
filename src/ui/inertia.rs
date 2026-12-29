//! What makes scrolling with a touchpad feel right: views glide on after a flick, a swipe keeps its
//! direction, and text that is pulled past its side gives way a little.
//!
//! Wayland says when the fingers leave the touchpad but leaves the rest to the program. The glide
//! is added to the input as more touchpad events, so that every view scrolls the same way.

use egui::{Context, Event, Id, Modifiers, MouseWheelUnit, Pos2, RawInput, TouchPhase, Ui, Vec2};

/// Seconds after which about a third of the speed is left.
const FADE: f32 = 0.4;
/// Speeds in points per second.
const SLOWEST: f32 = 20.0;
const START: f32 = 80.0;
const FASTEST: f32 = 12_000.0;
/// The speed at the end counts, not that of the whole gesture.
const WINDOW: f64 = 0.1;
/// Fingers that rested this long before they left do not want a glide.
const REST: f64 = 0.05;
/// A pointer that moves this far has other plans.
const LEEWAY: f32 = 8.0;
/// How far text can be pulled past its side, in points.
const STRETCH: f32 = 24.0;
/// How much of a movement arrives there at first. It gets less the further the text is.
const GIVE: f32 = 0.3;
/// Seconds after which about a third of that is left once the fingers are gone.
const RETURN: f32 = 0.07;

/// Where egui keeps whether fingers are scrolling, for the views.
const FINGERS: &str = "fingers-on-touchpad";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    X,
    Y,
}

/// How far the text of a view is pulled past its side: below zero on the left.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stretch(f32);

impl Stretch {
    pub fn get(self) -> f32 {
        self.0
    }

    /// Scrolls sideways by `by`, but not beyond `max`. To be called in every frame.
    pub fn scroll(&mut self, ui: &Ui, rect: egui::Rect, offset: &mut f32, by: f32, max: f32) {
        let fingers = ui.data(|d| d.get_temp(Id::new(FINGERS))).unwrap_or(false);
        let held = fingers && ui.rect_contains_pointer(rect);
        let passed = ui.input(|i| i.stable_dt).min(0.1);
        self.step(offset, by, max, held, passed);
        if self.0 != 0.0 && !held {
            ui.ctx().request_repaint();
        }
    }

    fn step(&mut self, offset: &mut f32, mut by: f32, max: f32, held: bool, passed: f32) {
        if self.0 * by < 0.0 {
            // The way back.
            let back = by.abs().min(self.0.abs()).copysign(by);
            self.0 += back;
            by -= back;
        }
        let wanted = *offset + by;
        // A cursor can be further to the right than `max` knows yet.
        *offset = wanted.clamp(0.0, max.max(*offset).max(0.0));
        if held {
            let pulled = (wanted - *offset) * GIVE * (1.0 - self.0.abs() / STRETCH);
            self.0 = (self.0 + pulled).clamp(-STRETCH, STRETCH);
        } else {
            self.0 *= (-passed / RETURN).exp();
            if self.0.abs() < 0.5 {
                self.0 = 0.0;
            }
        }
    }
}

#[derive(Default)]
pub struct Inertia {
    /// Movements of the fingers with their times.
    moves: Vec<(f64, Vec2)>,
    /// The direction that the gesture keeps to, unless it is a diagonal one.
    axis: Option<Axis>,
    fingers: bool,
    speed: Vec2,
    /// What was left of the glide that the current gesture interrupted.
    carried: Vec2,
    pointer: Option<Pos2>,
    /// egui still has to be told that the glide is over. That would undo a movement in the same
    /// frame, so it is done in the next one.
    ending: bool,
    time: f64,
}

fn wheel(phase: TouchPhase, delta: Vec2) -> Event {
    Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta,
        phase,
        modifiers: Modifiers::NONE,
    }
}

impl Inertia {
    pub fn is_gliding(&self) -> bool {
        self.speed != Vec2::ZERO
    }

    /// To be called with the input of every frame.
    pub fn update(&mut self, ctx: &Context, input: &mut RawInput) {
        let Some(now) = input.time else { return };
        self.apply(now, &mut input.events);
        ctx.data_mut(|d| d.insert_temp(Id::new(FINGERS), self.fingers));
        if self.is_gliding() || self.ending {
            ctx.request_repaint();
        }
    }

    fn apply(&mut self, now: f64, events: &mut Vec<Event>) {
        let passed = (now - self.time).clamp(0.0, 0.1) as f32;
        self.time = now;
        if std::mem::take(&mut self.ending) {
            events.insert(0, wheel(TouchPhase::End, Vec2::ZERO));
        }
        // Fingers that move the pointer do not scroll, even if nobody said that they stopped.
        let moves_pointer = |e: &Event| matches!(e, Event::PointerMoved(_) | Event::PointerGone);
        self.fingers &= !events.iter().any(moves_pointer);
        if !self.is_gliding() && !events.iter().any(|e| matches!(e, Event::MouseWheel { .. })) {
            return;
        }
        let mut glided = self.is_gliding();
        for event in std::mem::take(events) {
            if self.is_gliding() && self.is_stopped_by(&event) {
                self.carried = self.speed;
                self.speed = Vec2::ZERO;
                glided = false;
                events.push(wheel(TouchPhase::End, Vec2::ZERO));
            }
            let Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta,
                phase,
                modifiers,
            } = event
            else {
                events.push(event);
                continue;
            };
            self.fingers = matches!(phase, TouchPhase::Start | TouchPhase::Move);
            if phase != TouchPhase::Move {
                events.push(event);
            }
            match phase {
                TouchPhase::Start | TouchPhase::Move => {
                    if phase == TouchPhase::Start {
                        self.moves.clear();
                        self.axis = None;
                    }
                    // egui ignores the movement of the first event, so it gets another one.
                    if delta != Vec2::ZERO || phase == TouchPhase::Move {
                        events.push(Event::MouseWheel {
                            unit: MouseWheelUnit::Point,
                            delta: self.follow(now, delta),
                            phase: TouchPhase::Move,
                            modifiers,
                        });
                    }
                }
                TouchPhase::End => {
                    if modifiers.is_none() {
                        self.speed = self.flick(now);
                    }
                    self.carried = Vec2::ZERO;
                    self.pointer = None;
                    self.moves.clear();
                    if self.is_gliding() {
                        events.push(wheel(TouchPhase::Start, Vec2::ZERO));
                    }
                }
                TouchPhase::Cancel => self.moves.clear(),
            }
        }
        if glided && self.is_gliding() {
            let left = (-passed / FADE).exp();
            events.push(wheel(TouchPhase::Move, self.speed * FADE * (1.0 - left)));
            self.speed *= left;
            if self.speed.length() < SLOWEST {
                self.speed = Vec2::ZERO;
                self.ending = true;
            }
        }
    }

    /// Takes note of a movement and returns the part of it in the direction of the gesture.
    fn follow(&mut self, now: f64, delta: Vec2) -> Vec2 {
        self.moves.retain(|(at, _)| now - at <= WINDOW);
        self.moves.push((now, delta));
        let way = self.moves.iter().fold(Vec2::ZERO, |way, (_, by)| way + *by);
        let (x, y) = (way.x.abs(), way.y.abs());
        // Nobody moves the fingers exactly up and down.
        self.axis = match self.axis {
            _ if y < x * 0.5 => Some(Axis::X),
            _ if x < y * 0.5 => Some(Axis::Y),
            // It takes more to leave a direction than to find one.
            Some(Axis::X) if y > x * 0.75 => None,
            Some(Axis::Y) if x > y * 0.75 => None,
            axis => axis,
        };
        self.straight(delta)
    }

    fn straight(&self, way: Vec2) -> Vec2 {
        match self.axis {
            Some(Axis::X) => Vec2::new(way.x, 0.0),
            Some(Axis::Y) => Vec2::new(0.0, way.y),
            None => way,
        }
    }

    fn is_stopped_by(&mut self, event: &Event) -> bool {
        match event {
            Event::PointerMoved(pos) => pos.distance(*self.pointer.get_or_insert(*pos)) > LEEWAY,
            Event::Key { pressed, .. } | Event::PointerButton { pressed, .. } => *pressed,
            Event::MouseWheel { .. } | Event::Zoom(_) | Event::Touch { .. } => true,
            Event::Text(_) | Event::Paste(_) | Event::PointerGone | Event::WindowFocused(false) => {
                true
            }
            _ => false,
        }
    }

    /// The speed at which the fingers left.
    fn flick(&self, now: f64) -> Vec2 {
        let (Some((first, begin)), Some((last, _))) = (self.moves.first(), self.moves.last())
        else {
            return Vec2::ZERO;
        };
        let span = last - first;
        if now - last > REST || span < 0.005 {
            return Vec2::ZERO;
        }
        // The first movement happened before the time span.
        let way = self
            .moves
            .iter()
            .fold(-*begin, |way, (_, delta)| way + *delta);
        let mut speed = self.straight(way / span as f32);
        if speed.length() < START {
            return Vec2::ZERO;
        }
        // Several flicks in a row get faster and faster.
        if speed.dot(self.carried) > 0.0 {
            speed += self.carried;
        }
        speed * (FASTEST / speed.length()).min(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f64 = 1.0 / 60.0;

    /// Runs egui with the events of one frame and returns how far it wants to scroll.
    fn frame(ctx: &Context, inertia: &mut Inertia, time: &mut f64, events: Vec<Event>) -> Vec2 {
        *time += FRAME;
        let mut input = RawInput {
            time: Some(*time),
            events,
            ..RawInput::default()
        };
        inertia.update(ctx, &mut input);
        let mut scrolled = Vec2::ZERO;
        drop(ctx.run_ui(input, |ui| scrolled = ui.input(|i| i.smooth_scroll_delta)));
        scrolled
    }

    fn flick(ctx: &Context, inertia: &mut Inertia, time: &mut f64, step: f32) {
        frame(
            ctx,
            inertia,
            time,
            vec![wheel(TouchPhase::Start, Vec2::new(0.0, step))],
        );
        for _ in 0..5 {
            let by = frame(
                ctx,
                inertia,
                time,
                vec![wheel(TouchPhase::Move, Vec2::new(1.0, step))],
            );
            assert_eq!(by, Vec2::new(0.0, step), "directly and straight");
        }
        frame(ctx, inertia, time, vec![wheel(TouchPhase::End, Vec2::ZERO)]);
    }

    fn glide(ctx: &Context, inertia: &mut Inertia, time: &mut f64) -> Vec<Vec2> {
        let mut steps = Vec::new();
        while inertia.is_gliding() {
            steps.push(frame(ctx, inertia, time, Vec::new()));
            assert!(steps.len() < 1000, "it has to stop");
        }
        steps
    }

    #[test]
    fn a_flick_glides_on_and_fades() {
        let (ctx, mut inertia, mut time) = (Context::default(), Inertia::default(), 1.0);
        flick(&ctx, &mut inertia, &mut time, -20.0);
        let steps = glide(&ctx, &mut inertia, &mut time);
        assert!(
            steps.windows(2).all(|s| s[1].y >= s[0].y && s[1].y < 0.0),
            "{steps:?}"
        );
        assert!(steps.iter().all(|s| s.x == 0.0), "straight");
        let way: f32 = steps.iter().map(|s| s.y).sum();
        let expected = -20.0 * 60.0 * FADE;
        assert!((way - expected).abs() < 20.0, "{way} instead of {expected}");
        // egui is ready for the next gesture or a mouse wheel.
        assert_eq!(frame(&ctx, &mut inertia, &mut time, Vec::new()), Vec2::ZERO);
        assert!(!ctx.input(|i| i.is_scrolling()));
    }

    #[test]
    fn a_swipe_keeps_its_direction() {
        let mut inertia = Inertia::default();
        let mut time = 1.0;
        let mut follow = |moves: &[(f32, f32)]| {
            let mut way = Vec2::ZERO;
            for &(x, y) in moves {
                time += FRAME;
                way += inertia.follow(time, Vec2::new(x, y));
            }
            way
        };
        assert_eq!(follow(&[(9.0, 1.0), (9.0, -4.0), (9.0, 6.0)]).y, 0.0);
        // Turning takes a moment, then the other direction is as straight.
        follow(&[(0.0, 20.0); 8]);
        assert_eq!(follow(&[(3.0, 9.0), (-4.0, 9.0)]), Vec2::new(0.0, 18.0));
        follow(&[(10.0, 10.0); 8]);
        assert_eq!(follow(&[(5.0, 6.0)]), Vec2::new(5.0, 6.0), "diagonal");
    }

    #[test]
    fn text_gives_way_at_its_side() {
        let (mut stretch, mut offset) = (Stretch::default(), 5.0);
        stretch.step(&mut offset, 10.0, 100.0, true, 0.016);
        assert_eq!((offset, stretch.0), (15.0, 0.0), "there is room");
        let mut last = 0.0;
        for _ in 0..20 {
            stretch.step(&mut offset, -20.0, 100.0, true, 0.016);
            assert!(offset == 0.0 && stretch.0 <= last && stretch.0 >= -STRETCH);
            last = stretch.0;
        }
        assert!(stretch.0 < -STRETCH * 0.9);
        stretch.step(&mut offset, 0.0, 100.0, true, 0.016);
        assert_eq!(stretch.0, last, "resting fingers hold it");
        // Back first, then on.
        stretch.step(&mut offset, 30.0, 100.0, true, 0.016);
        assert_eq!((offset, stretch.0), (30.0 + last, 0.0));
        // A mouse wheel and a glide just stop.
        stretch.step(&mut offset, 500.0, 100.0, false, 0.016);
        assert_eq!((offset, stretch.0), (100.0, 0.0));
        // A cursor was revealed before the width of its line is known.
        stretch.step(&mut offset, 0.0, 20.0, false, 0.016);
        assert_eq!(offset, 100.0);
    }

    #[test]
    fn flicks_add_up() {
        let (ctx, mut inertia, mut time) = (Context::default(), Inertia::default(), 1.0);
        flick(&ctx, &mut inertia, &mut time, 20.0);
        let once = inertia.speed.y;
        flick(&ctx, &mut inertia, &mut time, 20.0);
        assert!(inertia.speed.y > once * 1.5);
        flick(&ctx, &mut inertia, &mut time, -20.0);
        assert!(inertia.speed.y < 0.0, "the other way starts again");
        for _ in 0..50 {
            flick(&ctx, &mut inertia, &mut time, -90.0);
        }
        assert!(inertia.speed.length() <= FASTEST * 1.001);
    }

    #[test]
    fn only_a_flick_glides() {
        let (ctx, mut inertia, mut time) = (Context::default(), Inertia::default(), 1.0);
        // Fingers that rest before they leave.
        for _ in 0..5 {
            frame(
                &ctx,
                &mut inertia,
                &mut time,
                vec![wheel(TouchPhase::Move, Vec2::new(0.0, 20.0))],
            );
        }
        for _ in 0..5 {
            frame(&ctx, &mut inertia, &mut time, Vec::new());
        }
        frame(
            &ctx,
            &mut inertia,
            &mut time,
            vec![wheel(TouchPhase::End, Vec2::ZERO)],
        );
        assert!(!inertia.is_gliding());
        // A mouse wheel.
        for _ in 0..5 {
            let turn = Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0.0, 1.0),
                phase: TouchPhase::Move,
                modifiers: Modifiers::NONE,
            };
            frame(&ctx, &mut inertia, &mut time, vec![turn]);
        }
        assert!(!inertia.is_gliding());
    }

    #[test]
    fn touching_anything_stops_it() {
        let key = Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let far = [Pos2::new(5.0, 5.0), Pos2::new(50.0, 5.0)]
            .map(Event::PointerMoved)
            .to_vec();
        for events in [vec![key], far, vec![Event::PointerGone]] {
            let (ctx, mut inertia, mut time) = (Context::default(), Inertia::default(), 1.0);
            flick(&ctx, &mut inertia, &mut time, 20.0);
            let near = Event::PointerMoved(Pos2::new(5.0, 5.0));
            assert!(
                frame(&ctx, &mut inertia, &mut time, vec![near]).y > 0.0,
                "still gliding"
            );
            let count = events.len();
            let mut seen = events.clone();
            inertia.apply(time + FRAME, &mut seen);
            assert!(!inertia.is_gliding());
            assert_eq!(seen.len(), count + 1, "nothing is swallowed: {seen:?}");
            assert!(matches!(
                seen[count - 1],
                Event::MouseWheel {
                    phase: TouchPhase::End,
                    ..
                }
            ));
        }
    }
}
