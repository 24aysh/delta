//! The source control view: staging, committing and opening diffs.

use std::path::{Path, PathBuf};

use egui::{Id, Key, Modifiers, Rect, Sense, Ui, WidgetType, pos2, vec2};

use super::app::{Action, App, Message};
use super::codicon;
use super::commands::Cmd;
use super::dialog::Dialog;
use super::document::{Content, DiffView};
use super::draw::{self, IconButton, Input, Text, ToolbarRight};
use super::file_icons;
use super::menu::{Menu, item};
use super::search_view::badge;
use crate::core::buffer::Buffer;
use crate::core::diff;
use crate::core::files;
use crate::core::git::{self, Entry, FileState, Status};

const ROW: f32 = 22.0;

#[derive(Default)]
pub struct Scm {
    pub message: String,
    scroll: f32,
    staged_closed: bool,
    changes_closed: bool,
}

enum Line {
    Header { staged: bool },
    File { staged: bool, index: usize },
}

impl App {
    pub(super) fn show_scm(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        let (left, right) = (rect.left() + 20.0, rect.right() - 12.0);
        let Some(status) = self.git.clone() else {
            let text =
                Rect::from_min_max(pos2(left, rect.top() + 6.0), pos2(right, rect.top() + 26.0));
            let message = if self.root.is_some() {
                "This folder has no Git repository."
            } else {
                "You have not yet opened a folder."
            };
            Text::new(theme.side_fg).left(ui.painter(), text, message);
            let button =
                Rect::from_min_size(pos2(left, text.bottom() + 12.0), vec2(right - left, 28.0));
            if let Some(root) = self.root.clone() {
                if draw::button(ui, button, "Initialize Repository", true, &theme).clicked() {
                    self.spawn(move || {
                        let result = git::run(&root, &["init"]).map(drop);
                        Some(Message::GitDone("init", result))
                    });
                }
            } else if draw::button(ui, button, "Open Folder", true, &theme).clicked() {
                self.actions.push(Action::Run(Cmd::OpenFolder));
            }
            return;
        };

        let id = Id::new("commit-message");
        let commit_key = ui.memory(|m| m.has_focus(id))
            && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Enter));
        let lines = self.scm.message.lines().count().clamp(1, 6);
        let row = ui
            .ctx()
            .fonts_mut(|f| f.row_height(&super::fonts::ui(draw::UI_SIZE)));
        let height = (lines as f32 * row + 11.0).max(27.0);
        let input = Rect::from_min_max(
            pos2(left - 8.0, rect.top() + 2.0),
            pos2(right, rect.top() + 2.0 + height),
        );
        let hint = format!("Message (Ctrl+Enter to commit on \"{}\")", status.branch);
        Input::new(id, &hint)
            .rows(lines.max(2))
            .show(ui, input, &mut self.scm.message, &theme);
        let button = Rect::from_min_size(
            pos2(input.left(), input.bottom() + 8.0),
            vec2(input.width(), 28.0),
        );
        if draw::button(ui, button, "Commit", true, &theme).clicked() || commit_key {
            self.actions.push(Action::Run(Cmd::GitCommit));
        }
        let body = rect.with_min_y(button.bottom() + 10.0);
        self.show_changes(ui, body, &status);
    }

    fn show_changes(&mut self, ui: &mut Ui, rect: Rect, status: &Status) {
        let theme = self.theme.clone();
        let mut lines = Vec::new();
        let sections = [
            (true, &status.staged, self.scm.staged_closed),
            (false, &status.unstaged, self.scm.changes_closed),
        ];
        for (staged, entries, closed) in sections {
            if entries.is_empty() && staged {
                continue;
            }
            lines.push(Line::Header { staged });
            if !closed {
                lines.extend((0..entries.len()).map(|index| Line::File { staged, index }));
            }
        }
        let list = draw::List {
            id: Id::new("scm-list"),
            row_height: ROW,
            len: lines.len(),
        };
        let mut scroll = self.scm.scroll;
        list.show(ui, rect, &mut scroll, None, &theme, |ui, i, row| {
            let response = ui.interact(row, Id::new(("scm-row", i)), Sense::click());
            let hovered = ui.rect_contains_pointer(row);
            if hovered {
                draw::row(ui.painter(), row, theme.list_hover);
            }
            let y = row.center().y;
            let mut bar = ToolbarRight::new(
                row,
                if matches!(lines[i], Line::File { .. }) {
                    28.0
                } else {
                    34.0
                },
            );
            match lines[i] {
                Line::Header { staged } => {
                    let (title, entries, closed) = if staged {
                        (
                            "Staged Changes",
                            &status.staged,
                            &mut self.scm.staged_closed,
                        )
                    } else {
                        ("Changes", &status.unstaged, &mut self.scm.changes_closed)
                    };
                    draw::name(&response, WidgetType::CollapsingHeader, title);
                    let glyph = if *closed {
                        codicon::CHEVRON_RIGHT
                    } else {
                        codicon::CHEVRON_DOWN
                    };
                    draw::icon(
                        ui.painter(),
                        pos2(row.left() + 12.0, y),
                        glyph,
                        16.0,
                        theme.icon,
                    );
                    if response.clicked() {
                        *closed = !*closed;
                    }
                    let area = row.with_min_x(row.left() + 24.0);
                    Text::new(theme.side_fg).left(ui.painter(), area, title);
                    badge(ui, row, &entries.len().to_string(), &theme);
                    if hovered && !entries.is_empty() {
                        let paths: Vec<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
                        self.entry_buttons(ui, &mut bar, staged, paths, i, true);
                    }
                }
                Line::File { staged, index } => {
                    let entries = if staged {
                        &status.staged
                    } else {
                        &status.unstaged
                    };
                    let Some(entry) = entries.get(index) else {
                        return;
                    };
                    let name = files::file_name(&entry.path);
                    draw::name(&response, WidgetType::Button, &name);
                    if hovered {
                        self.entry_buttons(
                            ui,
                            &mut bar,
                            staged,
                            vec![entry.path.clone()],
                            i,
                            false,
                        );
                    }
                    self.paint_entry(ui, row, bar.left(), entry, &name, status);
                    if response.clicked() {
                        self.actions.push(open_entry(entry, staged));
                    }
                    if response.secondary_clicked()
                        && let Some(pos) = response.interact_pointer_pos()
                    {
                        self.menu = Some(Menu::at(pos, entry_menu(entry, staged)));
                    }
                }
            }
        });
        self.scm.scroll = scroll;
    }

    fn paint_entry(
        &self,
        ui: &Ui,
        row: Rect,
        right: f32,
        entry: &Entry,
        name: &str,
        status: &Status,
    ) {
        let theme = &self.theme;
        let painter = ui.painter();
        let color = self
            .git_color(Some(entry.state), theme)
            .unwrap_or(theme.side_fg);
        let icons = &self.file_icons;
        let icon = pos2(row.left() + 28.0, row.center().y);
        icons.file(painter, file_icons::around(icon), &entry.path, theme.dark);
        let area = Rect::from_min_max(
            pos2(
                row.left() + if icons.shows() { 40.0 } else { 20.0 },
                row.top(),
            ),
            pos2(right, row.bottom()),
        );
        let deleted = entry.state == FileState::Deleted;
        let used = Text::new(theme.side_fg)
            .strike(deleted)
            .left(painter, area, name);
        let dir = entry
            .path
            .parent()
            .and_then(|p| p.strip_prefix(&status.root).ok())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let rest = area.with_min_x((used.right() + 6.0).min(area.right()));
        Text::new(theme.description)
            .size(12.0)
            .left(painter, rest, &dir);
        let mark =
            Rect::from_center_size(pos2(row.right() - 17.0, row.center().y), vec2(20.0, ROW));
        Text::new(color)
            .size(12.0)
            .center(painter, mark, entry.state.letter());
    }

    fn entry_buttons(
        &mut self,
        ui: &Ui,
        bar: &mut ToolbarRight,
        staged: bool,
        paths: Vec<PathBuf>,
        salt: usize,
        all: bool,
    ) {
        let theme = self.theme.clone();
        let pick = |one: &'static str, many: &'static str| if all { many } else { one };
        if staged {
            let label = pick("Unstage Changes", "Unstage All Changes");
            let button = IconButton::new(codicon::REMOVE, label).salt(salt);
            if button.show(ui, bar.next(), &theme).clicked() {
                self.actions.push(Action::Unstage(paths));
            }
            return;
        }
        let label = pick("Stage Changes", "Stage All Changes");
        let button = IconButton::new(codicon::ADD, label).salt(salt);
        if button.show(ui, bar.next(), &theme).clicked() {
            self.actions.push(Action::Stage(paths.clone()));
        }
        let label = pick("Discard Changes", "Discard All Changes");
        let button = IconButton::new(codicon::DISCARD, label).salt(salt);
        if button.show(ui, bar.next(), &theme).clicked() {
            self.actions.push(Action::Discard(paths.clone()));
        }
        if let ([path], false) = (paths.as_slice(), all) {
            let button = IconButton::new(codicon::GO_TO_FILE, "Open File").salt(salt);
            if button.show(ui, bar.next(), &theme).clicked() {
                self.actions.push(Action::Open {
                    path: path.clone(),
                    preview: false,
                });
            }
        }
    }

    pub(super) fn commit(&mut self) {
        let Some(status) = &self.git else {
            return self.error("There is no Git repository in this folder.");
        };
        let message = self.scm.message.trim().to_owned();
        if message.is_empty() {
            return self.error("Please provide a commit message.");
        }
        let nothing_staged = status.staged.is_empty();
        if nothing_staged && status.unstaged.is_empty() {
            return self.notify("There are no changes to commit.");
        }
        let all: Vec<PathBuf> = status.unstaged.iter().map(|e| e.path.clone()).collect();
        self.git_job("commit", move |root| {
            // Like VS Code's smart commit: with nothing staged, commit everything.
            if nothing_staged {
                git::commit_all(root, &all, &message)
            } else {
                git::commit(root, &message)
            }
        });
    }

    /// Loads both sides of a change in the background.
    pub(super) fn open_diff(&mut self, path: &Path, staged: bool) {
        let Some(root) = self.git.as_ref().map(|g| g.root.clone()) else {
            return;
        };
        let path = path.to_path_buf();
        // Unsaved changes are part of the working tree side.
        let open = self
            .docs
            .values()
            .find(|d| d.path.as_ref() == Some(&path))
            .map(|d| d.buffer.rope().to_string());
        self.spawn(move || {
            let show = |rev: &str| git::show(&root, rev, &path).unwrap_or_default();
            let (old, new) = if staged {
                (show("HEAD"), show(""))
            } else {
                let disk = || match files::read(&path) {
                    Ok((files::Contents::Text(text), _)) => text,
                    _ => String::new(),
                };
                (show(""), open.unwrap_or_else(disk))
            };
            // As the editor holds them, with the same ends of lines on both sides.
            let plain = |text: &str| Buffer::from_text(text).rope().to_string();
            let (old, new) = (plain(&old), plain(&new));
            let rows = diff::side_by_side(&old, &new);
            Some(Message::Diff {
                path,
                staged,
                old,
                new,
                rows,
            })
        });
    }

    pub(super) fn show_diff(&mut self, diff: DiffView) {
        let (staged, diff) = (diff.staged, Box::new(diff));
        let group = &mut self.groups[self.active_group];
        let same = group.tabs.iter().position(|t| match &t.content {
            Content::Diff(d) => d.path == diff.path && d.staged == staged,
            _ => false,
        });
        match same {
            Some(i) => {
                group.tabs[i].content = Content::Diff(diff);
                group.tabs[i].view.minimap = None;
                group.activate(i);
            }
            None => self.add_tab(Content::Diff(diff), true),
        }
    }

    pub(super) fn confirm_discard(&mut self, paths: Vec<PathBuf>) {
        self.dialog = Some(Dialog::Discard(paths));
    }
}

fn open_entry(entry: &Entry, staged: bool) -> Action {
    if entry.state == FileState::Untracked {
        Action::Open {
            path: entry.path.clone(),
            preview: true,
        }
    } else {
        Action::OpenDiff {
            path: entry.path.clone(),
            staged,
        }
    }
}

fn entry_menu(entry: &Entry, staged: bool) -> Vec<super::menu::Row> {
    let path = entry.path.clone();
    let mut rows = vec![item("Open Changes", open_entry(entry, staged))];
    if entry.state != FileState::Deleted {
        rows.push(item(
            "Open File",
            Action::Open {
                path: path.clone(),
                preview: false,
            },
        ));
    }
    rows.push(None);
    if staged {
        rows.push(item("Unstage Changes", Action::Unstage(vec![path])));
    } else {
        rows.push(item("Stage Changes", Action::Stage(vec![path.clone()])));
        rows.push(item("Discard Changes", Action::Discard(vec![path])));
    }
    rows
}
