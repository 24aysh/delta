//! Moving editors within and between the side-by-side groups, and switching to recent ones.

use super::app::App;
use super::document::{Document, Group};

impl Group {
    /// Keeps the order in which the tabs were last used, the active one last.
    pub fn note_recent(&mut self) {
        let Some(active) = self.active_tab().map(|t| t.id) else {
            self.recent.clear();
            return;
        };
        if self.recent.last() == Some(&active) && self.recent.len() == self.tabs.len() {
            return;
        }
        let known = std::mem::take(&mut self.recent);
        // Tabs that were never looked at come first, as the oldest.
        let ids = self.tabs.iter().map(|t| t.id);
        self.recent = ids.clone().filter(|id| !known.contains(id)).collect();
        self.recent
            .extend(known.into_iter().filter(|id| ids.clone().any(|i| i == *id)));
        self.recent.retain(|id| *id != active);
        self.recent.push(active);
    }
}

impl App {
    /// Ctrl+Tab: every further press while Ctrl is held goes back one more editor.
    pub(super) fn cycle_editors(&mut self, forward: bool) {
        let Some(group) = self.groups.get_mut(self.active_group) else {
            return;
        };
        let n = group.recent.len();
        if n < 2 {
            return;
        }
        let step = self.cycling.unwrap_or(0);
        let step = if forward {
            (step + 1) % n
        } else {
            (step + n - 1) % n
        };
        let id = group.recent[n - 1 - step];
        if let Some(index) = group.tabs.iter().position(|t| t.id == id) {
            group.activate(index);
            self.cycling = Some(step);
            self.focus_editor();
            self.reveal_active_in_explorer();
        }
    }

    /// Remembers which editors were used last, except while Ctrl+Tab goes through them.
    pub(super) fn note_recent_editors(&mut self) {
        if self.cycling.is_some() && self.ctx.input(|i| i.modifiers.ctrl) {
            return;
        }
        self.cycling = None;
        for group in &mut self.groups {
            group.note_recent();
        }
    }

    pub(super) fn focus_group(&mut self, index: usize) {
        if index < self.groups.len() {
            self.active_group = index;
            self.focus_editor();
        } else if index == self.groups.len() {
            self.active_group = index - 1;
            self.split_editor();
        }
    }

    pub(super) fn focus_side_group(&mut self, right: bool) {
        let target = if right {
            Some(self.active_group + 1)
        } else {
            self.active_group.checked_sub(1)
        };
        if let Some(target) = target.filter(|t| *t < self.groups.len()) {
            self.focus_group(target);
        }
    }

    pub(super) fn move_group(&mut self, right: bool) {
        let from = self.active_group;
        let target = if right {
            Some(from + 1)
        } else {
            from.checked_sub(1)
        };
        if let Some(target) = target.filter(|t| *t < self.groups.len()) {
            self.groups.swap(from, target);
            self.group_weights.swap(from, target);
            self.active_group = target;
        }
    }

    /// Moves the active tab one place to the left or right, around the ends if need be.
    pub(super) fn move_editor(&mut self, right: bool) {
        let group = &mut self.groups[self.active_group];
        let n = group.tabs.len();
        if n < 2 {
            return;
        }
        let from = group.active;
        let to = if right {
            (from + 1) % n
        } else {
            (from + n - 1) % n
        };
        let tab = group.tabs.remove(from);
        group.tabs.insert(to, tab);
        group.activate(to);
    }

    /// Moves the active tab into the group next to this one, which is created if there is none.
    pub(super) fn move_editor_to_group(&mut self, next: bool) {
        let from = self.active_group;
        let Some(source) = self.groups.get_mut(from) else {
            return;
        };
        let alone = source.tabs.len() == 1;
        let to = match (next, from) {
            (true, _) if from + 1 < self.groups.len() => from + 1,
            // Nothing would change if the only editor of the last group got a new group.
            (true, _) if alone => return,
            (true, _) => {
                self.groups.push(Group::default());
                self.group_weights.push(1.0);
                from + 1
            }
            (false, 0) => return,
            (false, _) => from - 1,
        };
        let source = &mut self.groups[from];
        if source.tabs.is_empty() {
            return;
        }
        let mut tab = source.tabs.remove(source.active);
        source.activate(source.active);
        tab.preview = false;
        let target = &mut self.groups[to];
        // The other group may show the same file already.
        match tab.doc().and_then(|doc| target.position_of(doc)) {
            Some(index) => target.activate(index),
            None => {
                target.tabs.push(tab);
                target.activate(target.tabs.len() - 1);
            }
        }
        self.active_group = to;
        self.remove_empty_groups();
        self.focus_editor();
    }

    /// Hides everything but the text, or brings it back.
    pub(super) fn toggle_zen(&mut self) {
        let full = |on| egui::ViewportCommand::Fullscreen(on);
        match self.zen.take() {
            Some((sidebar, panel, was_full)) => {
                self.sidebar_visible = sidebar;
                self.panel.visible = panel;
                self.ctx.send_viewport_cmd(full(was_full));
            }
            None => {
                let was_full = self.ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                self.zen = Some((self.sidebar_visible, self.panel.visible, was_full));
                self.sidebar_visible = false;
                self.panel.visible = false;
                self.ctx.send_viewport_cmd(full(true));
                self.focus_editor();
                self.note("Press Escape twice to leave Zen Mode.");
            }
        }
    }

    /// Titles, folders and places of all open editors, the most recently used ones first.
    pub(super) fn open_editors(&self) -> Vec<(String, Option<std::path::PathBuf>, usize, usize)> {
        let mut out = Vec::new();
        for (g, group) in self.groups.iter().enumerate() {
            for id in group.recent.iter().rev() {
                let Some(index) = group.tabs.iter().position(|t| t.id == *id) else {
                    continue;
                };
                let tab = &group.tabs[index];
                let path = tab.doc().and_then(|d| self.docs.get(&d)?.path.clone());
                let dirty = tab
                    .doc()
                    .and_then(|d| self.docs.get(&d))
                    .is_some_and(Document::is_dirty);
                let title = self.tab_title(tab).0;
                out.push((
                    if dirty { format!("● {title}") } else { title },
                    path,
                    g,
                    index,
                ));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::document::{Content, Tab, View};
    use super::*;

    fn group(ids: &[u64]) -> Group {
        let tab = |id: &u64| Tab {
            id: *id,
            content: Content::Welcome,
            view: View::default(),
            preview: false,
        };
        Group {
            tabs: ids.iter().map(tab).collect(),
            ..Group::default()
        }
    }

    #[test]
    fn recent_tabs_are_ordered_by_use() {
        let mut group = group(&[1, 2, 3]);
        group.note_recent();
        assert_eq!(group.recent, [2, 3, 1]);
        group.activate(1);
        group.note_recent();
        assert_eq!(group.recent, [3, 1, 2]);
        group.tabs.remove(0);
        group.activate(1);
        group.note_recent();
        assert_eq!(group.recent, [2, 3]);
        group.tabs.clear();
        group.note_recent();
        assert!(group.recent.is_empty());
    }
}
