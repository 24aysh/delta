//! The bottom panel with the integrated terminals and the output log.

use std::path::PathBuf;

use alacritty_terminal::event::Event;
use alacritty_terminal::vte::ansi::Rgb;
use egui::{Align2, Id, Pos2, Rect, Sense, Ui, WidgetType, pos2, vec2};

use super::app::{Action, App, Focus, Message};
use super::codicon;
use super::commands::Cmd;
use super::draw::{self, IconButton, Text, ToolbarRight};
use super::grid::{Line, Style};
use super::menu::{Menu, item};
use super::quick::Quick;
use super::terminal::{Look, Terminal, window_size};
use super::terminal_view::{self, TerminalCx, TerminalEvent};
use crate::core::prompt;
use crate::core::python::Activation;
use crate::core::shell::{self, Profile};

const HEADER: f32 = 35.0;
const LIST: f32 = 150.0;
const ROW: f32 = 22.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelTab {
    Problems,
    Output,
    Terminal,
}

/// Terminals shown next to each other.
struct Split {
    terminals: Vec<Terminal>,
    active: usize,
}

pub struct Panel {
    pub visible: bool,
    pub maximized: bool,
    pub height: f32,
    pub tab: PanelTab,
    splits: Vec<Split>,
    active: usize,
    output_scroll: f32,
    /// Lines in the log when it was last drawn; new lines scroll it to the end.
    output_seen: usize,
}

impl Panel {
    pub fn new(height: Option<f32>) -> Self {
        Self {
            visible: false,
            maximized: false,
            height: height.unwrap_or(240.0),
            tab: PanelTab::Terminal,
            splits: Vec::new(),
            active: 0,
            output_scroll: 0.0,
            output_seen: 0,
        }
    }

    pub fn shows_terminal(&self) -> bool {
        self.visible && self.tab == PanelTab::Terminal
    }

    pub fn terminal(&self) -> Option<&Terminal> {
        let split = self.splits.get(self.active)?;
        split.terminals.get(split.active)
    }

    /// Id of the terminal that has or would get the keyboard.
    pub fn active_terminal(&self) -> Option<u64> {
        self.terminal().map(|t| t.id)
    }

    pub fn has_terminals(&self) -> bool {
        !self.splits.is_empty()
    }

    pub fn activate(&mut self, id: u64) {
        for (s, split) in self.splits.iter_mut().enumerate() {
            if let Some(t) = split.terminals.iter().position(|t| t.id == id) {
                split.active = t;
                self.active = s;
            }
        }
    }

    /// Moves on to the next or previous terminal, through all splits.
    pub fn step(&mut self, forward: bool) {
        let ids: Vec<u64> = self.all().map(|t| t.id).collect();
        let n = ids.len();
        let now = ids
            .iter()
            .position(|id| Some(*id) == self.active_terminal());
        if let Some(now) = now {
            self.activate(
                ids[if forward {
                    (now + 1) % n
                } else {
                    (now + n - 1) % n
                }],
            );
        }
    }

    fn remove(&mut self, id: u64) {
        for split in &mut self.splits {
            if let Some(i) = split.terminals.iter().position(|t| t.id == id) {
                split.terminals.remove(i);
                if split.active >= i {
                    split.active = split.active.saturating_sub(1);
                }
            }
        }
        if let Some(i) = self.splits.iter().position(|s| s.terminals.is_empty()) {
            self.splits.remove(i);
            if self.active >= i {
                self.active = self.active.saturating_sub(1);
            }
        }
    }

    pub fn get(&self, id: u64) -> Option<&Terminal> {
        self.splits
            .iter()
            .flat_map(|s| &s.terminals)
            .find(|t| t.id == id)
    }

    pub fn set_look(&mut self, look: Look) {
        for terminal in self.all() {
            terminal.set_look(look);
        }
    }

    pub fn find(&mut self, id: u64) -> Option<&mut Terminal> {
        self.all().find(|t| t.id == id)
    }

    fn all(&mut self) -> impl Iterator<Item = &mut Terminal> {
        self.splits.iter_mut().flat_map(|s| &mut s.terminals)
    }
}

/// What the list of shells is needed for.
#[derive(Clone, Copy, Debug)]
pub enum ShellsFor {
    /// The menu next to the button for a new terminal.
    Menu(Pos2),
    /// A new terminal.
    Terminal,
    /// The setting.
    Default,
}

impl App {
    pub(super) fn new_terminal(&mut self, split: bool, cwd: Option<PathBuf>) {
        // The other half gets the same shell.
        let shell = self.panel.terminal().filter(|_| split);
        let shell = shell.map_or(&self.settings.terminal_shell, |t| &t.setting);
        self.start_terminal(&shell.clone(), split, cwd);
    }

    /// Starts a shell that is named like in the setting.
    pub(super) fn start_terminal(&mut self, wanted: &str, split: bool, cwd: Option<PathBuf>) {
        let mut shell = shell::find(wanted);
        if shell.is_substitute {
            let text = format!(
                "The shell {wanted} is not installed, using {}.",
                shell.program.display()
            );
            self.log("terminal", &text);
            self.notify(text);
        }
        let id = self.new_id();
        let cwd = cwd.or_else(|| self.root.clone());
        let (command, mut variables) = match self.activation(&shell) {
            Some(Activation::Command(command)) => (Some(command), Vec::new()),
            Some(Activation::Variables(variables)) => (None, variables),
            None => (None, Vec::new()),
        };
        match prompt::prepare(&mut shell, &self.paths.shell) {
            Ok(more) => variables.extend(more),
            // The terminal works without it.
            Err(e) => self.log("terminal", &format!("Could not set up the prompt: {e}")),
        }
        let spawned = Terminal::spawn(
            &self.ctx,
            id,
            &shell,
            cwd.as_deref(),
            variables,
            Look::of(&self.settings),
        );
        let mut terminal = match spawned {
            Ok(terminal) => terminal,
            Err(e) => return self.error(format!("{e:#}")),
        };
        terminal.setting = wanted.to_owned();
        if let Some(command) = command {
            terminal.submit(&command);
        }
        self.log("terminal", &format!("Started {}", terminal.name));
        let panel = &mut self.panel;
        match panel.splits.get_mut(panel.active) {
            Some(current) if split => {
                current.active += 1;
                current.terminals.insert(current.active, terminal);
            }
            _ => {
                panel.splits.push(Split {
                    terminals: vec![terminal],
                    active: 0,
                });
                panel.active = panel.splits.len() - 1;
            }
        }
        self.focus_terminal();
    }

    /// Looks for the installed shells, which is too slow for the frame loop.
    pub(super) fn list_shells(&self, purpose: ShellsFor) {
        self.spawn(move || Some(Message::Shells(purpose, shell::installed())));
    }

    pub(super) fn show_shells(&mut self, purpose: ShellsFor, shells: Vec<Profile>) {
        let default = self.settings.terminal_shell.clone();
        let named = |shell: Profile| {
            let mark = if shell.setting == default {
                " (Default)"
            } else {
                ""
            };
            (
                format!("{}{mark}", shell.name),
                Action::NewTerminal(shell.setting),
            )
        };
        match purpose {
            ShellsFor::Menu(pos) => {
                let mut rows: Vec<_> = shells
                    .into_iter()
                    .map(|shell| {
                        let (label, action) = named(shell);
                        item(&label, action)
                    })
                    .collect();
                rows.push(None);
                rows.push(item(
                    "Select Default Shell...",
                    Action::Run(Cmd::SelectShell),
                ));
                self.menu = Some(Menu::at(pos, rows).aligned(Align2::RIGHT_TOP));
            }
            ShellsFor::Terminal => {
                let entries = shells.into_iter().map(named).collect();
                self.quick = Some(Quick::shells(entries));
            }
            ShellsFor::Default => {
                let options = shells
                    .into_iter()
                    .map(|shell| (shell.name, shell.setting.into()))
                    .collect();
                let hint = "Select the Shell for New Terminals";
                let quick = Quick::setting(
                    "terminal.integrated.shell",
                    hint,
                    options,
                    &default.as_str().into(),
                );
                self.quick = Some(quick);
            }
        }
    }

    pub(super) fn focus_terminal(&mut self) {
        self.panel.visible = true;
        self.panel.tab = PanelTab::Terminal;
        self.focus = Focus::Terminal;
        self.want_focus = self.panel.active_terminal().map(Self::terminal_id);
    }

    /// Ctrl+`: shows and focuses the terminal, or hides it when it already has the keyboard.
    pub(super) fn toggle_terminal(&mut self) {
        if self.panel.shows_terminal() && self.focus == Focus::Terminal {
            self.hide_panel();
        } else if self.panel.has_terminals() {
            self.focus_terminal();
        } else {
            self.new_terminal(false, None);
        }
    }

    pub(super) fn show_panel_tab(&mut self, tab: PanelTab) {
        self.panel.visible = true;
        self.panel.tab = tab;
        if tab == PanelTab::Terminal {
            if self.panel.has_terminals() {
                self.focus_terminal();
            } else {
                self.new_terminal(false, None);
            }
        }
    }

    pub(super) fn hide_panel(&mut self) {
        self.panel.visible = false;
        self.panel.maximized = false;
        self.focus_editor();
    }

    pub(super) fn kill_terminal(&mut self, id: u64) {
        self.panel.remove(id);
        if self.panel.has_terminals() {
            self.focus_terminal();
        } else if self.panel.shows_terminal() {
            self.hide_panel();
        }
    }

    /// Handles what the shells reported since the last frame.
    pub(super) fn poll_terminals(&mut self) {
        let ctx = self.ctx.clone();
        let theme = self.theme.clone();
        let cell = (self.terminal_metrics.width, self.terminal_metrics.height);
        let mut exited = Vec::new();
        for terminal in self.panel.all() {
            while let Ok(event) = terminal.events.try_recv() {
                match event {
                    Event::PtyWrite(text) => terminal.write(text.into_bytes()),
                    Event::Title(title) => terminal.title = Some(title),
                    Event::ResetTitle => terminal.title = None,
                    Event::ClipboardStore(_, text) => ctx.copy_text(text),
                    Event::ColorRequest(index, format) => {
                        let color = match index {
                            0..=255 => terminal_view::indexed(&theme, index as u8),
                            256 => theme.terminal_fg,
                            257 => theme.panel_bg,
                            _ => theme.terminal_cursor,
                        };
                        let rgb = Rgb {
                            r: color.r(),
                            g: color.g(),
                            b: color.b(),
                        };
                        terminal.write(format(rgb).into_bytes());
                    }
                    Event::TextAreaSizeRequest(format) => {
                        let size = window_size(terminal.size(), cell);
                        terminal.write(format(size).into_bytes());
                    }
                    Event::ChildExit(status) => {
                        exited.push((terminal.id, terminal.name.clone(), status.code()));
                    }
                    // Reading the clipboard from a program is not allowed.
                    Event::ClipboardLoad(..)
                    | Event::MouseCursorDirty
                    | Event::CursorBlinkingChange
                    | Event::Wakeup
                    | Event::Bell
                    | Event::Exit => {}
                }
            }
        }
        let mut wait = None;
        for terminal in self.panel.all() {
            wait = wait.or(terminal.flush_queue());
        }
        if let Some(wait) = wait {
            ctx.request_repaint_after(wait);
        }
        for (id, name, code) in exited {
            match code {
                // 130 is Ctrl+C followed by Ctrl+D, a perfectly normal way to leave a shell.
                Some(0 | 130) | None => {}
                Some(code) => self.notify(format!(
                    "The terminal process \"{name}\" terminated with exit code: {code}."
                )),
            }
            self.kill_terminal(id);
        }
    }

    pub(super) fn show_panel(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        draw::fill(ui.painter(), rect, theme.panel_bg);
        let header = rect.with_max_y(rect.top() + HEADER);
        let mut x = header.left() + 10.0;
        for (tab, title) in [
            (PanelTab::Problems, "PROBLEMS"),
            (PanelTab::Output, "OUTPUT"),
            (PanelTab::Terminal, "TERMINAL"),
        ] {
            let active = self.panel.tab == tab;
            let (errors, warnings) = self.problems.counts();
            let count = if tab == PanelTab::Problems {
                errors + warnings
            } else {
                0
            };
            let title = if count > 0 {
                &format!("{title}  {count}")
            } else {
                title
            };
            let width = Text::new(theme.panel_active_fg)
                .size(11.0)
                .width(ui.painter(), title)
                + 20.0;
            let r = Rect::from_min_size(pos2(x, header.top()), vec2(width, HEADER));
            let response = ui.interact(r, Id::new(("panel-tab", tab as u8)), Sense::click());
            draw::name(&response, WidgetType::Button, title);
            let color = if active || response.hovered() {
                theme.panel_active_fg
            } else {
                theme.panel_inactive_fg
            };
            Text::new(color).size(11.0).center(ui.painter(), r, title);
            if active {
                let line = Rect::from_min_max(
                    pos2(r.left() + 10.0, r.bottom() - 8.0),
                    pos2(r.right() - 10.0, r.bottom() - 7.0),
                );
                draw::fill(ui.painter(), line, theme.panel_active);
            }
            if response.clicked() {
                self.show_panel_tab(tab);
            }
            x += width;
        }

        let mut bar = ToolbarRight::new(header, 8.0);
        if IconButton::new(codicon::CLOSE, "Hide Panel (Ctrl+J)")
            .show(ui, bar.next(), &theme)
            .clicked()
        {
            self.actions.push(Action::Run(Cmd::TogglePanel));
        }
        let glyph = if self.panel.maximized {
            codicon::CHEVRON_DOWN
        } else {
            codicon::CHEVRON_UP
        };
        let label = if self.panel.maximized {
            "Restore Panel Size"
        } else {
            "Maximize Panel Size"
        };
        if IconButton::new(glyph, label)
            .show(ui, bar.next(), &theme)
            .clicked()
        {
            self.actions.push(Action::Run(Cmd::MaximizePanel));
        }
        let body = rect.with_min_y(header.bottom());
        match self.panel.tab {
            PanelTab::Problems => self.show_problems(ui, body),
            PanelTab::Output => {
                if IconButton::new(codicon::CLEAR_ALL, "Clear Output")
                    .show(ui, bar.next(), &theme)
                    .clicked()
                {
                    self.output.clear();
                }
                self.show_output(ui, body);
            }
            PanelTab::Terminal => {
                for (glyph, label, cmd) in [
                    (codicon::TRASH, "Kill Terminal", Cmd::KillTerminal),
                    (
                        codicon::SPLIT_HORIZONTAL,
                        "Split Terminal (Ctrl+Shift+5)",
                        Cmd::SplitTerminal,
                    ),
                ] {
                    if IconButton::new(glyph, label)
                        .show(ui, bar.next(), &theme)
                        .clicked()
                    {
                        self.actions.push(Action::Run(cmd));
                    }
                }
                let place = bar.next();
                if IconButton::new(codicon::CHEVRON_DOWN, "Launch Profile...")
                    .show(ui, place, &theme)
                    .clicked()
                {
                    self.list_shells(ShellsFor::Menu(place.right_bottom()));
                }
                if IconButton::new(codicon::ADD, "New Terminal (Ctrl+Shift+`)")
                    .show(ui, bar.next(), &theme)
                    .clicked()
                {
                    self.actions.push(Action::Run(Cmd::NewTerminal));
                }
                self.show_terminal_label(ui, header, bar.left());
                self.show_terminals(ui, body);
            }
        }
    }

    /// Name of the only terminal; with several of them there is a list instead.
    fn show_terminal_label(&self, ui: &Ui, header: Rect, right: f32) {
        let theme = &self.theme;
        let count: usize = self.panel.splits.iter().map(|s| s.terminals.len()).sum();
        let Some(terminal) = self.panel.terminal().filter(|_| count == 1) else {
            return;
        };
        let text = Text::new(theme.panel_active_fg).size(12.0);
        let width = text.width(ui.painter(), &terminal.name);
        let area = Rect::from_min_max(
            pos2(right - width - 4.0, header.top()),
            pos2(right, header.bottom()),
        );
        text.left(ui.painter(), area, &terminal.name);
        let center = pos2(area.left() - 12.0, header.center().y);
        draw::icon(ui.painter(), center, codicon::TERMINAL, 16.0, theme.icon);
        if let Some(title) = &terminal.title {
            ui.interact(area, Id::new("terminal-label"), Sense::hover())
                .on_hover_text(title.as_str());
        }
    }

    fn show_terminals(&mut self, ui: &mut Ui, mut rect: Rect) {
        let theme = self.theme.clone();
        let count: usize = self.panel.splits.iter().map(|s| s.terminals.len()).sum();
        if count > 1 && rect.width() > 2.0 * LIST {
            let list = rect.with_min_x(rect.right() - LIST);
            rect.max.x = list.left();
            self.show_terminal_list(ui, list);
        }
        let metrics = self.terminal_metrics.clone();
        let Some(split) = self.panel.splits.get_mut(self.panel.active) else {
            return;
        };
        let width = rect.width() / split.terminals.len() as f32;
        let mut focused = None;
        let mut menu = None;
        for (i, terminal) in split.terminals.iter_mut().enumerate() {
            let left = rect.left() + i as f32 * width;
            let part = Rect::from_min_max(
                pos2(left.round(), rect.top()),
                pos2((left + width).round(), rect.bottom()),
            );
            let id = Self::terminal_id(terminal.id);
            let cx = TerminalCx {
                theme: &theme,
                metrics: &metrics,
                id,
            };
            let event = draw::region(ui, part, "terminal", |ui| {
                terminal_view::show(ui, part, terminal, &cx)
            });
            if let Some(TerminalEvent::ContextMenu(pos)) = event {
                menu = Some(pos);
                focused = Some(i);
            }
            if ui.memory(|m| m.has_focus(id)) {
                focused = Some(i);
            }
            if i > 0 {
                draw::border_left(ui.painter(), part, theme.panel_border);
            }
        }
        if let Some(i) = focused {
            split.active = i;
        }
        if let Some(pos) = menu {
            self.menu = Some(Menu::at(
                pos,
                vec![
                    item("Copy", Action::TerminalCopy),
                    item("Paste", Action::TerminalPaste),
                    None,
                    item("Split Terminal", Action::Run(Cmd::SplitTerminal)),
                    item("Clear", Action::Run(Cmd::ClearTerminal)),
                    item("Kill Terminal", Action::Run(Cmd::KillTerminal)),
                ],
            ));
        }
    }

    fn show_terminal_list(&mut self, ui: &Ui, rect: Rect) {
        let theme = self.theme.clone();
        draw::border_left(ui.painter(), rect, theme.panel_border);
        let active = self.panel.active_terminal();
        let (mut show, mut kill) = (None, None);
        let mut y = rect.top();
        for split in &self.panel.splits {
            for (i, terminal) in split.terminals.iter().enumerate() {
                let row =
                    Rect::from_min_size(pos2(rect.left() + 1.0, y), vec2(rect.width() - 1.0, ROW));
                y += ROW;
                let id = Id::new(("terminal-row", terminal.id));
                let response = ui.interact(row, id, Sense::click());
                draw::name(&response, WidgetType::Button, &terminal.name);
                let hovered = ui.rect_contains_pointer(row);
                let selected = active == Some(terminal.id);
                if selected {
                    draw::row(ui.painter(), row, theme.list_inactive_bg);
                    let line = row.with_max_x(row.left() + 1.0);
                    draw::fill(ui.painter(), line, theme.panel_active);
                } else if hovered {
                    draw::row(ui.painter(), row, theme.list_hover);
                }
                let mut x = row.left() + 10.0;
                if split.terminals.len() > 1 {
                    let branch = match i {
                        0 => "┌",
                        _ if i + 1 == split.terminals.len() => "└",
                        _ => "├",
                    };
                    let area = Rect::from_min_size(pos2(x, row.top()), vec2(12.0, ROW));
                    Text::new(theme.description).left(ui.painter(), area, branch);
                    x += 12.0;
                }
                let center = pos2(x + 8.0, row.center().y);
                draw::icon(ui.painter(), center, codicon::TERMINAL, 16.0, theme.icon);
                let area = Rect::from_min_max(
                    pos2(x + 22.0, row.top()),
                    pos2(row.right() - 28.0, row.bottom()),
                );
                Text::new(theme.side_fg).left(ui.painter(), area, &terminal.name);
                if hovered {
                    let mut bar = ToolbarRight::new(row, 4.0);
                    let button = IconButton::new(codicon::TRASH, "Kill").salt(terminal.id as usize);
                    if button.show(ui, bar.next(), &theme).clicked() {
                        kill = Some(terminal.id);
                    }
                }
                if response.clicked() {
                    show = Some(terminal.id);
                }
            }
        }
        if let Some(id) = show {
            self.panel.activate(id);
            self.focus_terminal();
        }
        if let Some(id) = kill {
            self.kill_terminal(id);
        }
    }

    fn show_output(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        let metrics = self.editor_metrics.clone();
        let list = draw::List {
            id: Id::new("output"),
            row_height: metrics.height,
            len: self.output.len(),
        };
        let grew = self.panel.output_seen != self.output.len();
        self.panel.output_seen = self.output.len();
        let reveal = grew.then(|| self.output.len().saturating_sub(1));
        if self.output.is_empty() {
            Text::new(theme.description).left(
                ui.painter(),
                Rect::from_min_size(rect.min + vec2(20.0, 0.0), vec2(300.0, 24.0)),
                "Nothing has been logged yet.",
            );
        }
        let output = &self.output;
        let area = rect.with_min_x(rect.left() + 20.0);
        list.show(
            ui,
            area,
            &mut self.panel.output_scroll,
            reveal,
            &theme,
            |ui, i, row| {
                let mut line = Line::new(&metrics);
                let columns = (row.width() / metrics.width) as usize;
                for (column, c) in output[i].chars().take(columns).enumerate() {
                    line.push(column, c, 1, Style::plain(theme.editor_fg));
                }
                line.paint(&ui.painter_at(row), Align2::LEFT_TOP.pos_in_rect(&row));
            },
        );
    }
}
