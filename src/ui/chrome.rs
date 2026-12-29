//! The frame around the views: title bar, activity bar, side bar header and status bar.

use std::time::Duration;

use egui::{
    Align2, CursorIcon, Id, PointerButton, Rect, ResizeDirection, Sense, Ui, ViewportCommand,
    WidgetType, pos2, vec2,
};

use super::activity_icons::ActivityIcon;
use super::app::{Action, App, SideView};
use super::codicon;
use super::commands::{Cmd, MENU_BAR};
use super::draw::{self, IconButton, Text, ToolbarRight};
use super::editors::paint_logo;
use super::menu::{Menu, item};
use super::quick::SEARCH_GLYPH;
use crate::core::editing::visual_column;
use crate::core::files;

impl App {
    pub(super) fn show_title_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        let (focused, maximized) =
            ui.input(|i| (i.focused, i.viewport().maximized.unwrap_or(false)));
        // The background is that of the whole window, which would flicker with the focus.
        let fg = if focused {
            theme.title_fg
        } else {
            theme.title_inactive_fg
        };
        let custom = !self.settings.native_title_bar;

        // Behind everything else: moving the window.
        let drag = ui.interact(rect, Id::new("title-drag"), Sense::click_and_drag());
        if custom {
            if drag.drag_started_by(PointerButton::Primary) {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
            if drag.double_clicked() {
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            }
        }

        paint_logo(
            ui.painter(),
            pos2(rect.left() + 18.0, rect.center().y),
            22.0,
        );

        // Menu bar.
        let mut x = rect.left() + 36.0;
        self.menu_bar_x.clear();
        self.menu_bar_hovered = false;
        let open = self.menu.as_ref().and_then(|m| m.bar);
        // A resting pointer must not undo a change by the keyboard.
        let moved = ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
        for (i, (title, _)) in MENU_BAR.iter().enumerate() {
            let text = Text::new(fg);
            let width = text.width(ui.painter(), title) + 16.0;
            let r =
                Rect::from_min_size(pos2(x, rect.top() + 6.0), vec2(width, rect.height() - 13.0));
            self.menu_bar_x.push(x);
            x += width;
            let response = ui.interact(r, Id::new(("menu-bar", i)), Sense::click());
            draw::name(&response, WidgetType::Button, title);
            let hovered = ui
                .input(|i| i.pointer.interact_pos())
                .is_some_and(|p| r.contains(p));
            self.menu_bar_hovered |= hovered;
            if hovered || open == Some(i) {
                ui.painter().rect_filled(r, 5.0, theme.toolbar_hover);
            }
            text.center(ui.painter(), r, title);
            let below = pos2(r.left(), r.bottom() + 2.0);
            if hovered && ui.input(|i| i.pointer.primary_pressed()) {
                if open == Some(i) {
                    self.menu = None;
                } else {
                    self.open_bar_menu(i, below);
                }
            } else if hovered && moved && open.is_some_and(|o| o != i) {
                self.open_bar_menu(i, below);
            }
        }
        let menu_end = x;

        // Window and layout buttons.
        let mut right = rect.right();
        if custom {
            let glyph = if maximized {
                codicon::CHROME_RESTORE
            } else {
                codicon::CHROME_MAXIMIZE
            };
            for (glyph, label, command) in [
                (codicon::CHROME_CLOSE, "Close", ViewportCommand::Close),
                (glyph, "Maximize", ViewportCommand::Maximized(!maximized)),
                (
                    codicon::CHROME_MINIMIZE,
                    "Minimize",
                    ViewportCommand::Minimized(true),
                ),
            ] {
                let r = Rect::from_min_size(
                    pos2(right - 46.0, rect.top()),
                    vec2(46.0, rect.height() - 1.0),
                );
                right -= 46.0;
                let response = ui.interact(r, Id::new(("window", label)), Sense::click());
                draw::name(&response, WidgetType::Button, label);
                // These belong to the window, where the pointer stays an arrow.
                let response = response.on_hover_cursor(CursorIcon::Default);
                let mut color = fg;
                if response.hovered() {
                    let close = label == "Close";
                    let hover = if close {
                        color = egui::Color32::WHITE;
                        egui::Color32::from_rgb(0xE8, 0x11, 0x23)
                    } else {
                        theme.toolbar_hover
                    };
                    draw::fill(ui.painter(), r, hover);
                }
                draw::icon(ui.painter(), r.center(), glyph, 16.0, color);
                if response.clicked() {
                    ui.ctx().send_viewport_cmd(command);
                }
            }
        }
        let mut bar = ToolbarRight::new(rect.with_max_x(right), 8.0);
        let (panel, side) = (self.panel.visible, self.sidebar_visible);
        for (glyph, label, cmd) in [
            (
                if panel {
                    codicon::LAYOUT_PANEL
                } else {
                    codicon::LAYOUT_PANEL_OFF
                },
                "Toggle Panel (Ctrl+J)",
                Cmd::TogglePanel,
            ),
            (
                if side {
                    codicon::LAYOUT_SIDEBAR_LEFT
                } else {
                    codicon::LAYOUT_SIDEBAR_LEFT_OFF
                },
                "Toggle Primary Side Bar (Ctrl+B)",
                Cmd::ToggleSidebar,
            ),
        ] {
            if IconButton::new(glyph, label)
                .color(fg)
                .show(ui, bar.next(), &theme)
                .clicked()
            {
                self.actions.push(Action::Run(cmd));
            }
        }

        // Command center, in the middle as long as there is room.
        let (low, high) = (menu_end + 58.0, bar.left() - 12.0);
        let width = (rect.width() * 0.38).clamp(0.0, 600.0).min(high - low);
        if width > 90.0 {
            let center = rect.center().x.clamp(low + width / 2.0, high - width / 2.0);
            let r = Rect::from_center_size(pos2(center, rect.center().y), vec2(width, 22.0));
            let response = ui.interact(r, Id::new("command-center"), Sense::click());
            draw::name(&response, WidgetType::Button, "Search files");
            let painter = ui.painter();
            let fill = if response.hovered() {
                theme.command_hover
            } else {
                theme.command_bg
            };
            painter.rect_filled(r, 6.0, fill);
            draw::outline(painter, r, 6.0, theme.command_border);
            let name = self
                .root
                .as_deref()
                .map_or_else(|| "Search".to_owned(), files::file_name);
            let text = Text::new(fg).size(12.0);
            let half = (text.width(painter, &name).min(width - 50.0) + 18.0) / 2.0;
            draw::icon(
                painter,
                pos2(r.center().x - half + 6.0, r.center().y),
                SEARCH_GLYPH,
                14.0,
                fg,
            );
            let area = Rect::from_min_max(
                pos2(r.center().x - half + 18.0, r.top()),
                pos2(r.right() - 8.0, r.bottom()),
            );
            text.left(painter, area, &name);
            if response.clicked() {
                self.actions.push(Action::Run(Cmd::QuickOpen));
            }
            let mut x = r.left() - 54.0;
            for (glyph, label, cmd, usable) in [
                (
                    codicon::ARROW_LEFT,
                    "Go Back (Alt+LeftArrow)",
                    Cmd::GoBack,
                    !self.back.is_empty(),
                ),
                (
                    codicon::ARROW_RIGHT,
                    "Go Forward (Alt+RightArrow)",
                    Cmd::GoForward,
                    !self.forward.is_empty(),
                ),
            ] {
                let b = Rect::from_min_size(pos2(x, r.top()), vec2(22.0, 22.0));
                x += 25.0;
                let color = if usable { fg } else { fg.gamma_multiply(0.4) };
                let clicked = IconButton::new(glyph, label)
                    .color(color)
                    .enabled(usable)
                    .show(ui, b, &theme)
                    .clicked();
                if clicked && usable {
                    self.actions.push(Action::Run(cmd));
                }
            }
        }
    }

    pub(super) fn show_activity_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        draw::fill(ui.painter(), rect, theme.activity_bg);
        if self.sidebar_visible {
            draw::border_right(ui.painter(), rect, theme.activity_border);
        }
        let changes = self
            .git
            .as_ref()
            .map_or(0, |g| g.staged.len() + g.unstaged.len());
        let updates = self.count_updates();
        let mut top = rect.top();
        for (view, icon, label, count) in [
            (
                SideView::Explorer,
                ActivityIcon::Files,
                "Explorer (Ctrl+Shift+E)",
                0,
            ),
            (
                SideView::Search,
                ActivityIcon::Search,
                "Search (Ctrl+Shift+F)",
                0,
            ),
            (
                SideView::Scm,
                ActivityIcon::SourceControl,
                "Source Control (Ctrl+Shift+G)",
                changes,
            ),
            (
                SideView::Extensions,
                ActivityIcon::Extensions,
                "Extensions (Ctrl+Shift+X)",
                updates,
            ),
        ] {
            let r = Rect::from_min_size(pos2(rect.left(), top), vec2(rect.width(), 48.0));
            top += 48.0;
            let response = ui.interact(r, Id::new(("activity", label)), Sense::click());
            draw::name(&response, WidgetType::Button, label);
            let active = self.shows(view);
            let color = if active || response.hovered() {
                theme.activity_fg
            } else {
                theme.activity_inactive
            };
            if active {
                let tile = Rect::from_center_size(r.center(), vec2(36.0, 36.0));
                let bg = theme.tile(theme.activity_bg);
                ui.painter().rect_filled(tile, 9.0, bg);
                icon.paint_filled(ui.painter(), r.center(), color, bg);
            } else {
                icon.paint(ui.painter(), r.center(), color);
            }
            if count > 0 {
                let text = if count > 99 {
                    "99+".to_owned()
                } else {
                    count.to_string()
                };
                let style = Text::new(theme.activity_badge_fg).size(9.0).bold();
                let w = (style.width(ui.painter(), &text) + 8.0).max(16.0);
                let b = Rect::from_center_size(
                    pos2(r.center().x + 9.0, r.center().y + 9.0),
                    vec2(w, 16.0),
                );
                ui.painter().rect_filled(b, 8.0, theme.activity_badge_bg);
                style.center(ui.painter(), b, &text);
            }
            if response.on_hover_text(label).clicked() {
                if active {
                    self.sidebar_visible = false;
                } else {
                    self.show_side(view);
                }
            }
        }
        let gear = Rect::from_min_size(
            pos2(rect.left(), rect.bottom() - 48.0),
            vec2(rect.width(), 48.0),
        );
        let response = ui.interact(gear, Id::new("manage"), Sense::click());
        draw::name(&response, WidgetType::Button, "Manage");
        let color = if response.hovered() {
            theme.activity_fg
        } else {
            theme.activity_inactive
        };
        ActivityIcon::Gear.paint(ui.painter(), gear.center(), color);
        if response.on_hover_text("Manage").clicked() {
            let run = |label: &str, cmd: Cmd| item(label, Action::Run(cmd));
            let toggle = if theme.dark {
                "Switch to Light Theme"
            } else {
                "Switch to Dark Theme"
            };
            let rows = vec![
                run("Command Palette...", Cmd::CommandPalette),
                None,
                run("Settings", Cmd::OpenSettings),
                run("Extensions", Cmd::ShowExtensions),
                run("Color Theme...", Cmd::ColorTheme),
                run("File Icon Theme...", Cmd::FileIconTheme),
                run(toggle, Cmd::ToggleTheme),
                None,
                run("Editor Font...", Cmd::EditorFont),
                run("Editor Font Size...", Cmd::EditorFontSize),
                run("Terminal Font...", Cmd::TerminalFont),
                run("Terminal Font Size...", Cmd::TerminalFontSize),
                run("Default Shell...", Cmd::SelectShell),
                None,
                run("About", Cmd::About),
            ];
            let menu = Menu::at(gear.right_bottom() - vec2(0.0, 6.0), rows);
            self.menu = Some(menu.aligned(Align2::LEFT_BOTTOM));
        }
    }

    pub(super) fn show_side(&mut self, view: SideView) {
        self.sidebar_visible = true;
        self.side_view = view;
        match view {
            SideView::Search => self.search.focus = true,
            SideView::Explorer => self.want_focus = Some(Self::explorer_id()),
            SideView::Scm => self.want_focus = Some(Id::new("commit-message")),
            SideView::Extensions => self.extensions.focus = true,
        }
    }

    pub(super) fn show_sidebar(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        draw::fill(ui.painter(), rect, theme.side_bg);
        let header = rect.with_max_y(rect.top() + 35.0);
        let title = match self.side_view {
            SideView::Explorer => "EXPLORER",
            SideView::Search => "SEARCH",
            SideView::Scm => "SOURCE CONTROL",
            SideView::Extensions => "EXTENSIONS",
        };
        let area = header.with_min_x(header.left() + 20.0);
        Text::new(theme.side_fg)
            .size(11.0)
            .left(ui.painter(), area, title);
        let mut bar = ToolbarRight::new(header, 8.0);
        let has_repo = self.git.is_some();
        let buttons: &[(char, &str, Cmd)] = match self.side_view {
            SideView::Scm if has_repo => &[
                (codicon::REFRESH, "Refresh", Cmd::GitRefresh),
                (codicon::CHECK, "Commit", Cmd::GitCommit),
            ],
            SideView::Extensions if self.count_updates() > 0 => &[
                (
                    codicon::REFRESH,
                    "Check for Extension Updates",
                    Cmd::CheckExtensionUpdates,
                ),
                (
                    codicon::CLOUD_DOWNLOAD,
                    "Update All Extensions",
                    Cmd::UpdateExtensions,
                ),
            ],
            SideView::Extensions => &[(
                codicon::REFRESH,
                "Check for Extension Updates",
                Cmd::CheckExtensionUpdates,
            )],
            _ => &[],
        };
        for (glyph, label, cmd) in buttons {
            if IconButton::new(*glyph, label)
                .show(ui, bar.next(), &theme)
                .clicked()
            {
                self.actions.push(Action::Run(*cmd));
            }
        }
        if self.side_view == SideView::Search {
            let button = IconButton::new(codicon::CLEAR_ALL, "Clear Search Results");
            if button.show(ui, bar.next(), &theme).clicked() {
                self.search.query.text.clear();
                self.search.clear();
            }
        }
        let body = Rect::from_min_max(
            pos2(rect.left(), header.bottom()),
            pos2(rect.right() - 1.0, rect.bottom()),
        );
        draw::region(ui, body, title, |ui| match self.side_view {
            SideView::Explorer => self.show_explorer(ui, body),
            SideView::Search => self.show_search(ui, body),
            SideView::Scm => self.show_scm(ui, body),
            SideView::Extensions => self.show_extensions(ui, body),
        });
    }

    pub(super) fn show_status_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        draw::fill(ui.painter(), rect, theme.status_bg);

        let mut left = rect.left() + 8.0;
        let mut clicked = Vec::new();
        if let Some(git) = &self.git {
            let branch = format!(
                "{}{}",
                git.branch,
                if git.unstaged.is_empty() && git.staged.is_empty() {
                    ""
                } else {
                    "*"
                }
            );
            let hint = "Checkout Branch...";
            if status_item(
                ui,
                rect,
                &mut left,
                true,
                Some(codicon::SOURCE_CONTROL),
                &branch,
                hint,
                &theme,
            ) {
                clicked.push(Cmd::GitCheckout);
            }
            if git.has_upstream {
                let text = format!("{}↓ {}↑", git.behind, git.ahead);
                let hint = "Commits to pull and push. Click to pull.";
                if status_item(
                    ui,
                    rect,
                    &mut left,
                    true,
                    Some(codicon::SYNC),
                    &text,
                    hint,
                    &theme,
                ) {
                    clicked.push(Cmd::GitPull);
                }
            }
        }
        let (bad, doubtful) = self.problems.counts();
        if !self.languages.is_idle() || bad + doubtful > 0 {
            let text = format!("{bad}  {} {doubtful}", codicon::WARNING);
            let hint = "Show Problems (Ctrl+Shift+M)";
            if status_item(
                ui,
                rect,
                &mut left,
                true,
                Some(codicon::ERROR),
                &text,
                hint,
                &theme,
            ) {
                clicked.push(Cmd::ShowProblems);
            }
        }
        if let Some(progress) = self.languages.progress() {
            let short: String = progress.chars().take(60).collect();
            status_item(
                ui,
                rect,
                &mut left,
                true,
                Some(codicon::SYNC),
                &short,
                &progress,
                &theme,
            );
        }
        const NOTE: Duration = Duration::from_secs(5);
        let note = if let Some(chord) = self.chord {
            Some(format!(
                "({}) was pressed. Waiting for second key of chord...",
                chord.label()
            ))
        } else {
            self.status_note
                .as_ref()
                .filter(|(_, at)| at.elapsed() < NOTE)
                .map(|(text, at)| {
                    ui.ctx().request_repaint_after(NOTE - at.elapsed());
                    text.clone()
                })
        };
        if let Some(note) = note {
            status_item(ui, rect, &mut left, true, None, &note, "", &theme);
        }

        let mut right = rect.right() - 8.0;
        let count = self.toasts.len();
        let bell = if count > 0 {
            codicon::BELL_DOT
        } else {
            codicon::BELL
        };
        let hint = if count > 0 {
            "Clear Notifications"
        } else {
            "No Notifications"
        };
        if status_item(ui, rect, &mut right, false, Some(bell), "", hint, &theme) {
            self.toasts.clear();
        }
        if let Some((text, hint)) = self.interpreter_status()
            && status_item(ui, rect, &mut right, false, None, &text, &hint, &theme)
        {
            clicked.push(Cmd::SelectInterpreter);
        }
        let info = self.active_editor().map(|(doc, view)| {
            let sel = view.cursors.primary();
            let line = doc.buffer.line_of(sel.head) + 1;
            let column = visual_column(&doc.buffer, sel.head, doc.indent.size) + 1;
            let mut position = if view.cursors.all().len() > 1 {
                format!("{} selections", view.cursors.all().len())
            } else {
                format!("Ln {line}, Col {column}")
            };
            let selected: usize = view.cursors.all().iter().map(|s| s.range().len()).sum();
            if selected > 0 {
                position = match view.cursors.all().len() {
                    1 => format!("{position} ({selected} selected)"),
                    _ => format!("{position} ({selected} characters selected)"),
                };
            }
            let indent = if doc.indent.spaces {
                "Spaces"
            } else {
                "Tab Size"
            };
            let encoding = if doc.buffer.bom {
                "UTF-8 with BOM"
            } else {
                "UTF-8"
            };
            [
                (
                    doc.lang.name.to_owned(),
                    "Select Language Mode",
                    Some(Cmd::ChangeLanguage),
                ),
                (
                    doc.buffer.eol.label().to_owned(),
                    "Select End of Line Sequence",
                    Some(Cmd::ChangeEol),
                ),
                (encoding.to_owned(), "Encoding", None),
                (
                    format!("{indent}: {}", doc.indent.size),
                    "Select Indentation",
                    Some(Cmd::ChangeIndent),
                ),
                (position, "Go to Line/Column", Some(Cmd::GotoLine)),
            ]
        });
        for (text, hint, cmd) in info.into_iter().flatten() {
            if status_item(ui, rect, &mut right, false, None, &text, hint, &theme) {
                clicked.extend(cmd);
            }
        }
        self.actions.extend(clicked.into_iter().map(Action::Run));
    }
}

/// Draws one entry of the status bar and moves `x` past it. Returns whether it was clicked.
#[expect(clippy::too_many_arguments, reason = "plain painting parameters")]
fn status_item(
    ui: &Ui,
    bar: Rect,
    x: &mut f32,
    from_left: bool,
    glyph: Option<char>,
    text: &str,
    hint: &str,
    theme: &super::theme::Theme,
) -> bool {
    let style = Text::new(theme.status_fg).size(12.0);
    let icon = if glyph.is_some() { 14.0 } else { 0.0 };
    let gap = if glyph.is_some() && !text.is_empty() {
        4.0
    } else {
        0.0
    };
    let width = style.width(ui.painter(), text) + icon + gap + 10.0;
    let left = if from_left { *x } else { *x - width };
    let r = Rect::from_min_size(pos2(left, bar.top() + 1.0), vec2(width, bar.height() - 1.0));
    *x = if from_left {
        r.right() + 2.0
    } else {
        r.left() - 2.0
    };
    let id = Id::new((
        "status",
        hint,
        from_left,
        if hint.is_empty() { text } else { "" },
    ));
    let response = ui.interact(r, id, Sense::click());
    // Without a hint, it only says something.
    let label = if text.is_empty() { hint } else { text };
    draw::name_if(&response, WidgetType::Button, label, !hint.is_empty());
    if response.hovered() && !hint.is_empty() {
        draw::fill(ui.painter(), r, theme.status_hover);
    }
    if let Some(glyph) = glyph {
        let center = pos2(r.left() + 5.0 + icon / 2.0, r.center().y);
        draw::icon(ui.painter(), center, glyph, 14.0, theme.status_fg);
    }
    style.left(
        ui.painter(),
        r.with_min_x(r.left() + 5.0 + icon + gap)
            .expand2(vec2(2.0, 0.0))
            .translate(vec2(2.0, 0.0)),
        text,
    );
    let clicked = response.clicked();
    if !hint.is_empty() {
        response.on_hover_text(hint);
    }
    clicked
}

/// Lets the borders of the undecorated window resize it.
pub fn resize_edges(ui: &Ui) {
    const EDGE: f32 = 4.0;
    let screen = ui.ctx().content_rect();
    let Some(p) = ui.input(|i| i.pointer.latest_pos()) else {
        return;
    };
    let (west, east) = (p.x < screen.left() + EDGE, p.x > screen.right() - EDGE);
    let (north, south) = (p.y < screen.top() + EDGE, p.y > screen.bottom() - EDGE);
    let (direction, cursor) = match (north, south, west, east) {
        (true, _, true, _) => (ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest),
        (true, _, _, true) => (ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast),
        (_, true, true, _) => (ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest),
        (_, true, _, true) => (ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast),
        (true, ..) => (ResizeDirection::North, CursorIcon::ResizeNorth),
        (_, true, ..) => (ResizeDirection::South, CursorIcon::ResizeSouth),
        (_, _, true, _) => (ResizeDirection::West, CursorIcon::ResizeWest),
        (_, _, _, true) => (ResizeDirection::East, CursorIcon::ResizeEast),
        _ => return,
    };
    ui.ctx().set_cursor_icon(cursor);
    if ui.input(|i| i.pointer.primary_pressed()) {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::BeginResize(direction));
    }
}
