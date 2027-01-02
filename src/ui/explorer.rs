//! The file explorer in the side bar.

use std::path::{Path, PathBuf, is_separator};

use anyhow::{Context as _, Result, bail};
use egui::{Id, Key, Modifiers, Rect, Sense, Ui, WidgetType, pos2, vec2};

use super::app::{Action, App};
use super::commands::Cmd;
use super::draw::{self, IconButton, Input, Text, ToolbarRight};
use super::menu::{Menu, item};
use super::theme::Theme;
use super::{codicon, file_icons};
use crate::core::files::{self, Scan, Scanned, Tree};
use crate::core::git::FileState;
use crate::core::platform;

pub const ROW: f32 = 22.0;
const INDENT: f32 = 8.0;

#[derive(Clone, Debug)]
enum EditKind {
    NewFile(PathBuf),
    NewFolder(PathBuf),
    Rename(PathBuf),
}

/// A name being typed directly in the tree.
struct InlineEdit {
    kind: EditKind,
    text: String,
    focus: bool,
}

pub struct Explorer {
    pub width: f32,
    tree: Option<Tree>,
    pub selected: Option<PathBuf>,
    scroll: f32,
    reveal: bool,
    edit: Option<InlineEdit>,
    collapsed: bool,
}

/// What is drawn on one line of the tree.
enum Line {
    File(usize),
    Edit { depth: usize },
}

impl Explorer {
    pub fn new(width: Option<f32>) -> Self {
        Self {
            width: width.unwrap_or(260.0),
            tree: None,
            selected: None,
            scroll: 0.0,
            reveal: false,
            edit: None,
            collapsed: false,
        }
    }

    pub fn set_root(&mut self, root: Option<PathBuf>) {
        self.tree = root.map(Tree::new);
        self.selected = None;
        self.scroll = 0.0;
        self.edit = None;
    }

    /// The folders to read again on a worker thread.
    pub fn scan(&self) -> Option<Scan> {
        self.tree.as_ref().map(Tree::scan)
    }

    pub fn update(&mut self, scanned: Scanned) {
        if let Some(tree) = &mut self.tree {
            tree.update(scanned);
        }
    }

    pub fn refresh(&mut self) {
        if let Some(tree) = &mut self.tree {
            tree.refresh();
        }
    }

    pub fn collapse_all(&mut self) {
        if let Some(tree) = &mut self.tree {
            tree.collapse_all();
        }
    }

    pub fn reveal(&mut self, path: &Path) {
        if let Some(tree) = &mut self.tree
            && path.starts_with(tree.root())
        {
            tree.reveal(path);
            self.selected = Some(path.to_path_buf());
            self.reveal = true;
        }
    }

    /// Folder that new files go to: the selected folder, or the one of the selected file.
    pub fn target_dir(&self) -> Option<PathBuf> {
        let root = self.tree.as_ref()?.root().to_path_buf();
        Some(match &self.selected {
            Some(path) if path.is_dir() => path.clone(),
            Some(path) => path.parent().map_or(root, Path::to_path_buf),
            None => root,
        })
    }

    pub fn start_new(&mut self, dir: PathBuf, folder: bool) {
        if let Some(tree) = &mut self.tree
            && dir != tree.root()
        {
            tree.reveal(&dir);
            tree.set_expanded(&dir, true);
        }
        let kind = if folder {
            EditKind::NewFolder(dir)
        } else {
            EditKind::NewFile(dir)
        };
        self.start(kind, String::new());
    }

    pub fn start_rename(&mut self, path: PathBuf) {
        let name = files::file_name(&path);
        self.start(EditKind::Rename(path), name);
    }

    fn start(&mut self, kind: EditKind, text: String) {
        self.collapsed = false;
        self.edit = Some(InlineEdit {
            kind,
            text,
            focus: true,
        });
    }

    fn lines(&self) -> Vec<Line> {
        let Some(tree) = &self.tree else {
            return Vec::new();
        };
        let mut lines: Vec<Line> = (0..tree.rows().len()).map(Line::File).collect();
        match self.edit.as_ref().map(|e| &e.kind) {
            Some(EditKind::NewFile(dir) | EditKind::NewFolder(dir)) => {
                let parent = tree.rows().iter().position(|r| r.path == *dir);
                let depth = parent.map_or(0, |i| tree.rows()[i].depth + 1);
                lines.insert(parent.map_or(0, |i| i + 1), Line::Edit { depth });
            }
            Some(EditKind::Rename(path)) => {
                if let Some(i) = tree.rows().iter().position(|r| r.path == *path) {
                    lines[i] = Line::Edit {
                        depth: tree.rows()[i].depth,
                    };
                }
            }
            None => {}
        }
        lines
    }
}

/// Checks a typed name and returns the path it stands for.
fn resolve(kind: &EditKind, text: &str) -> Result<PathBuf> {
    let name = text.trim().trim_end_matches(is_separator);
    let dir = match kind {
        EditKind::NewFile(dir) | EditKind::NewFolder(dir) => dir.as_path(),
        EditKind::Rename(path) => path.parent().unwrap_or(path),
    };
    if name.is_empty() {
        bail!("A file or folder name must be provided.");
    }
    if !name.split(is_separator).all(platform::is_file_name) {
        bail!("The name {name} is not valid as a file or folder name.");
    }
    let path = dir.join(name);
    let unchanged = matches!(kind, EditKind::Rename(old) if *old == path);
    // Not `exists()`: a broken link also occupies the name.
    if !unchanged && path.symlink_metadata().is_ok() {
        bail!("A file or folder {name} already exists at this location.");
    }
    Ok(path)
}

fn create(kind: &EditKind, path: &Path) -> Result<()> {
    let context = || format!("could not create {}", path.display());
    match kind {
        EditKind::NewFolder(_) => std::fs::create_dir_all(path).with_context(context),
        EditKind::NewFile(_) => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).with_context(context)?;
            }
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map(drop)
                .with_context(context)
        }
        EditKind::Rename(old) => std::fs::rename(old, path)
            .with_context(|| format!("could not rename {}", old.display())),
    }
}

impl App {
    pub(super) fn git_color(
        &self,
        state: Option<FileState>,
        theme: &Theme,
    ) -> Option<egui::Color32> {
        Some(match state? {
            FileState::Ignored => theme.git_ignored,
            FileState::Added => theme.git_added,
            FileState::Untracked => theme.git_untracked,
            FileState::Renamed => theme.git_untracked,
            FileState::Modified => theme.git_modified,
            FileState::Deleted => theme.git_deleted,
            FileState::Conflict => theme.git_conflict,
        })
    }

    /// Git state of a path; everything below an ignored folder is ignored as well.
    pub(super) fn git_state(&self, path: &Path) -> Option<FileState> {
        self.git_states.get(path).copied().or_else(|| {
            path.ancestors()
                .any(|p| self.git_states.get(p) == Some(&FileState::Ignored))
                .then_some(FileState::Ignored)
        })
    }

    pub(super) fn show_explorer(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        let Some(root) = self.root.clone() else {
            return self.show_no_folder(ui, rect);
        };
        let header = rect.with_max_y(rect.top() + ROW);
        let response = ui.interact(header, Id::new("explorer-header"), Sense::click());
        draw::name(&response, WidgetType::CollapsingHeader, "Folder section");
        if response.clicked() {
            self.explorer.collapsed = !self.explorer.collapsed;
        }
        let chevron = if self.explorer.collapsed {
            codicon::CHEVRON_RIGHT
        } else {
            codicon::CHEVRON_DOWN
        };
        let hovered = ui.rect_contains_pointer(rect);
        let mut right = header.right() - 8.0;
        if hovered {
            let mut bar = ToolbarRight::new(header, 8.0);
            for (glyph, cmd, label) in [
                (
                    codicon::COLLAPSE_ALL,
                    Cmd::CollapseExplorer,
                    "Collapse Folders in Explorer",
                ),
                (codicon::REFRESH, Cmd::RefreshExplorer, "Refresh Explorer"),
                (codicon::NEW_FOLDER, Cmd::NewExplorerFolder, "New Folder..."),
                (codicon::NEW_FILE, Cmd::NewExplorerFile, "New File..."),
            ] {
                if IconButton::new(glyph, label)
                    .show(ui, bar.next(), &theme)
                    .clicked()
                {
                    self.actions.push(Action::Run(cmd));
                }
            }
            right = bar.left();
        }
        let painter = ui.painter();
        draw::icon(
            painter,
            pos2(header.left() + 12.0, header.center().y),
            chevron,
            16.0,
            theme.icon,
        );
        let title = Rect::from_min_max(
            pos2(header.left() + 22.0, header.top()),
            pos2(right, header.bottom()),
        );
        let name = files::file_name(&root).to_uppercase();
        Text::new(theme.side_fg)
            .size(11.0)
            .bold()
            .left(painter, title, &name);
        if self.explorer.collapsed {
            return;
        }
        let body = rect.with_min_y(header.bottom());
        self.show_tree(ui, body, &root);
    }

    fn show_no_folder(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        let x = rect.left() + 20.0;
        let text = Rect::from_min_size(pos2(x, rect.top() + 8.0), vec2(rect.width() - 40.0, 20.0));
        Text::new(theme.side_fg).left(ui.painter(), text, "You have not yet opened a folder.");
        let button = Rect::from_min_size(
            pos2(x, text.bottom() + 12.0),
            vec2(rect.width() - 40.0, 28.0),
        );
        if draw::button(ui, button, "Open Folder", true, &theme).clicked() {
            self.actions.push(Action::Run(Cmd::OpenFolder));
        }
    }

    fn show_tree(&mut self, ui: &mut Ui, rect: Rect, root: &Path) {
        let theme = self.theme.clone();
        let id = Self::explorer_id();
        // Behind the rows, so clicks on free space also focus the tree.
        let background = ui.interact(rect, id, Sense::click());
        draw::name(&background, WidgetType::Other, "Files Explorer");
        let pressed = ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(rect);
        if pressed && self.explorer.edit.is_none() {
            background.request_focus();
        }
        let focused = background.has_focus();
        if focused {
            let filter = egui::EventFilter {
                tab: false,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: false,
            };
            ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
            self.explorer_keys(ui, (rect.height() / ROW) as usize);
        }
        if background.clicked() {
            self.explorer.selected = None;
        }
        if background.double_clicked() {
            self.actions.push(Action::NewFileIn(root.to_path_buf()));
        }
        if background.secondary_clicked()
            && let Some(pos) = background.interact_pointer_pos()
        {
            self.menu = Some(Menu::at(
                pos,
                vec![
                    item("New File...", Action::NewFileIn(root.to_path_buf())),
                    item("New Folder...", Action::NewFolderIn(root.to_path_buf())),
                    None,
                    item(
                        "Open in Integrated Terminal",
                        Action::TerminalAt(root.to_path_buf()),
                    ),
                    item(
                        platform::REVEAL,
                        Action::RevealInManager(root.to_path_buf()),
                    ),
                    item(
                        "Find in Folder...",
                        Action::FindInFolder(root.to_path_buf()),
                    ),
                    None,
                    item("Copy Path", Action::CopyText(root.display().to_string())),
                ],
            ));
        }

        let lines = self.explorer.lines();
        let rows = self
            .explorer
            .tree
            .as_ref()
            .map_or_else(Vec::new, |t| t.rows().to_vec());
        let reveal = if std::mem::take(&mut self.explorer.reveal)
            || self.explorer.edit.as_ref().is_some_and(|e| e.focus)
        {
            lines.iter().position(|l| match l {
                Line::Edit { .. } => true,
                Line::File(i) => {
                    self.explorer.edit.is_none()
                        && self.explorer.selected.as_ref() == Some(&rows[*i].path)
                }
            })
        } else {
            None
        };
        // Rows that are already visible should not jump around.
        let reveal = reveal.filter(|i| {
            let top = *i as f32 * ROW - self.explorer.scroll;
            top < 0.0 || top + ROW > rect.height()
        });
        let list = draw::List {
            id: Id::new("explorer-list"),
            row_height: ROW,
            len: lines.len(),
        };
        let guides = ui.rect_contains_pointer(rect);
        let mut scroll = self.explorer.scroll;
        list.show(
            ui,
            rect,
            &mut scroll,
            reveal,
            &theme,
            |ui, i, row_rect| match lines[i] {
                Line::Edit { depth } => self.show_inline_edit(ui, row_rect, depth),
                Line::File(i) => {
                    let row = &rows[i];
                    let response =
                        ui.interact(row_rect, Id::new(("file", &row.path)), Sense::click());
                    draw::name(&response, WidgetType::Button, &row.name);
                    let selected = self.explorer.selected.as_ref() == Some(&row.path);
                    let painter = ui.painter();
                    if selected {
                        let bg = if focused {
                            theme.list_active_bg
                        } else {
                            theme.list_inactive_bg
                        };
                        draw::row(painter, row_rect, bg);
                        if focused {
                            draw::row_outline(painter, row_rect, theme.focus);
                        }
                    } else if response.hovered() {
                        draw::row(painter, row_rect, theme.list_hover);
                    }
                    let x = row_rect.left() + 12.0 + row.depth as f32 * INDENT;
                    let icons = &self.file_icons;
                    let has_arrows = !icons.hides_arrows();
                    // Without arrows, the icons take their place.
                    let x = if has_arrows { x } else { x - 14.0 };
                    if guides {
                        for level in 0..row.depth {
                            let gx = (row_rect.left() + 16.0 + level as f32 * INDENT).round();
                            let line =
                                Rect::from_min_size(pos2(gx, row_rect.top()), vec2(1.0, ROW));
                            draw::fill(painter, line, theme.tree_guide.gamma_multiply(0.6));
                        }
                    }
                    let state = self.git_state(&row.path);
                    let color = self
                        .problems
                        .color(&row.path, &theme)
                        .or(self.git_color(state, &theme));
                    let base = if selected && focused {
                        theme.list_active_fg
                    } else {
                        theme.side_fg
                    };
                    let y = row_rect.center().y;
                    if row.is_dir {
                        let glyph = if row.expanded {
                            codicon::CHEVRON_DOWN
                        } else {
                            codicon::CHEVRON_RIGHT
                        };
                        if has_arrows {
                            draw::icon(painter, pos2(x + 2.0, y), glyph, 16.0, base);
                        }
                        let icon = file_icons::around(pos2(x + 18.0, y));
                        icons.folder(painter, icon, &row.path, row.expanded, theme.dark);
                    } else {
                        let icon = file_icons::around(pos2(x + 18.0, y));
                        icons.file(painter, icon, &row.path, theme.dark);
                    }
                    let has_icon = if row.is_dir {
                        icons.has_folders()
                    } else {
                        icons.shows()
                    };
                    let text_x = if has_icon { x + 30.0 } else { x + 12.0 };
                    let area = Rect::from_min_max(
                        pos2(text_x, row_rect.top()),
                        pos2(row_rect.right() - 26.0, row_rect.bottom()),
                    );
                    let fg = color.unwrap_or(base);
                    Text::new(fg).left(painter, area, &row.name);
                    let mark =
                        Rect::from_center_size(pos2(row_rect.right() - 17.0, y), vec2(20.0, ROW));
                    match state {
                        Some(FileState::Ignored) | None => {}
                        Some(_) if row.is_dir => {
                            painter.circle_filled(mark.center(), 3.0, fg.gamma_multiply(0.7));
                        }
                        Some(state) => {
                            Text::new(fg)
                                .size(11.0)
                                .center(painter, mark, state.letter());
                        }
                    }
                    let response = response.on_hover_text(files::tildify(&row.path));
                    if response.clicked() || response.secondary_clicked() {
                        self.explorer.selected = Some(row.path.clone());
                    }
                    if response.double_clicked() && !row.is_dir {
                        self.actions.push(Action::Open {
                            path: row.path.clone(),
                            preview: false,
                        });
                    } else if response.clicked() {
                        if row.is_dir {
                            if let Some(tree) = &mut self.explorer.tree {
                                tree.set_expanded(&row.path, !row.expanded);
                            }
                        } else {
                            self.actions.push(Action::Open {
                                path: row.path.clone(),
                                preview: true,
                            });
                        }
                    }
                    if response.middle_clicked() && !row.is_dir {
                        self.actions.push(Action::Open {
                            path: row.path.clone(),
                            preview: false,
                        });
                    }
                    if response.secondary_clicked()
                        && let Some(pos) = response.interact_pointer_pos()
                    {
                        self.menu = Some(Menu::at(pos, self.file_menu(&row.path, row.is_dir)));
                    }
                }
            },
        );
        self.explorer.scroll = scroll;
    }

    fn file_menu(&self, path: &Path, is_dir: bool) -> Vec<super::menu::Row> {
        let owned = path.to_path_buf();
        let folder = if is_dir {
            owned.clone()
        } else {
            path.parent().unwrap_or(path).to_path_buf()
        };
        let relative = self
            .root
            .as_ref()
            .and_then(|r| path.strip_prefix(r).ok())
            .unwrap_or(path);
        let mut rows = if is_dir {
            vec![
                item("New File...", Action::NewFileIn(owned.clone())),
                item("New Folder...", Action::NewFolderIn(owned.clone())),
                None,
                item("Find in Folder...", Action::FindInFolder(owned.clone())),
            ]
        } else {
            vec![
                item(
                    "Open",
                    Action::Open {
                        path: owned.clone(),
                        preview: false,
                    },
                ),
                item("Open to the Side", Action::OpenToSide(owned.clone())),
            ]
        };
        if !is_dir && self.can_run(crate::core::lang::detect(Some(path), "")) {
            rows.push(item("Run Code", Action::RunFile(owned.clone())));
        }
        rows.extend([
            item(platform::REVEAL, Action::RevealInManager(folder.clone())),
            item("Open in Integrated Terminal", Action::TerminalAt(folder)),
            None,
            item("Copy Path", Action::CopyText(path.display().to_string())),
            item(
                "Copy Relative Path",
                Action::CopyText(relative.display().to_string()),
            ),
            None,
            item("Rename...", Action::Rename(owned.clone())),
            item("Delete", Action::Delete(owned)),
        ]);
        rows
    }

    fn explorer_keys(&mut self, ui: &Ui, page: usize) {
        let Some(tree) = &mut self.explorer.tree else {
            return;
        };
        let rows = tree.rows();
        let current = self
            .explorer
            .selected
            .as_ref()
            .and_then(|s| rows.iter().position(|r| r.path == *s));
        let mut index = current.unwrap_or(0);
        if draw::list_keys(ui, &mut index, rows.len(), page, false) {
            self.explorer.selected = rows.get(index).map(|r| r.path.clone());
            self.explorer.reveal = true;
            return;
        }
        let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let Some(row) = current.and_then(|i| rows.get(i)).cloned() else {
            return;
        };
        if pressed(Key::ArrowRight) && row.is_dir {
            if !row.expanded {
                tree.set_expanded(&row.path, true);
            } else if let Some(child) = rows.get(index + 1).filter(|r| r.depth > row.depth) {
                self.explorer.selected = Some(child.path.clone());
            }
            self.explorer.reveal = true;
        } else if pressed(Key::ArrowLeft) {
            if row.expanded {
                tree.set_expanded(&row.path, false);
            } else if let Some(parent) = row.path.parent().filter(|p| *p != tree.root()) {
                self.explorer.selected = Some(parent.to_path_buf());
            }
            self.explorer.reveal = true;
        } else if pressed(Key::Enter) || pressed(Key::Space) {
            if row.is_dir {
                tree.set_expanded(&row.path, !row.expanded);
            } else {
                self.actions.push(Action::Open {
                    path: row.path,
                    preview: false,
                });
            }
        } else if pressed(Key::F2) {
            self.explorer.start_rename(row.path);
        } else if pressed(Key::Delete) {
            self.actions.push(Action::Delete(row.path));
        }
    }

    fn show_inline_edit(&mut self, ui: &mut Ui, row: Rect, depth: usize) {
        let theme = self.theme.clone();
        let Some(mut edit) = self.explorer.edit.take() else {
            return;
        };
        let x = row.left() + 12.0 + depth as f32 * INDENT;
        let folder = match &edit.kind {
            EditKind::NewFolder(_) => true,
            EditKind::NewFile(_) => false,
            EditKind::Rename(path) => path.is_dir(),
        };
        if folder {
            let center = pos2(x + 2.0, row.center().y);
            draw::icon(
                ui.painter(),
                center,
                codicon::CHEVRON_RIGHT,
                16.0,
                theme.icon,
            );
        } else {
            let icon = file_icons::around(pos2(x + 18.0, row.center().y));
            self.file_icons
                .file(ui.painter(), icon, Path::new(&edit.text), theme.dark);
        }
        let problem = resolve(&edit.kind, &edit.text).err();
        let show_problem = problem.as_ref().filter(|_| !edit.text.trim().is_empty());
        let input = Rect::from_min_max(
            pos2(if folder { x + 12.0 } else { x + 28.0 }, row.top()),
            pos2(row.right() - 6.0, row.bottom()),
        );
        let id = Id::new("explorer-edit");
        let response = Input::new(id, "").error(show_problem.is_some()).show(
            ui,
            input,
            &mut edit.text,
            &theme,
        );
        if let Some(problem) = show_problem {
            let galley = Text::new(theme.foreground).size(12.0).layout(
                ui.painter(),
                &problem.to_string(),
                input.width() - 12.0,
            );
            let below = Rect::from_min_size(input.left_bottom(), vec2(input.width(), 24.0));
            let painter = ui
                .ctx()
                .layer_painter(egui::LayerId::new(egui::Order::Foreground, id));
            painter.rect_filled(below, 0.0, theme.widget_bg);
            draw::outline(&painter, below, 0.0, theme.error);
            let inner = below.shrink2(vec2(6.0, 0.0));
            draw::paint_galley(
                &painter,
                inner,
                egui::Align2::LEFT_CENTER,
                galley,
                theme.foreground,
            );
        }
        if std::mem::take(&mut edit.focus) {
            response.request_focus();
            // Select the name without its extension.
            let stem = Path::new(&edit.text)
                .file_stem()
                .map_or(0, |s| s.to_string_lossy().chars().count());
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let range = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(stem),
            );
            state.cursor.set_char_range(Some(range));
            egui::TextEdit::store_state(ui.ctx(), id, state);
            self.explorer.edit = Some(edit);
            return;
        }
        if !response.lost_focus() {
            self.explorer.edit = Some(edit);
            return;
        }
        let escaped = ui.input(|i| i.key_pressed(Key::Escape));
        if escaped || problem.is_some() {
            return;
        }
        match resolve(&edit.kind, &edit.text) {
            Ok(path) => self.finish_edit(&edit.kind, path),
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    fn finish_edit(&mut self, kind: &EditKind, path: PathBuf) {
        if matches!(kind, EditKind::Rename(old) if *old == path) {
            return;
        }
        if let Err(e) = create(kind, &path) {
            return self.error(format!("{e:#}"));
        }
        match kind {
            EditKind::NewFile(_) => self.actions.push(Action::Open {
                path: path.clone(),
                preview: false,
            }),
            EditKind::NewFolder(_) => {}
            EditKind::Rename(old) => {
                for doc in self.docs.values_mut() {
                    if let Some(rest) = doc.path.as_ref().and_then(|p| p.strip_prefix(old).ok()) {
                        let new = if rest.as_os_str().is_empty() {
                            path.clone()
                        } else {
                            path.join(rest)
                        };
                        doc.set_path(new);
                    }
                }
            }
        }
        self.explorer.refresh();
        self.explorer.reveal(&path);
        self.refresh_index();
        self.refresh_git();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("a.txt"), "")?;
        let new = EditKind::NewFile(root.clone());
        assert!(resolve(&new, " ").is_err());
        assert!(resolve(&new, "a.txt").is_err());
        assert!(resolve(&new, "../x").is_err());
        assert!(resolve(&new, "/x").is_err());
        assert_eq!(resolve(&new, "b/c.txt")?, root.join("b/c.txt"));
        let rename = EditKind::Rename(root.join("a.txt"));
        assert_eq!(resolve(&rename, "a.txt")?, root.join("a.txt"));
        create(&new, &root.join("b/c.txt"))?;
        create(&rename, &root.join("z.txt"))?;
        assert!(root.join("b/c.txt").exists() && root.join("z.txt").exists());
        assert!(
            create(&new, &root.join("z.txt")).is_err(),
            "never truncates a file"
        );
        Ok(())
    }
}
