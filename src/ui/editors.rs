//! The editor area: groups, tabs, breadcrumbs, the diff viewer and the welcome page.

use std::path::{Path, is_separator};

use egui::emath::GuiRounding as _;
use egui::{
    Align2, Color32, Id, Mesh, PointerButton, Rect, Sense, Ui, Vec2, WidgetType, pos2, vec2,
};

use super::app::{Action, App, divider};
use super::commands::Cmd;
use super::document::{Content, DiffView, MinimapKey, Tab, View};
use super::draw::{self, IconButton, Scrollbar, Text, ToolbarRight};
use super::editor_view::{self, EditorCx, EditorEvent, MINIMAP, MINIMAP_LINE, Minimap};
use super::grid::{Line, Metrics, Style};
use super::menu::{Menu, item};
use super::preview::previewed;
use super::theme::Theme;
use super::{codicon, file_icons};
use crate::core::diff::Row;
use crate::core::files;
use crate::core::platform;
use crate::core::wrap::Rows;

const TABS: f32 = 35.0;
const CRUMBS: f32 = 22.0;

/// What a tab header shows; collected first so that drawing does not borrow the group.
struct Header {
    id: u64,
    title: String,
    path: Option<std::path::PathBuf>,
    dirty: bool,
    preview: bool,
    deleted: bool,
    color: Option<Color32>,
}

impl App {
    pub(super) fn show_editors(&mut self, ui: &mut Ui, rect: Rect) {
        self.update_find();
        let theme = self.theme.clone();
        let total: f32 = self.group_weights.iter().sum();
        let mut left = rect.left();
        let mut edges = Vec::new();
        for index in 0..self.groups.len() {
            let width = rect.width() * self.group_weights[index] / total;
            let right = if index + 1 == self.groups.len() {
                rect.right()
            } else {
                (left + width).round()
            };
            let part = Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom()));
            let pressed = ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(part);
            if pressed && self.active_group != index {
                self.active_group = index;
                self.focus_editor();
            }
            draw::region(ui, part, &format!("group-{index}"), |ui| {
                self.show_group(ui, part, index)
            });
            if index > 0 {
                draw::border_left(ui.painter(), part, theme.group_border);
                edges.push(left);
            }
            left = right;
        }
        for (i, x) in edges.into_iter().enumerate() {
            let line = Rect::from_center_size(pos2(x, rect.center().y), vec2(5.0, rect.height()));
            if let Some(pos) = divider(ui, &format!("group-divider-{i}"), line, true, &theme) {
                let by = (pos.x - x) / rect.width() * total;
                let min = 150.0 / rect.width() * total;
                let by = by
                    .max(min - self.group_weights[i])
                    .min(self.group_weights[i + 1] - min);
                if self.group_weights[i] + by >= min && self.group_weights[i + 1] - by >= min {
                    self.group_weights[i] += by;
                    self.group_weights[i + 1] -= by;
                }
            }
        }
    }

    fn header(&self, tab: &Tab) -> Header {
        let (title, dirty) = self.tab_title(tab);
        let doc = tab.doc().and_then(|id| self.docs.get(&id));
        let path = match &tab.content {
            Content::Text(_) => doc.map(|d| {
                d.path.clone().unwrap_or_else(|| {
                    let ext = d.lang.extensions.first().copied().unwrap_or("txt");
                    format!("x.{ext}").into()
                })
            }),
            Content::Diff(diff) => Some(diff.path.clone()),
            Content::Preview(preview) => {
                let doc = self.docs.get(&preview.doc);
                doc.and_then(|d| d.path.clone())
            }
            Content::Welcome | Content::Extension(_) => None,
        };
        let on_disk = doc.and_then(|d| d.path.as_ref());
        let state = on_disk.and_then(|p| self.git_state(p));
        let problem = on_disk.and_then(|p| self.problems.color(p, &self.theme));
        Header {
            id: tab.id,
            title,
            dirty,
            preview: tab.preview,
            deleted: doc.is_some_and(|d| d.deleted),
            color: problem.or(self.git_color(state, &self.theme)),
            path,
        }
    }

    fn show_group(&mut self, ui: &mut Ui, rect: Rect, index: usize) {
        let theme = self.theme.clone();
        draw::fill(ui.painter(), rect, theme.editor_bg);
        if self.groups[index].tabs.is_empty() {
            self.show_watermark(ui, rect);
            return;
        }
        let tabs = rect.with_max_y(rect.top() + TABS);
        self.show_tabs(ui, tabs, index);
        let mut body = rect.with_min_y(tabs.bottom());

        let active_group = self.active_group == index;
        let Some(tab) = self.groups[index].active_tab_mut() else {
            return;
        };
        match &mut tab.content {
            Content::Welcome => return self.show_welcome(ui, body),
            Content::Extension(id) => {
                let (tab, id) = (tab.id, id.clone());
                return self.show_extension_page(ui, body, tab, &id);
            }
            Content::Preview(preview) => {
                let (tab, mut preview) = (tab.id, std::mem::take(&mut **preview));
                self.show_preview(ui, body, tab, &mut preview);
                let tab = self.groups[index].active_tab_mut();
                if let Some(Content::Preview(place)) = tab.map(|t| &mut t.content) {
                    **place = preview;
                }
                return;
            }
            Content::Diff(diff) => {
                let id = Self::editor_id(tab.id);
                return show_diff(
                    ui,
                    body,
                    id,
                    diff,
                    &mut tab.view,
                    &self.editor_metrics,
                    self.settings.minimap,
                    &theme,
                );
            }
            Content::Text(_) => {}
        }
        let Some(doc) = tab.doc().and_then(|id| self.docs.get(&id)) else {
            return;
        };
        let (path, title, binary, deleted) = (
            doc.path.clone(),
            doc.title().to_owned(),
            doc.binary,
            doc.deleted,
        );
        if path.is_some() {
            let crumbs = body.with_max_y(body.top() + CRUMBS);
            body.min.y = crumbs.bottom();
            self.show_breadcrumbs(ui, crumbs, path.as_deref(), &title);
        }
        if deleted {
            let bar = body.with_max_y(body.top() + 26.0);
            body.min.y = bar.bottom();
            draw::fill(ui.painter(), bar, theme.widget_bg);
            let inner = bar.shrink2(vec2(16.0, 0.0));
            let text = "This file was deleted from disk. Save to write it again.";
            Text::new(theme.warning).left(ui.painter(), inner, text);
        }
        if binary {
            let text = "The file is not displayed in the text editor because it is either binary or \
                        uses an unsupported text encoding.";
            let mut job = egui::text::LayoutJob::default();
            job.append(text, 0.0, Text::new(theme.foreground).format());
            job.wrap.max_width = 420.0_f32.min(body.width() - 40.0);
            job.halign = egui::Align::Center;
            let galley = ui.painter().layout_job(job);
            let top = body.center() - vec2(0.0, galley.size().y / 2.0);
            draw::icon(
                ui.painter(),
                top - vec2(0.0, 40.0),
                codicon::WARNING,
                40.0,
                theme.warning,
            );
            ui.painter().galley(top, galley, theme.foreground);
            return;
        }
        self.show_text_editor(ui, body, index, active_group);
    }

    fn show_text_editor(&mut self, ui: &mut Ui, rect: Rect, index: usize, active_group: bool) {
        let theme = self.theme.clone();
        let doc = self.groups[index].active_tab().and_then(Tab::doc);
        if let Some(lang) = doc.and_then(|id| self.docs.get(&id)).map(|d| d.lang.id) {
            // Read ahead, so that they are there when the first suggestions open.
            self.snippets_for(lang);
        }
        let (triggers, call_triggers) = doc
            .map(|id| self.languages.triggers(id))
            .unwrap_or_default();
        let popup = active_group && self.has_popup();
        let Some(tab) = self.groups[index].active_tab_mut() else {
            return;
        };
        let Some(doc) = tab.doc().and_then(|id| self.docs.get_mut(&id)) else {
            return;
        };
        let link = self.languages.link.as_ref().filter(|l| l.doc == doc.id);
        let mut cx = EditorCx {
            theme: &theme,
            settings: &self.settings,
            metrics: &self.editor_metrics,
            id: Self::editor_id(tab.id),
            find_matches: self.find.matches_for(doc.id),
            find_current: self.find.current.filter(|_| active_group),
            clipboard: &mut self.clipboard,
            root: self.root.as_deref(),
            triggers: &triggers,
            call_triggers: &call_triggers,
            problems: self.problems.of(doc),
            link: link.map(|l| l.range.clone()),
            popup,
            finding: active_group && self.find.open,
        };
        let events = draw::region(ui, rect, "text", |ui| {
            editor_view::show(ui, rect, doc, &mut tab.view, &mut cx)
        });
        let (mut suggest, mut choices, mut edited) = (None, false, false);
        let (mut accepted, mut call, mut follow, mut dismiss) = (None, None, false, false);
        let mut close_find = false;
        for event in events {
            match event {
                EditorEvent::Edited => {
                    tab.preview = false;
                    edited = true;
                }
                EditorEvent::Suggest(trigger) => suggest = Some(trigger),
                EditorEvent::Choices => choices = true,
                EditorEvent::Accepted(item) => accepted = Some(item),
                EditorEvent::Call(c) => call = Some(c),
                EditorEvent::Follow => follow = true,
                EditorEvent::Dismiss => dismiss = true,
                EditorEvent::CloseFind => close_find = true,
                EditorEvent::ContextMenu(pos) => {
                    let run = |label: &str, cmd: Cmd| item(label, Action::Run(cmd));
                    self.menu = Some(Menu::at(
                        pos,
                        vec![
                            run("Go to Definition", Cmd::GotoDefinition),
                            run("Go to References", Cmd::GotoReferences),
                            run("Rename Symbol", Cmd::RenameSymbol),
                            run("Format Document", Cmd::Format),
                            None,
                            run("Cut", Cmd::Cut),
                            run("Copy", Cmd::Copy),
                            run("Paste", Cmd::Paste),
                            None,
                            run("Select All Occurrences", Cmd::AllOccurrences),
                            run("Toggle Line Comment", Cmd::ToggleComment),
                            None,
                            run("Run Code", Cmd::RunCode),
                            run("Run Selected Text In Terminal", Cmd::RunSelection),
                            run("Command Palette...", Cmd::CommandPalette),
                        ],
                    ));
                }
            }
        }
        if let Some(trigger) = suggest.filter(|_| active_group) {
            self.open_suggestions(trigger);
        }
        if choices && active_group {
            self.open_choices();
        }
        if dismiss {
            self.dismiss_popups();
        }
        if active_group {
            if let Some(accepted) = accepted {
                self.suggestion_accepted(accepted);
            } else if edited {
                self.refine_completions();
            }
            if let Some(c) = call.filter(|_| self.settings.parameter_hints) {
                self.ask_call(Some(c));
            }
        }
        if follow {
            self.follow_link();
        }
        if close_find {
            self.close_find();
        }
        if active_group && self.find.open {
            self.show_find(ui, rect);
        }
    }

    // ----- tabs ---------------------------------------------------------------------------------

    fn show_tabs(&mut self, ui: &mut Ui, rect: Rect, index: usize) {
        let theme = self.theme.clone();
        let painter = ui.painter().clone();
        draw::fill(&painter, rect, theme.tabs_bg);
        draw::border_bottom(&painter, rect, theme.tabs_border);

        let mut bar = ToolbarRight::new(rect, 8.0);
        let more = bar.next();
        if IconButton::new(codicon::ELLIPSIS, "More Actions...")
            .salt(index)
            .show(ui, more, &theme)
            .clicked()
        {
            let run = |label: &str, cmd: Cmd| item(label, Action::Run(cmd));
            let rows = vec![
                run("Close Others", Cmd::CloseOthers),
                run("Close Saved", Cmd::CloseSaved),
                run("Close All", Cmd::CloseAll),
                None,
                run("Split Right", Cmd::SplitEditor),
            ];
            let menu = Menu::at(more.right_bottom() + vec2(0.0, 4.0), rows);
            self.menu = Some(menu.aligned(Align2::RIGHT_TOP));
        }
        let split =
            IconButton::new(codicon::SPLIT_HORIZONTAL, "Split Editor Right (Ctrl+\\)").salt(index);
        if split.show(ui, bar.next(), &theme).clicked() {
            self.active_group = index;
            self.actions.push(Action::Run(Cmd::SplitEditor));
        }

        let tab = self.groups[index].active_tab();
        let doc = tab.and_then(Tab::doc).and_then(|id| self.docs.get(&id));
        let preview = if tab.is_some_and(|t| previewed(t).is_some()) {
            Some((codicon::GO_TO_FILE, "Show Source", Cmd::ShowSource))
        } else if doc.is_some_and(|d| d.lang.id == "markdown" && !d.binary) {
            let label = "Open Preview to the Side (Ctrl+K V)";
            Some((codicon::OPEN_PREVIEW, label, Cmd::OpenPreviewAside))
        } else {
            None
        };
        if let Some((glyph, label, cmd)) = preview {
            let button = IconButton::new(glyph, label).salt(index);
            if button.show(ui, bar.next(), &theme).clicked() {
                self.active_group = index;
                self.actions.push(Action::Run(cmd));
            }
        }

        let runnable = self.groups[index]
            .active_tab()
            .and_then(Tab::doc)
            .and_then(|id| self.docs.get(&id))
            .is_some_and(|d| !d.binary && self.can_run(d.lang));
        if runnable {
            for (glyph, label, cmd, color, shown) in [
                (
                    codicon::PLAY,
                    "Run Code (Ctrl+Alt+N)",
                    Cmd::RunCode,
                    theme.icon,
                    true,
                ),
                (
                    codicon::DEBUG_STOP,
                    "Stop (Ctrl+Alt+M)",
                    Cmd::StopCode,
                    theme.error,
                    self.is_running(),
                ),
            ] {
                if !shown {
                    continue;
                }
                let button = IconButton::new(glyph, label).color(color).salt(index);
                if button.show(ui, bar.next(), &theme).clicked() {
                    self.active_group = index;
                    self.actions.push(Action::Run(cmd));
                }
            }
        }

        let strip = rect.with_max_x(bar.left() - 4.0);
        let group = &self.groups[index];
        let active = group.active;
        let headers: Vec<Header> = group.tabs.iter().map(|t| self.header(t)).collect();
        let widths: Vec<f32> = headers
            .iter()
            .map(|h| {
                let text = Text::new(theme.tab_active_fg).italics(h.preview);
                let icon = if h.path.is_some() { 22.0 } else { 0.0 };
                (text.width(&painter, &h.title) + icon + 46.0).max(80.0)
            })
            .collect();
        let content: f32 = widths.iter().sum();
        let group = &mut self.groups[index];
        let wheel = draw::wheel(ui, strip);
        group.tab_scroll -= wheel.x + wheel.y;
        if std::mem::take(&mut group.reveal_tab) {
            let start: f32 = widths[..active].iter().sum();
            let end = start + widths[active];
            group.tab_scroll = group
                .tab_scroll
                .clamp((end - strip.width()).min(start), start);
        }
        group.tab_scroll = group
            .tab_scroll
            .clamp(0.0, (content - strip.width()).max(0.0));
        let mut x = strip.left() - group.tab_scroll;
        let mut moved = None;

        draw::region(ui, strip, "tabs", |ui| {
            for (i, (header, width)) in headers.iter().zip(&widths).enumerate() {
                let r = Rect::from_min_size(pos2(x.round(), rect.top()), vec2(*width, TABS));
                x += width;
                if r.right() < strip.left() || r.left() > strip.right() {
                    continue;
                }
                let response = self.show_tab(ui, r, index, i == active, header);
                if response.dragged_by(PointerButton::Primary)
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    // Trade places once the pointer passes the middle of a neighbour.
                    if i > 0 && pos.x < r.left() - widths[i - 1] / 2.0 {
                        moved = Some((i, i - 1));
                    } else if i + 1 < headers.len() && pos.x > r.right() + widths[i + 1] / 2.0 {
                        moved = Some((i, i + 1));
                    }
                }
            }
        });
        if let Some((from, to)) = moved {
            let group = &mut self.groups[index];
            group.tabs.swap(from, to);
            group.activate(to);
        }
        let rest = Rect::from_min_max(
            pos2(x.max(strip.left()).min(strip.right()), rect.top()),
            strip.right_bottom(),
        );
        if rest.width() > 1.0 {
            let response = ui.interact(rest, Id::new(("tab-space", index)), Sense::click());
            if response.double_clicked() {
                self.active_group = index;
                self.actions.push(Action::Run(Cmd::NewFile));
            }
        }
        if content > strip.width() && ui.rect_contains_pointer(strip) {
            let bar = Scrollbar {
                vertical: false,
                content,
                viewport: strip.width(),
            };
            let track = strip.with_min_y(strip.bottom() - 3.0);
            let id = Id::new(("tab-scroll", index));
            bar.show(ui, id, track, &mut self.groups[index].tab_scroll, &theme);
        }
    }

    fn show_tab(
        &mut self,
        ui: &Ui,
        rect: Rect,
        group: usize,
        active: bool,
        header: &Header,
    ) -> egui::Response {
        let theme = self.theme.clone();
        let focused = self.active_group == group;
        let id = Id::new(("tab", header.id));
        let response = ui.interact(rect, id, Sense::click_and_drag());
        draw::name(&response, WidgetType::Button, &header.title);
        let hovered = ui.rect_contains_pointer(rect);
        let painter = ui.painter();
        // Of several groups, only the one in use has a bright tab.
        let lit = active && focused;
        let strip = theme.editor_bg.blend(theme.tabs_bg);
        let bg = match (active, hovered) {
            (true, _) if focused => theme.tile(strip),
            (true, _) => strip.lerp_to_gamma(theme.tile(strip), 0.5),
            (false, true) => theme.tab_hover_bg,
            (false, false) => Color32::TRANSPARENT,
        };
        painter.rect_filled(rect.shrink2(vec2(2.0, 4.0)), 6.0, bg);
        let mut x = rect.left() + 10.0;
        if let Some(path) = header.path.as_ref().filter(|_| self.file_icons.shows()) {
            let icon = file_icons::around(pos2(x + 8.0, rect.center().y));
            self.file_icons.file(painter, icon, path, theme.dark);
            x += 22.0;
        }
        let fg = header.color.unwrap_or(if lit {
            theme.tab_active_fg
        } else {
            theme.tab_inactive_fg
        });
        let fg = if lit || header.color.is_none() {
            fg
        } else {
            fg.gamma_multiply(0.8)
        };
        let area = Rect::from_min_max(
            pos2(x, rect.top()),
            pos2(rect.right() - 28.0, rect.bottom()),
        );
        Text::new(fg)
            .italics(header.preview)
            .strike(header.deleted)
            .left(painter, area, &header.title);

        let close = Rect::from_center_size(
            pos2(rect.right() - 16.0, rect.center().y),
            Vec2::splat(20.0),
        );
        let over_close = ui.rect_contains_pointer(close);
        let mut close_clicked = false;
        if header.dirty && !over_close {
            painter.circle_filled(close.center(), 4.0, fg);
        } else if active || hovered {
            let button = IconButton::new(codicon::CLOSE, "Close (Ctrl+W)").salt(header.id as usize);
            close_clicked = button.show(ui, close, &theme).clicked();
        }
        let tab = header.id;
        if close_clicked || response.middle_clicked() {
            self.actions.push(Action::CloseTab(tab));
        } else if response.double_clicked() {
            self.actions.push(Action::PinTab { group, tab });
        } else if ui.input(|i| i.pointer.primary_pressed())
            && response.contains_pointer()
            && let Some(index) = self.groups[group].tabs.iter().position(|t| t.id == tab)
        {
            self.actions.push(Action::ActivateTab { group, index });
        }
        if response.secondary_clicked()
            && let Some(pos) = response.interact_pointer_pos()
        {
            let mut rows = vec![
                item("Close", Action::CloseTab(tab)),
                item("Close Others", Action::CloseOthers { group, tab }),
                item("Close to the Right", Action::CloseRight { group, tab }),
                None,
            ];
            if header.preview {
                rows.push(item("Keep Open", Action::PinTab { group, tab }));
            }
            if let Some(path) = header.path.as_ref().filter(|p| p.is_absolute()) {
                let folder = path.parent().unwrap_or(path).to_path_buf();
                rows.extend([
                    item("Copy Path", Action::CopyText(path.display().to_string())),
                    item(platform::REVEAL, Action::RevealInManager(folder)),
                    item("Open to the Side", Action::OpenToSide(path.clone())),
                ]);
            }
            self.menu = Some(Menu::at(pos, rows));
        }
        response
    }

    fn show_breadcrumbs(&mut self, ui: &Ui, rect: Rect, path: Option<&Path>, title: &str) {
        let theme = self.theme.clone();
        let painter = ui.painter_at(rect);
        let relative = path.and_then(|p| match &self.root {
            Some(root) => p.strip_prefix(root).ok(),
            None => None,
        });
        let shown = relative
            .map(Path::to_path_buf)
            .or_else(|| path.map(Path::to_path_buf));
        let mut parts: Vec<String> = shown
            .iter()
            .flat_map(|p| p.components())
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .filter(|c| !c.starts_with(is_separator))
            .collect();
        if parts.is_empty() {
            parts.push(title.to_owned());
        }
        let last = parts.len() - 1;
        let mut x = rect.left() + 16.0;
        for (i, part) in parts.iter().enumerate() {
            if i == last && self.file_icons.shows() {
                let icon = file_icons::around(pos2(x + 7.0, rect.center().y));
                let file = path.unwrap_or(Path::new(part));
                self.file_icons.file(&painter, icon, file, theme.dark);
                x += 18.0;
            }
            let area = Rect::from_min_max(pos2(x, rect.top()), rect.max);
            let used = Text::new(theme.breadcrumb).left(&painter, area, part);
            x = used.right();
            if i < last {
                let center = pos2(x + 9.0, rect.center().y);
                draw::icon(
                    &painter,
                    center,
                    codicon::CHEVRON_RIGHT,
                    14.0,
                    theme.breadcrumb,
                );
                x += 18.0;
            }
        }
        let area = rect.with_max_x(x.min(rect.right()));
        let response = ui.interact(area, ui.id().with("breadcrumbs"), Sense::click());
        draw::name(&response, WidgetType::Button, "Breadcrumbs");
        if response.clicked() {
            self.actions.push(Action::Run(Cmd::RevealFile));
        }
    }

    // ----- empty states -------------------------------------------------------------------------

    fn show_watermark(&mut self, ui: &Ui, rect: Rect) {
        let theme = &self.theme;
        let painter = ui.painter();
        let center = rect.center();
        let color = theme.editor_bg.lerp_to_gamma(theme.foreground, 0.12);
        paint_mark(painter, center - vec2(0.0, 90.0), 170.0, color);
        let rows = [
            ("Show All Commands", Cmd::CommandPalette),
            ("Go to File", Cmd::QuickOpen),
            ("Find in Files", Cmd::FindInFiles),
            ("Toggle Terminal", Cmd::ToggleTerminal),
            ("Open Settings", Cmd::OpenSettings),
        ];
        for (i, (label, cmd)) in rows.into_iter().enumerate() {
            let y = center.y + 40.0 + i as f32 * 28.0;
            let left = Rect::from_min_max(pos2(rect.left(), y), pos2(center.x - 8.0, y + 20.0));
            Text::new(theme.description).right(painter, left, label);
            let keys = Rect::from_min_max(pos2(center.x + 8.0, y), pos2(rect.right(), y + 20.0));
            Text::new(theme.foreground).left(painter, keys, &self.keymap.label(cmd));
        }
        let response = ui.interact(rect, ui.id().with("watermark"), Sense::click());
        if response.double_clicked() {
            self.actions.push(Action::Run(Cmd::NewFile));
        }
    }

    fn show_welcome(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        let width = 760.0_f32.min(rect.width() - 60.0);
        let left = rect.center().x - width / 2.0;
        let mut y = rect.top() + (rect.height() * 0.12).clamp(20.0, 90.0);
        let painter = ui.painter().clone();
        paint_logo(&painter, pos2(left + 36.0, y + 36.0), 72.0);
        let title = Rect::from_min_size(pos2(left + 92.0, y + 5.0), vec2(width, 36.0));
        Text::new(theme.foreground)
            .size(32.0)
            .left(&painter, title, "Delta");
        let subtitle = Rect::from_min_size(pos2(left + 92.0, y + 42.0), vec2(width, 24.0));
        Text::new(theme.description).size(16.0).left(
            &painter,
            subtitle,
            "Editing evolved, natively",
        );
        y += 108.0;

        let heading = Text::new(theme.foreground).size(18.0);
        let line = |y: f32| Rect::from_min_size(pos2(left, y), vec2(width / 2.0 - 20.0, 24.0));
        heading.left(&painter, line(y), "Start");
        let mut row = y + 32.0;
        for (glyph, label, cmd) in [
            (codicon::NEW_FILE, "New File...", Cmd::NewFile),
            (codicon::GO_TO_FILE, "Open File...", Cmd::OpenFile),
            (codicon::FOLDER_OPENED, "Open Folder...", Cmd::OpenFolder),
            (codicon::TERMINAL, "New Terminal", Cmd::NewTerminal),
            (
                codicon::COLOR_MODE,
                "Toggle Light/Dark Theme",
                Cmd::ToggleTheme,
            ),
        ] {
            if link(ui, line(row), Some(glyph), label, "", &theme) {
                self.actions.push(Action::Run(cmd));
            }
            row += 28.0;
        }

        let x = left + width / 2.0 + 10.0;
        let line = |y: f32| Rect::from_min_size(pos2(x, y), vec2(width / 2.0 - 10.0, 24.0));
        heading.left(&painter, line(y), "Recent");
        let mut row = y + 32.0;
        let recent: Vec<_> = self.state.recent.iter().take(7).cloned().collect();
        if recent.is_empty() {
            let text = "Folders you open will show up here.";
            Text::new(theme.description).left(&painter, line(row), text);
        }
        for folder in recent {
            let parent = folder.parent().map(files::tildify).unwrap_or_default();
            if link(
                ui,
                line(row),
                None,
                &files::file_name(&folder),
                &parent,
                &theme,
            ) {
                self.actions.push(Action::OpenFolder(folder));
            }
            row += 28.0;
        }
    }
}

fn link(
    ui: &Ui,
    rect: Rect,
    glyph: Option<char>,
    label: &str,
    detail: &str,
    theme: &Theme,
) -> bool {
    let id = ui.id().with(("link", label, detail));
    let text_x = rect.left() + if glyph.is_some() { 26.0 } else { 0.0 };
    let painter = ui.painter();
    let text = Text::new(theme.link);
    let width = text.width(painter, label);
    let area = rect.with_min_x(text_x);
    let used = text.left(painter, area, label);
    if let Some(glyph) = glyph {
        draw::icon(
            painter,
            pos2(rect.left() + 9.0, rect.center().y),
            glyph,
            18.0,
            theme.link,
        );
    }
    let rest = area.with_min_x(used.right() + 12.0);
    Text::new(theme.foreground).left(painter, rest, detail);
    let hit = Rect::from_min_max(rect.min, pos2(text_x + width, rect.bottom()));
    let response = ui.interact(hit, id, Sense::click());
    draw::name(&response, WidgetType::Link, label);
    if response.hovered() {
        let line = Rect::from_min_size(used.left_bottom(), vec2(used.width(), 1.0));
        draw::fill(painter, line, theme.link);
    }
    response.clicked()
}

/// The logo in white on a black tile, like the icon of the window.
pub fn paint_logo(painter: &egui::Painter, center: egui::Pos2, size: f32) {
    paint_tile(
        painter,
        Rect::from_center_size(center, egui::Vec2::splat(size)),
    );
    let share = if size < 40.0 { 0.72 } else { 0.66 };
    paint_mark(
        painter,
        center - vec2(0.0, size * 0.02),
        size * share,
        Color32::WHITE,
    );
}

/// Black with a touch of light from above.
fn paint_tile(painter: &egui::Painter, tile: Rect) {
    const TOP: Color32 = Color32::from_rgb(0x2A, 0x2A, 0x2D);
    const BOTTOM: Color32 = Color32::from_rgb(0x03, 0x03, 0x03);
    /// Points on each of the round corners.
    const STEPS: u32 = 12;
    let radius = tile.width() * 0.22;
    let shade = |y: f32| TOP.lerp_to_gamma(BOTTOM, (y - tile.top()) / tile.height());
    // The plain tile below has smooth edges, which a mesh does not have.
    painter.rect_filled(tile, radius, shade(tile.center().y));
    let (tile, radius) = (tile.shrink(0.5), radius - 0.5);
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(tile.center(), shade(tile.center().y));
    let middle = tile.shrink(radius);
    let corners = [
        middle.right_bottom(),
        middle.left_bottom(),
        middle.left_top(),
        middle.right_top(),
    ];
    for (quarter, corner) in (0_u8..).zip(corners) {
        for step in 0..=STEPS {
            let turn = f32::from(quarter) + step as f32 / STEPS as f32;
            let at = corner + egui::Vec2::angled(turn * std::f32::consts::FRAC_PI_2) * radius;
            mesh.colored_vertex(at, shade(at.y));
        }
    }
    let around = 4 * (STEPS + 1);
    for i in 0..around {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % around);
    }
    painter.add(mesh);
}

/// The Delta mark: two triangles that point up, and go over and under each other. `assets/delta.svg` has the
/// same shape. The color has to be opaque, as the parts overlap.
fn paint_mark(painter: &egui::Painter, center: egui::Pos2, width: f32, color: Color32) {
    // Top, left and right of the triangles, in units of which the mark is 826 wide.
    const BACK: [f32; 3] = [86.0, 115.0, 891.0];
    const FRONT: [f32; 3] = [180.0, 65.0, 741.0];
    let root = 3.0_f32.sqrt();
    // Fine lines would fade away in a small logo.
    let (line, gap) = if width < 30.0 {
        (52.0, 20.0)
    } else {
        (42.0, 22.0)
    };
    let (across, apart) = (line * 2.0 / root, gap * 2.0 / root);
    // The numbers describe it standing on its tip, so it is turned by half.
    let at = |x: f32, y: f32| center - vec2(x - 478.0, y - 425.5) * (width / 826.0);
    // `l` tells lines apart that are parallel to the left side, `r` those along the right side.
    let left = |l: f32, y: f32| at(l + y / root, y);
    let right = |r: f32, y: f32| at(r - y / root, y);
    let cross = |l: f32, r: f32| at((l + r) / 2.0, (r - l) * root / 2.0);
    let sides = |[top, l, r]: [f32; 3]| (top, l - top / root, r + top / root);
    let ((a, al, ar), (b, bl, br)) = (sides(BACK), sides(FRONT));
    let (over, under) = (al + across + apart, al - apart);
    let resume = b + line + gap;
    let parts = [
        [
            left(al, a),
            right(ar, a),
            right(ar, a + line),
            left(al, a + line),
        ],
        [
            left(al, a),
            left(al + across, a),
            left(al + across, b - gap),
            left(al, b - gap),
        ],
        [
            left(al, resume),
            left(al + across, resume),
            cross(al + across, ar),
            cross(al, ar),
        ],
        [
            right(ar - across, a),
            right(ar, a),
            cross(al, ar),
            cross(al, ar - across),
        ],
        [
            left(bl, b),
            right(br, b),
            right(br, b + line),
            left(bl, b + line),
        ],
        [
            left(bl, b),
            left(bl + across, b),
            cross(bl + across, br),
            cross(bl, br),
        ],
        [
            right(br - across, b),
            right(br, b),
            cross(over, br),
            cross(over, br - across),
        ],
        [
            cross(under, br - across),
            cross(under, br),
            cross(bl, br),
            cross(bl, br - across),
        ],
    ];
    for part in parts {
        painter.add(egui::Shape::convex_polygon(
            part.to_vec(),
            color,
            egui::Stroke::NONE,
        ));
    }
}

/// Marks the changes of a comparison along its scrollbar: what is gone left, what is new right.
fn paint_changes(ui: &Ui, track: Rect, diff: &DiffView, theme: &Theme) {
    let count = diff.rows.len().max(1) as f32;
    let middle = track.center().x;
    // Many changes can fall on the same pixels.
    let mut painted = [f32::MIN; 2];
    for change in &diff.changes {
        let y_of = |row: usize| (track.top() + row as f32 / count * track.height()).round();
        let top = y_of(change.rows.start);
        let bottom = y_of(change.rows.end).max(top + 3.0);
        let sides = [
            (
                change.removes,
                track.left() + 1.0..middle,
                theme.diff_removed,
            ),
            (change.adds, middle..track.right(), theme.diff_added),
        ];
        for ((shown, x, color), painted) in sides.into_iter().zip(&mut painted) {
            let top = top.max(*painted);
            if shown && bottom > top {
                let part = Rect::from_min_max(pos2(x.start, top), pos2(x.end, bottom));
                draw::fill(ui.painter(), part, color);
                *painted = bottom;
            }
        }
    }
}

/// The new text of a comparison as a minimap, with the changes behind it.
fn diff_mesh(range: std::ops::Range<usize>, map: Rect, diff: &DiffView, theme: &Theme) -> Mesh {
    let mut mesh = Mesh::default();
    let y_of = |row: usize| map.top() + (row - range.start) as f32 * MINIMAP_LINE;
    let from = diff.changes.partition_point(|c| c.rows.end <= range.start);
    for change in &diff.changes[from..] {
        if change.rows.start >= range.end {
            break;
        }
        let part = Rect::from_min_max(
            pos2(map.left(), y_of(change.rows.start.max(range.start))),
            pos2(map.right(), y_of(change.rows.end.min(range.end))),
        );
        let color = if change.adds {
            theme.diff_added
        } else {
            theme.diff_removed
        };
        mesh.add_colored_rect(part, color);
    }
    let (new, rows) = (&diff.new, Rows::default());
    for index in range.clone() {
        if let Some(line) = diff.rows[index].new {
            let row = rows.get(&new.buffer, line);
            let at = (map.left(), y_of(index));
            editor_view::add_ink(&mut mesh, &row, &new.buffer, &new.highlighter, at, 4, theme);
        }
    }
    mesh
}

/// Side-by-side, read-only comparison.
#[expect(clippy::too_many_arguments, reason = "parts of the application")]
fn show_diff(
    ui: &mut Ui,
    rect: Rect,
    id: Id,
    diff: &mut DiffView,
    view: &mut View,
    m: &Metrics,
    minimap: bool,
    theme: &Theme,
) {
    let response = ui.interact(rect, id, Sense::click_and_drag());
    draw::name(&response, WidgetType::Other, "Diff");
    if response.contains_pointer() && ui.input(|i| i.pointer.any_pressed()) {
        response.request_focus();
    }
    if response.has_focus() {
        let filter = egui::EventFilter {
            vertical_arrows: true,
            horizontal_arrows: true,
            ..Default::default()
        };
        ui.memory_mut(|mem| mem.set_focus_lock_filter(id, filter));
        let page = rect.height() - 2.0 * m.height;
        ui.input(|i| {
            for (key, by) in [
                (egui::Key::ArrowDown, m.height),
                (egui::Key::ArrowUp, -m.height),
                (egui::Key::PageDown, page),
                (egui::Key::PageUp, -page),
                (egui::Key::Home, f32::NEG_INFINITY),
                (egui::Key::End, f32::INFINITY),
            ] {
                if i.key_pressed(key) {
                    view.scroll.y += by;
                }
            }
        });
    }
    let track = rect.with_min_x(rect.right() - 14.0);
    let mut area = rect.with_max_x(track.left());
    // Both texts have to keep enough room.
    let map = (minimap && rect.width() > 640.0).then(|| {
        area.max.x -= MINIMAP;
        rect.with_min_x(area.right()).with_max_x(track.left())
    });
    let half = (area.width() / 2.0).round();
    let wheel = draw::wheel(ui, rect);
    view.scroll.y -= wheel.y;
    let side = view.widest as f32 * m.width + 80.0 - half;
    view.stretch
        .scroll(ui, rect, &mut view.scroll.x, -wheel.x, side);
    let shift = view.shift().x.round_to_pixels(ui.pixels_per_point());
    let content = diff.rows.len() as f32 * m.height;
    let max_scroll = (content - rect.height()).max(0.0);
    view.scroll.y = view.scroll.y.clamp(0.0, max_scroll);
    if let Some(map) = map {
        let map = Minimap {
            id,
            rect: map,
            text: rect,
            rows: diff.rows.len(),
            total: diff.rows.len() as f32,
            metrics: m,
            theme,
        };
        let range = map.range(view.scroll.y);
        let until = diff.rows[range.clone()].iter().filter_map(|row| row.new);
        let until = until.max().map_or(0, |line| line + 1);
        if diff.new.advance(until, theme) {
            ui.ctx().request_repaint();
        }
        let key = MinimapKey {
            doc: 0,
            generation: diff.new.highlighter.generation(),
            version: diff.new.buffer.version(),
            columns: None,
            first: range.start,
            rect: map.rect,
            dark: theme.dark,
        };
        map.show(ui, &mut view.scroll.y, &mut view.minimap, key, |range| {
            diff_mesh(range, map.rect, diff, theme)
        });
        view.scroll.y = view.scroll.y.min(max_scroll);
    }
    let first = (view.scroll.y / m.height) as usize;
    let last = (first + (rect.height() / m.height) as usize + 2).min(diff.rows.len());
    let mut widest = view.widest;
    for new_side in [false, true] {
        let left = if new_side {
            area.left() + half
        } else {
            area.left()
        };
        let right = if new_side {
            area.right()
        } else {
            area.left() + half
        };
        let part = Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom()));
        let side = if new_side {
            &mut diff.new
        } else {
            &mut diff.old
        };
        let line_of = |row: &Row| if new_side { row.new } else { row.old };
        let shown = diff.rows.get(first..last).unwrap_or_default();
        let until = shown.iter().filter_map(line_of).max().map_or(0, |l| l + 1);
        if side.advance(until, theme) {
            ui.ctx().request_repaint();
        }
        let digits = (side.buffer.len_lines().max(1).ilog10() + 1).max(3) as f32;
        let gutter = digits * m.width + 34.0;
        let painter = ui.painter_at(part);
        let text = part.with_min_x(part.left() + gutter);
        let text_painter = ui.painter_at(text);
        let columns = 0..((shift + text.width()) / m.width) as usize + 2;
        for (row, parts) in (first..).zip(shown) {
            let y = (rect.top() + row as f32 * m.height - view.scroll.y).round();
            let r = Rect::from_min_size(pos2(part.left(), y), vec2(part.width(), m.height));
            let Some(line) = line_of(parts) else {
                draw::fill(&painter, r, theme.diff_fill.gamma_multiply(0.4));
                continue;
            };
            let changed = parts.changed;
            if changed {
                let color = if new_side {
                    theme.diff_added
                } else {
                    theme.diff_removed
                };
                draw::fill(&painter, r, color);
            }
            let number = (line + 1).to_string();
            let mut out = Line::new(m);
            for (i, c) in number.chars().enumerate() {
                out.push(i, c, 1, Style::plain(theme.line_number));
            }
            let x = part.left() + 10.0 + (digits - number.len() as f32) * m.width;
            out.paint(&painter, pos2(x, y));
            if changed {
                let mark = if new_side { '+' } else { '-' };
                let mut out = Line::new(m);
                out.push(0, mark, 1, Style::plain(theme.editor_fg));
                out.paint(&painter, pos2(part.left() + 16.0 + digits * m.width, y));
            }
            let origin = pos2(text.left() - shift, y);
            let width = editor_view::paint_line(
                &text_painter,
                m,
                &side.buffer,
                &side.highlighter,
                line,
                origin,
                &columns,
                4,
                theme,
            );
            widest = widest.max(width);
        }
        if new_side {
            draw::border_left(ui.painter(), part, theme.group_border);
        }
    }
    view.widest = widest;
    // After the window got wider, there can be less to scroll.
    let side = widest as f32 * m.width + 80.0 - half;
    view.scroll.x = view.scroll.x.min(side.max(0.0));
    let bar = Scrollbar {
        vertical: true,
        content,
        viewport: rect.height(),
    };
    paint_changes(ui, track, diff, theme);
    bar.show(ui, id.with("scroll"), track, &mut view.scroll.y, theme);
}
