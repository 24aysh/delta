//! One shell running in a pseudo terminal, and the translation of input into escape sequences.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::tty::{self, Options};
use alacritty_terminal::vte::ansi::{self, CursorShape, Rgb};
use anyhow::{Context as _, Result};
use egui::{Key, Modifiers, PointerButton};

use crate::core::settings::{CursorStyle, Settings};
use crate::core::shell::{Dialect, Shell};

/// The colors that programs can ask for, in the order of the terminal: 256 of the palette, the
/// text, the background and the cursor.
pub type Colors = Arc<[Rgb]>;

/// Only this much of a title is kept.
const MAX_TITLE: usize = 500;
/// Programs cannot copy more bytes than this.
const MAX_COPIED: usize = 1_000_000;

/// What the interface still has to look at. Only the latest of each kind counts, because nothing
/// empties this while the window is minimized, and the output can go on for hours.
#[derive(Debug, Default)]
pub struct News {
    /// The new title, or `None` in it for the usual one.
    pub title: Option<Option<String>>,
    /// Text that a program wants to have on the clipboard.
    pub copied: Option<String>,
    /// The shell has ended, with this exit code.
    pub exit: Option<Option<i32>>,
}

/// What the terminal thread shares with the interface.
struct Shared {
    news: Mutex<News>,
    /// Set when there is new output.
    printed: AtomicBool,
    colors: Mutex<Colors>,
    window: Mutex<WindowSize>,
    /// Since when answers are counted, and how many there were.
    answers: Mutex<(Instant, u32)>,
    /// Known as soon as the thread exists.
    sender: OnceLock<EventLoopSender>,
}

/// The value is still good if another thread panicked while it had the lock.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Answers programs, notes what is new and wakes up the interface. Runs on the terminal thread.
#[derive(Clone)]
pub struct Proxy {
    shared: Arc<Shared>,
    ctx: egui::Context,
}

impl Proxy {
    /// Answers right away: programs wait for it, and the next frame can be far off.
    fn answer(&self, text: String) {
        const SPAN: Duration = Duration::from_millis(100);
        const MOST: u32 = 1_000;
        {
            // A program that asks without ever reading the answers would fill the memory.
            let mut answers = lock(&self.shared.answers);
            if answers.0.elapsed() > SPAN {
                *answers = (Instant::now(), 0);
            }
            answers.1 += 1;
            if answers.1 > MOST {
                return;
            }
        }
        if let Some(sender) = self.shared.sender.get() {
            // Fails only after the shell has exited, when nobody is listening anymore.
            drop(sender.send(Msg::Input(text.into_bytes().into())));
        }
    }
}

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        let shared = &self.shared;
        match event {
            Event::PtyWrite(text) => return self.answer(text),
            Event::ColorRequest(index, format) => {
                let colors = Arc::clone(&lock(&shared.colors));
                // Whatever comes after the background is a variant of the cursor.
                if let Some(color) = colors.get(index).or(colors.last()) {
                    self.answer(format(*color));
                }
                return;
            }
            Event::TextAreaSizeRequest(format) => {
                let window = *lock(&shared.window);
                return self.answer(format(window));
            }
            Event::Wakeup => {
                // The interface has not looked at the previous output yet, so it knows already.
                if shared.printed.swap(true, Ordering::AcqRel) {
                    return;
                }
            }
            Event::Title(title) => {
                let title = title.chars().take(MAX_TITLE).collect();
                if lock(&shared.news).title.replace(Some(title)).is_some() {
                    return;
                }
            }
            Event::ResetTitle => lock(&shared.news).title = Some(None),
            Event::ClipboardStore(_, text) => {
                if text.len() > MAX_COPIED {
                    return;
                }
                lock(&shared.news).copied = Some(text);
            }
            Event::ChildExit(status) => lock(&shared.news).exit = Some(status.code()),
            Event::Exit => {}
            // Reading the clipboard from a program is not allowed.
            Event::ClipboardLoad(..)
            | Event::MouseCursorDirty
            | Event::CursorBlinkingChange
            | Event::Bell => return,
        }
        self.ctx.request_repaint();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub columns: usize,
    pub lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }

    fn screen_lines(&self) -> usize {
        self.lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

/// What terminals have in common.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub cursor: CursorStyle,
    pub blinks: bool,
    pub scrollback: usize,
}

impl Look {
    pub fn of(settings: &Settings) -> Self {
        Self {
            cursor: settings.terminal_cursor,
            blinks: settings.terminal_cursor_blink,
            scrollback: settings.terminal_scrollback,
        }
    }

    fn config(self) -> Config {
        Config {
            scrolling_history: self.scrollback,
            default_cursor_style: ansi::CursorStyle {
                shape: shape_of(self.cursor),
                blinking: self.blinks,
            },
            ..Default::default()
        }
    }
}

pub fn shape_of(cursor: CursorStyle) -> CursorShape {
    match cursor {
        CursorStyle::Line => CursorShape::Beam,
        CursorStyle::Block => CursorShape::Block,
        CursorStyle::Underline => CursorShape::Underline,
    }
}

pub struct Terminal {
    pub id: u64,
    pub name: String,
    /// The shell as the setting would name it.
    pub setting: String,
    /// The language of the shell.
    pub dialect: Dialect,
    pub title: Option<String>,
    pub term: Arc<FairMutex<Term<Proxy>>>,
    sender: EventLoopSender,
    size: Size,
    /// Fraction of a line left over from smooth scrolling.
    pub scroll_rest: f32,
    /// Where the cursor is while it is shown, and since when. It starts to blink from then on.
    pub cursor_since: Option<(Point, f64)>,
    /// Cell the mouse was last reported at.
    pub mouse_cell: Option<(usize, usize)>,
    /// Process id of the shell.
    shell_pid: u32,
    /// Whether the shell ran a program when that was checked last.
    #[cfg(windows)]
    looked: std::cell::Cell<Option<(Instant, bool)>>,
    /// Command lines that wait until the shell shows its prompt.
    queued: VecDeque<String>,
    /// Since when the first of them waits.
    queued_at: Instant,
    /// The last char of the prompt, known from when something was first typed at it.
    prompt: Cell<Option<char>>,
    /// The processes do not tell whether the shell runs something, so its prompt has to.
    asks_prompt: bool,
    /// When the terminal last printed something.
    last_output: Option<Instant>,
    shared: Arc<Shared>,
}

/// Whether the process `pid` is what its terminal currently runs in the foreground.
#[cfg(not(windows))]
fn foreground_is(pid: u32) -> Option<bool> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The program name is in parentheses and may contain anything; numbers follow after it:
    // state, parent, group, session, terminal, foreground group.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    Some(fields.get(2)? == fields.get(5)?)
}

impl Terminal {
    pub fn spawn(
        ctx: &egui::Context,
        id: u64,
        shell: &Shell,
        cwd: Option<&Path>,
        variables: Vec<(String, String)>,
        look: Look,
        colors: Colors,
    ) -> Result<Self> {
        let program = shell.program.to_string_lossy().into_owned();
        let dialect = shell.dialect();
        let env: HashMap<String, String> = [
            ("TERM", "xterm-256color"),
            ("COLORTERM", "truecolor"),
            ("TERM_PROGRAM", "delta"),
            ("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .chain(variables)
        .collect();
        // Windows gets one long command line, where a space would end the name of the program.
        let command = if cfg!(windows) && program.contains(' ') {
            format!("\"{program}\"")
        } else {
            program.clone()
        };
        let options = Options {
            shell: Some(tty::Shell::new(command, shell.args.clone())),
            working_directory: cwd.map(Path::to_path_buf).or_else(dirs::home_dir),
            env,
            ..Default::default()
        };
        let size = Size {
            columns: 80,
            lines: 24,
        };
        let window = window_size(size, (8.0, 16.0));
        let pty =
            tty::new(&options, window, id).with_context(|| format!("could not start {program}"))?;
        #[cfg(not(windows))]
        let shell_pid = pty.child().id();
        #[cfg(windows)]
        let shell_pid = pty.child_watcher().pid().map_or(0, Into::into);
        let shared = Arc::new(Shared {
            news: Mutex::default(),
            printed: AtomicBool::new(false),
            colors: Mutex::new(colors),
            window: Mutex::new(window),
            answers: Mutex::new((Instant::now(), 0)),
            sender: OnceLock::new(),
        });
        let proxy = Proxy {
            shared: Arc::clone(&shared),
            ctx: ctx.clone(),
        };
        let term = Term::new(look.config(), &size, proxy.clone());
        let term = Arc::new(FairMutex::new(term));
        let event_loop = EventLoop::new(Arc::clone(&term), proxy, pty, true, false)
            .context("could not start the terminal")?;
        let sender = event_loop.channel();
        // Nobody else has set it, and the thread starts only after this.
        drop(shared.sender.set(event_loop.channel()));
        event_loop.spawn();
        Ok(Self {
            id,
            name: shell.name(),
            setting: program,
            dialect,
            title: None,
            term,
            sender,
            size,
            scroll_rest: 0.0,
            cursor_since: None,
            mouse_cell: None,
            shell_pid,
            #[cfg(windows)]
            looked: std::cell::Cell::new(None),
            queued: VecDeque::new(),
            queued_at: Instant::now(),
            prompt: Cell::new(None),
            // The programs of Linux are not processes of Windows, and the bash of Git is started
            // by another one, which then always has a child.
            asks_prompt: cfg!(windows) && matches!(dialect, Dialect::Wsl | Dialect::Posix),
            last_output: None,
            shared,
        })
    }

    /// Whether the shell waits for a command. Unknown counts as yes.
    pub fn is_idle(&self) -> bool {
        let runs_program = if self.asks_prompt {
            // Before the first command there is nothing that could run.
            self.prompt.get().is_some() && self.before_cursor() != self.prompt.get()
        } else {
            self.runs_program()
        };
        self.queued.is_empty() && !runs_program
    }

    /// The last visible char in front of the cursor, in the same line.
    fn before_cursor(&self) -> Option<char> {
        let term = self.term.lock();
        let grid = term.grid();
        let Point { line, column } = grid.cursor.point;
        let before = (0..column.0)
            .rev()
            .map(|column| grid[line][Column(column)].c);
        before.into_iter().find(|c| !c.is_whitespace())
    }

    /// What happened since this was asked last.
    pub fn news(&self) -> News {
        std::mem::take(&mut *lock(&self.shared.news))
    }

    pub fn set_colors(&self, colors: Colors) {
        *lock(&self.shared.colors) = colors;
    }

    pub fn set_look(&self, look: Look) {
        self.term.lock().set_options(look.config());
    }

    #[cfg(not(windows))]
    fn runs_program(&self) -> bool {
        foreground_is(self.shell_pid) == Some(false)
    }

    /// Looks through all processes, so it does that only a few times per second.
    #[cfg(windows)]
    fn runs_program(&self) -> bool {
        const FRESH: Duration = Duration::from_millis(250);
        match self.looked.get() {
            Some((at, runs)) if at.elapsed() < FRESH => runs,
            _ => {
                let runs = crate::core::platform::has_children(self.shell_pid);
                self.looked.set(Some((Instant::now(), runs)));
                runs
            }
        }
    }

    /// Runs a command line, as soon as the shell is ready to read it.
    pub fn submit(&mut self, line: &str) {
        if self.queued.is_empty() {
            self.queued_at = Instant::now();
        }
        self.queued.push_back(line.to_owned());
    }

    /// Sends the queued command line once the shell has printed its prompt. Typing ahead would work
    /// as well, but shows the command twice. Returns how long to wait before asking again.
    pub fn flush_queue(&mut self) -> Option<Duration> {
        if self.shared.printed.swap(false, Ordering::AcqRel) {
            self.last_output = Some(Instant::now());
        }
        const QUIET: Duration = Duration::from_millis(150);
        const PATIENCE: Duration = Duration::from_secs(8);
        const NEXT: Duration = Duration::from_millis(40);
        if self.queued.is_empty() {
            return None;
        }
        let is_quiet = self.last_output.is_some_and(|at| at.elapsed() >= QUIET);
        // Before the prompt, some shells print a greeting and then take their time. What arrives
        // then can get lost. But only a prompt leaves the cursor behind its text.
        let ready = is_quiet && self.term.lock().grid().cursor.point.column.0 > 0;
        if ready {
            self.prompt.set(self.before_cursor());
        }
        if !ready && self.queued_at.elapsed() < PATIENCE {
            return Some(NEXT);
        }
        let line = self.queued.pop_front()?;
        self.input(format!("{}\r", line.replace('\n', "\r")).into_bytes());
        // The next one waits for the prompt after this one.
        (self.last_output, self.queued_at) = (None, Instant::now());
        (!self.queued.is_empty()).then_some(NEXT)
    }

    pub fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            // Fails only after the shell has exited, when nobody is listening anymore.
            drop(self.sender.send(Msg::Input(bytes)));
        }
    }

    /// Sends typed input: jumps to the prompt and clears the selection, like any terminal.
    pub fn input(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        if self.prompt.get().is_none() {
            self.prompt.set(self.before_cursor());
        }
        {
            let mut term = self.term.lock();
            term.selection = None;
            term.scroll_display(Scroll::Bottom);
        }
        self.write(bytes);
    }

    pub fn paste(&self, text: &str) {
        let text = text.replace("\r\n", "\n");
        let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        if bracketed {
            // An embedded end marker would let pasted text escape the brackets.
            let clean = text.replace('\x1b', "");
            self.input(format!("\x1b[200~{clean}\x1b[201~").into_bytes());
        } else {
            self.input(text.replace('\n', "\r").into_bytes());
        }
    }

    pub fn resize(&mut self, size: Size, cell: (f32, f32)) {
        if size == self.size {
            return;
        }
        self.size = size;
        self.term.lock().resize(size);
        let window = window_size(size, cell);
        *lock(&self.shared.window) = window;
        // As above: only fails once the shell is gone.
        drop(self.sender.send(Msg::Resize(window)));
    }

    pub fn size(&self) -> Size {
        self.size
    }

    /// Clears the scrollback and asks the shell to redraw its prompt.
    pub fn clear(&self) {
        self.term.lock().grid_mut().clear_history();
        self.input(vec![0x0c]);
    }

    pub fn selected_text(&self) -> Option<String> {
        self.term
            .lock()
            .selection_to_string()
            .filter(|s| !s.is_empty())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // The thread hangs up on the shell when it stops; it may have stopped already.
        drop(self.sender.send(Msg::Shutdown));
    }
}

pub fn window_size(size: Size, (width, height): (f32, f32)) -> WindowSize {
    WindowSize {
        num_lines: size.lines as u16,
        num_cols: size.columns as u16,
        cell_width: width as u16,
        cell_height: height as u16,
    }
}

/// Escape sequence for a key that does not produce text by itself.
pub fn encode_key(key: Key, mods: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let ctrl = mods.ctrl || mods.command;
    let modifier = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(ctrl);
    let cursor = |c: char| {
        if modifier > 1 {
            format!("\x1b[1;{modifier}{c}")
        } else if mode.contains(TermMode::APP_CURSOR) {
            format!("\x1bO{c}")
        } else {
            format!("\x1b[{c}")
        }
    };
    let tilde = |n: u8| {
        if modifier > 1 {
            format!("\x1b[{n};{modifier}~")
        } else {
            format!("\x1b[{n}~")
        }
    };
    let function = |c: char| {
        if modifier > 1 {
            format!("\x1b[1;{modifier}{c}")
        } else {
            format!("\x1bO{c}")
        }
    };
    let alt = |s: &str| {
        if mods.alt {
            format!("\x1b{s}")
        } else {
            s.to_owned()
        }
    };
    let text = match key {
        Key::Enter => alt("\r"),
        Key::Tab if mods.shift => "\x1b[Z".to_owned(),
        Key::Tab => alt("\t"),
        // Windows translates this back into the key, and programs there know it as such.
        Key::Backspace if ctrl && cfg!(windows) => "\x08".to_owned(),
        Key::Backspace if ctrl => "\x17".to_owned(),
        Key::Backspace => alt("\x7f"),
        Key::Escape => alt("\x1b"),
        Key::ArrowUp => cursor('A'),
        Key::ArrowDown => cursor('B'),
        Key::ArrowRight => cursor('C'),
        Key::ArrowLeft => cursor('D'),
        Key::Home => cursor('H'),
        Key::End => cursor('F'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F1 => function('P'),
        Key::F2 => function('Q'),
        Key::F3 => function('R'),
        Key::F4 => function('S'),
        Key::F5 => tilde(15),
        Key::F6 => tilde(17),
        Key::F7 => tilde(18),
        Key::F8 => tilde(19),
        Key::F9 => tilde(20),
        Key::F10 => tilde(21),
        Key::F11 => tilde(23),
        Key::F12 => tilde(24),
        _ if ctrl => alt(&char::from(control_code(key)?).to_string()),
        _ => return None,
    };
    Some(text.into_bytes())
}

fn control_code(key: Key) -> Option<u8> {
    Some(match key {
        Key::Space | Key::Num2 => 0x00,
        Key::OpenBracket | Key::Num3 => 0x1b,
        Key::Backslash | Key::Num4 => 0x1c,
        Key::CloseBracket | Key::Num5 => 0x1d,
        Key::Num6 => 0x1e,
        Key::Slash | Key::Minus | Key::Num7 => 0x1f,
        Key::Num8 => 0x7f,
        _ => {
            let name = key.name().as_bytes();
            match name {
                [c @ b'A'..=b'Z'] => c - b'A' + 1,
                _ => return None,
            }
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mouse {
    Press(PointerButton),
    Release(PointerButton),
    /// Movement, with the button that is held.
    Move(Option<PointerButton>),
    WheelUp,
    WheelDown,
}

/// Mouse report for a program that asked for one; `column` and `line` start at zero.
pub fn encode_mouse(
    event: Mouse,
    (column, line): (usize, usize),
    mods: Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    let button = |b: PointerButton| match b {
        PointerButton::Primary => Some(0u8),
        PointerButton::Middle => Some(1),
        PointerButton::Secondary => Some(2),
        PointerButton::Extra1 | PointerButton::Extra2 => None,
    };
    let sgr = mode.contains(TermMode::SGR_MOUSE);
    let code = match event {
        Mouse::Press(b) => button(b)?,
        Mouse::Release(b) if sgr => button(b)?,
        Mouse::Release(_) => 3,
        Mouse::Move(held) => {
            let dragging = mode.contains(TermMode::MOUSE_DRAG) && held.is_some();
            if !(dragging || mode.contains(TermMode::MOUSE_MOTION)) {
                return None;
            }
            32 + match held {
                Some(b) => button(b)?,
                None => 3,
            }
        }
        Mouse::WheelUp => 64,
        Mouse::WheelDown => 65,
    };
    let code = code + 8 * u8::from(mods.alt) + 16 * u8::from(mods.ctrl);
    if sgr {
        let end = if matches!(event, Mouse::Release(_)) {
            'm'
        } else {
            'M'
        };
        return Some(format!("\x1b[<{code};{};{}{end}", column + 1, line + 1).into_bytes());
    }
    // The legacy encoding cannot express cells beyond 223.
    let x = u8::try_from(column + 33).ok()?;
    let y = u8::try_from(line + 33).ok()?;
    Some(vec![0x1b, b'[', b'M', 32 + code, x, y])
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::core::shell;

    fn key(key: Key, mods: Modifiers, mode: TermMode) -> String {
        String::from_utf8(encode_key(key, mods, mode).unwrap()).unwrap()
    }

    #[test]
    fn encodes_keys_like_xterm() {
        let none = TermMode::NONE;
        assert_eq!(key(Key::ArrowUp, Modifiers::NONE, none), "\x1b[A");
        assert_eq!(
            key(Key::ArrowUp, Modifiers::NONE, TermMode::APP_CURSOR),
            "\x1bOA"
        );
        assert_eq!(key(Key::ArrowRight, Modifiers::CTRL, none), "\x1b[1;5C");
        assert_eq!(key(Key::C, Modifiers::CTRL, none), "\x03");
        assert_eq!(key(Key::Space, Modifiers::CTRL, none), "\0");
        assert_eq!(key(Key::Backspace, Modifiers::NONE, none), "\x7f");
        assert_eq!(key(Key::Delete, Modifiers::SHIFT, none), "\x1b[3;2~");
        assert_eq!(encode_key(Key::A, Modifiers::NONE, none), None);
    }

    #[test]
    fn encodes_mouse_reports() {
        let sgr = TermMode::SGR_MOUSE | TermMode::MOUSE_REPORT_CLICK;
        let press = Mouse::Press(PointerButton::Primary);
        let release = Mouse::Release(PointerButton::Primary);
        let none = Modifiers::NONE;
        assert_eq!(
            encode_mouse(press, (0, 4), none, sgr).unwrap(),
            b"\x1b[<0;1;5M"
        );
        assert_eq!(
            encode_mouse(release, (0, 4), none, sgr).unwrap(),
            b"\x1b[<0;1;5m"
        );
        assert_eq!(encode_mouse(Mouse::Move(None), (0, 0), none, sgr), None);
        assert_eq!(encode_mouse(press, (300, 0), none, TermMode::NONE), None);
    }

    const LOOK: Look = Look {
        cursor: CursorStyle::Line,
        blinks: true,
        scrollback: 100,
    };

    fn colors() -> Colors {
        let gray = |n: u8| Rgb { r: n, g: n, b: n };
        (0..=255).chain([1, 2, 3]).map(gray).collect()
    }

    const SHELL: &str = if cfg!(windows) { "cmd" } else { "sh" };

    #[test]
    fn notices_running_programs() -> Result<()> {
        let ctx = egui::Context::default();
        let mut terminal = Terminal::spawn(
            &ctx,
            1,
            &shell::find(SHELL),
            None,
            Vec::new(),
            LOOK,
            colors(),
        )?;
        let wait_until = |terminal: &mut Terminal, idle| {
            let deadline = Instant::now() + Duration::from_secs(15);
            while terminal.is_idle() != idle && Instant::now() < deadline {
                terminal.flush_queue();
                std::thread::sleep(Duration::from_millis(20));
            }
            terminal.is_idle() == idle
        };
        // Once by the processes, once by the prompt.
        for asks_prompt in [false, true] {
            terminal.asks_prompt = asks_prompt;
            assert!(wait_until(&mut terminal, true));
            terminal.submit(if cfg!(windows) {
                "ping -n 3 127.0.0.1"
            } else {
                "sleep 1"
            });
            assert!(!terminal.is_idle());
            while terminal.flush_queue().is_some() {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(wait_until(&mut terminal, false), "the program was missed");
            assert!(wait_until(&mut terminal, true), "the end was missed");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn waits_for_the_prompt() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("shell");
        // Throws away what was typed before the prompt, as PowerShell does with Enter.
        let text = "echo Welcome; sleep 0.5; stty -icanon min 0; cat > /dev/null; stty icanon\n\
                    for i in 1 2; do printf '> '; read line; echo \"got $line\"; sleep 0.3; done";
        std::fs::write(&script, text)?;
        let shell = Shell {
            program: "/bin/sh".into(),
            args: vec![script.display().to_string()],
            is_substitute: false,
        };
        let ctx = egui::Context::default();
        let mut terminal = Terminal::spawn(&ctx, 1, &shell, None, Vec::new(), LOOK, colors())?;
        terminal.submit("one");
        terminal.submit("two");
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut screen = String::new();
        while !screen.contains("got two") && Instant::now() < deadline {
            terminal.flush_queue();
            std::thread::sleep(Duration::from_millis(20));
            let term = terminal.term.lock();
            screen = term.grid().display_iter().map(|c| c.c).collect();
        }
        let words: Vec<&str> = screen.split_whitespace().collect();
        let expected = [
            "Welcome", ">", "one", "got", "one", ">", "two", "got", "two",
        ];
        assert_eq!(words, expected);
        Ok(())
    }

    #[test]
    fn runs_a_real_shell() -> Result<()> {
        let ctx = egui::Context::default();
        let variables = vec![("DELTA_TEST".to_owned(), "42".to_owned())];
        let mut terminal = Terminal::spawn(
            &ctx,
            1,
            &shell::find(SHELL),
            None,
            variables,
            LOOK,
            colors(),
        )?;
        terminal.resize(
            Size {
                columns: 60,
                lines: 10,
            },
            (8.0, 16.0),
        );
        let line = if cfg!(windows) {
            "echo %DELTA_TEST%del^ta & exit 3\r"
        } else {
            "echo ${DELTA_TEST}del''ta; exit 3\r"
        };
        terminal.input(line.as_bytes());
        let deadline = Instant::now() + Duration::from_secs(10);
        let (mut code, mut screen) = (None, String::new());
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            code = code.or(terminal.news().exit);
            let term = terminal.term.lock();
            screen = term.grid().display_iter().map(|c| c.c).collect();
            // The last output can be read after the end was noticed.
            if code.is_some() && screen.contains("42delta") {
                break;
            }
        }
        assert_eq!(code, Some(Some(3)));
        let term = terminal.term.lock();
        assert!(screen.contains("42delta"), "{screen}");
        assert_eq!(term.columns(), 60);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn answers_without_a_frame_and_keeps_only_the_latest_news() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("shell");
        // Asks for the background and for what the terminal is, as fish does when it starts.
        let text = "stty raw -echo; printf '\\033]11;?\\007\\033[c'; \
                    answer=$(dd bs=1 count=29 2>/dev/null | tr -d '\\033\\007'); stty sane; \
                    i=0; while [ $i -lt 5000 ]; do i=$((i+1)); printf '\\033]2;title %s\\007' $i; done; \
                    printf '\\033]52;c;ZGVsdGE=\\007'; echo \"<$answer>\"; sleep 5";
        std::fs::write(&script, text)?;
        let shell = Shell {
            program: "/bin/sh".into(),
            args: vec![script.display().to_string()],
            is_substitute: false,
        };
        let ctx = egui::Context::default();
        let terminal = Terminal::spawn(&ctx, 1, &shell, None, Vec::new(), LOOK, colors())?;
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut screen = String::new();
        while !screen.contains('>') && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            let term = terminal.term.lock();
            screen = term.grid().display_iter().map(|c| c.c).collect();
        }
        assert!(screen.contains("]11;rgb:0202/0202/0202"), "{screen}");
        assert!(screen.contains("[?6c"), "{screen}");
        let news = terminal.news();
        assert_eq!(news.title, Some(Some("title 5000".to_owned())));
        assert_eq!(news.copied.as_deref(), Some("delta"));
        assert_eq!(terminal.news().title, None);
        Ok(())
    }
}
