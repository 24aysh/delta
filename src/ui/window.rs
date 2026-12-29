//! Opens the window and runs its event loop, on Wayland without ever waiting for the screen.
//!
//! On its own, eframe waits for the screen after each frame. Wayland desktops stop to ask for frames
//! while a window is hidden, for example on another workspace. The next frame, which a message of a
//! language server is enough for, then waited until the window was visible again. All that time Delta
//! did not answer the desktop, which offered to terminate it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use eframe::{AppCreator, EframeWinitApplication, NativeOptions, UserEvent};
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::WindowId;

use crate::core::platform;

/// How long a frame waits for the desktop to ask for it. A hidden window goes on at this pace, so
/// that it still saves files and answers to language servers and to programs in the terminal.
const PATIENCE: Duration = Duration::from_secs(1);

/// Opens the window and returns when it is closed.
pub fn open(name: &str, mut options: NativeOptions, app: AppCreator<'_>) -> eframe::Result {
    if !platform::is_wayland() {
        return eframe::run_native(name, options, app);
    }
    options.glow_options.vsync = false;
    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    // Here, eframe keeps it to itself if there is no OpenGL.
    let is_open = Rc::new(Cell::new(false));
    let opened = Rc::clone(&is_open);
    let app: AppCreator<'_> = Box::new(move |context| {
        opened.set(true);
        app(context)
    });
    let mut handler = Handler {
        eframe: eframe::create_native(name, options, app, &event_loop),
        window: None,
        pace: Pace::default(),
    };
    event_loop.run_app(&mut handler)?;
    if is_open.get() {
        Ok(())
    } else {
        let problem = "OpenGL does not work. Install or update the driver of the graphics card.";
        Err(eframe::Error::AppCreation(problem.into()))
    }
}

/// To be called before each frame is shown: the desktop then says when it is time for the next one.
pub fn ask_for_next_frame(frame: &eframe::Frame) {
    // On other systems this does nothing.
    if let Some(window) = frame.winit_window() {
        window.pre_present_notify();
    }
}

/// When to go on without the desktop.
#[derive(Default)]
struct Pace {
    due: Option<Instant>,
}

impl Pace {
    /// What the event loop has to wait for, given what eframe wants it to wait for.
    ///
    /// From asking for a frame until it gets one, eframe wants to poll, which would keep a processor
    /// busy. It is not needed, because the event loop wakes up when it is time for the frame.
    fn wait(&mut self, wanted: ControlFlow, now: Instant) -> ControlFlow {
        if wanted == ControlFlow::Poll {
            self.due.get_or_insert(now + PATIENCE);
        }
        match (self.due, wanted) {
            (None, _) => wanted,
            (Some(due), ControlFlow::WaitUntil(time)) => ControlFlow::WaitUntil(due.min(time)),
            (Some(due), _) => ControlFlow::WaitUntil(due),
        }
    }

    /// Whether the desktop has not asked for a frame for too long.
    fn is_over(&self, now: Instant) -> bool {
        self.due.is_some_and(|due| due <= now)
    }
}

/// Passes everything on to eframe, but decides itself how to wait for the next event.
struct Handler<'a> {
    eframe: EframeWinitApplication<'a>,
    window: Option<WindowId>,
    pace: Pace,
}

impl Handler<'_> {
    fn wait(&mut self, event_loop: &ActiveEventLoop) {
        let flow = self.pace.wait(event_loop.control_flow(), Instant::now());
        event_loop.set_control_flow(flow);
    }
}

impl ApplicationHandler<UserEvent> for Handler<'_> {
    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        self.eframe.new_events(event_loop, cause);
        if self.pace.is_over(Instant::now()) {
            self.pace.due = None;
            if let Some(window) = self.window {
                self.window_event(event_loop, window, WindowEvent::RedrawRequested);
            }
        }
        self.wait(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        self.window = Some(id);
        if event == WindowEvent::RedrawRequested {
            self.pace.due = None;
            event_loop.set_control_flow(ControlFlow::Wait);
        }
        self.eframe.window_event(event_loop, id, event);
        self.wait(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        self.eframe.user_event(event_loop, event);
        self.wait(event_loop);
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        self.eframe.device_event(event_loop, id, event);
        self.wait(event_loop);
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.eframe.resumed(event_loop);
        self.wait(event_loop);
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.eframe.suspended(event_loop);
        self.wait(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.eframe.about_to_wait(event_loop);
        self.wait(event_loop);
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.eframe.exiting(event_loop);
    }

    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.eframe.memory_warning(event_loop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_never_polls_and_never_waits_forever() {
        let now = Instant::now();
        let later = now + PATIENCE / 2;
        let mut pace = Pace::default();
        // Nothing to paint: as eframe wants.
        assert_eq!(pace.wait(ControlFlow::Wait, now), ControlFlow::Wait);
        let blink = ControlFlow::WaitUntil(now + PATIENCE * 9);
        assert_eq!(pace.wait(blink, now), blink);
        assert!(!pace.is_over(now + PATIENCE * 10));

        // Asking again does not move the end of the wait.
        let due = now + PATIENCE;
        assert_eq!(
            pace.wait(ControlFlow::Poll, now),
            ControlFlow::WaitUntil(due)
        );
        assert_eq!(
            pace.wait(ControlFlow::Poll, later),
            ControlFlow::WaitUntil(due)
        );
        assert_eq!(
            pace.wait(ControlFlow::Wait, later),
            ControlFlow::WaitUntil(due)
        );
        assert_eq!(pace.wait(blink, later), ControlFlow::WaitUntil(due));
        let soon = ControlFlow::WaitUntil(later);
        assert_eq!(pace.wait(soon, now), soon);
        assert!(!pace.is_over(later));
        assert!(pace.is_over(due));
    }
}
