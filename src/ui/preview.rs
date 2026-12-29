//! The preview of a Markdown file, which follows its text while that is edited.

use std::path::{Component, Path, PathBuf};

use egui::{Rect, Sense, Ui, WidgetType, pos2};

use super::app::{Action, App, Message};
use super::document::{Content, DocId, Tab};
use super::draw::{self, Scrollbar};
use super::extension_page::scroll_keys;
use super::markdown::{Look, Markdown, Parsed, percent_decode};

const MARGIN: f32 = 26.0;

/// What a preview shows. The document stays open for it, even without an editor of its own.
#[derive(Default)]
pub struct Preview {
    pub doc: DocId,
    text: Option<Markdown>,
    /// The version of the document that was last given to a worker thread, and whether the answer is
    /// there. The next one waits for that, so quick typing does not pile up work.
    asked: Option<u64>,
    is_busy: bool,
    scroll: f32,
}

impl Preview {
    pub fn new(doc: DocId) -> Self {
        Self {
            doc,
            ..Self::default()
        }
    }

    /// The text once nothing is being read.
    #[cfg(test)]
    pub fn finished(&self) -> Option<&str> {
        Some(self.text.as_ref().filter(|_| !self.is_busy)?.plain())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Target {
    Address(String),
    File(PathBuf),
}

/// Where a link leads: to an address, or to a file that is given from the folder of the text or,
/// with a slash in front, from the open folder.
fn resolve(link: &str, folder: Option<&Path>, root: Option<&Path>) -> Option<Target> {
    let start = link.split(['/', '?', '#']).next().unwrap_or_default();
    if start.contains(':') {
        return Some(Target::Address(link.to_owned()));
    }
    let path = link.split(['?', '#']).next().unwrap_or_default();
    let path = percent_decode(path);
    let (base, path) = match path.strip_prefix('/') {
        Some(rest) => (root.or(folder)?, rest),
        None => (folder?, path.as_str()),
    };
    // Anything else could lead to another computer, such as `//server/share` on Windows.
    let is_plain = |c| {
        matches!(
            c,
            Component::Normal(_) | Component::CurDir | Component::ParentDir
        )
    };
    let is_local = !path.is_empty() && Path::new(path).components().all(is_plain);
    if !is_local {
        return None;
    }
    let mut file = base.to_path_buf();
    for part in Path::new(path).components() {
        match part {
            Component::ParentDir => drop(file.pop()),
            Component::Normal(name) => file.push(name),
            _ => {}
        }
    }
    Some(Target::File(file))
}

impl App {
    /// The Markdown file whose editor is active.
    pub(super) fn active_markdown(&self) -> Option<DocId> {
        let doc = self.active_doc()?;
        (doc.lang.id == "markdown" && !doc.binary).then_some(doc.id)
    }

    /// The document that the active preview shows.
    pub(super) fn active_preview(&self) -> Option<DocId> {
        previewed(self.active_tab()?)
    }

    /// Shows the preview of the active editor, in its group or in the one beside it.
    pub(super) fn open_preview(&mut self, aside: bool) {
        let Some(doc) = self.active_markdown() else {
            return;
        };
        let own = self.active_group;
        if let Some(tab) = self.groups[own].active_tab_mut() {
            // Otherwise the preview would take the place of an editor that is only being looked at.
            tab.preview = false;
        }
        if aside {
            self.active_group = self.group_beside();
        }
        let group = &mut self.groups[self.active_group];
        let known = group.tabs.iter().position(|t| previewed(t) == Some(doc));
        match known {
            Some(i) => group.activate(i),
            None => self.add_tab(Content::Preview(Box::new(Preview::new(doc))), false),
        }
        if aside {
            // One goes on writing there.
            self.active_group = own;
        }
        self.focus_editor();
    }

    /// The text of a preview has been read.
    pub(super) fn preview_ready(&mut self, tab: u64, text: Markdown) {
        let mut tabs = self.groups.iter_mut().flat_map(|g| &mut g.tabs);
        if let Some(tab) = tabs.find(|t| t.id == tab)
            && let Content::Preview(preview) = &mut tab.content
        {
            preview.text = Some(text);
            preview.is_busy = false;
        }
    }

    fn update_preview(&self, tab: u64, preview: &mut Preview) {
        let Some(doc) = self.docs.get(&preview.doc) else {
            return;
        };
        let version = doc.buffer.version();
        if preview.is_busy || preview.asked == Some(version) {
            return;
        }
        (preview.asked, preview.is_busy) = (Some(version), true);
        let text = doc.buffer.rope().clone();
        self.spawn(move || {
            let text = Parsed::new(&text.to_string());
            Some(Message::Preview(tab, Box::new(text)))
        });
    }

    pub(super) fn show_preview(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        tab: u64,
        preview: &mut Preview,
    ) {
        self.update_preview(tab, preview);
        let theme = self.theme.clone();
        let focus = Self::editor_id(tab);
        let response = ui.interact(rect, focus, Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(WidgetType::Other, true, "Preview"));
        if response.clicked() {
            response.request_focus();
        }
        let Some(text) = &mut preview.text else {
            return;
        };
        let look = Look {
            theme: &theme,
            size: 14.0,
            code_size: 14.0,
            page: true,
        };
        let width = (rect.width() - 2.0 * MARGIN).max(80.0);
        let content = text.measure(ui, width, &look).y + 2.0 * MARGIN;
        let end = (content - rect.height()).max(0.0);
        let scroll = &mut preview.scroll;
        *scroll -= draw::wheel(ui, rect).y;
        if ui.memory(|m| m.has_focus(focus)) {
            *scroll += scroll_keys(ui, focus, rect.height(), end);
        }
        *scroll = scroll.clamp(0.0, end);

        let mut clicked = None;
        draw::region(ui, rect, &format!("preview-{tab}"), |ui| {
            let top = (rect.top() + MARGIN - *scroll).round();
            clicked = text.show(ui, pos2(rect.left() + MARGIN, top), width, &look);
            if let Some(name) = clicked.as_deref().and_then(|link| link.strip_prefix('#')) {
                let place = text.anchor(name);
                *scroll = place.map_or(*scroll, |y| (y + MARGIN - 8.0).clamp(0.0, end));
                clicked = None;
            }
            let bar = Scrollbar {
                vertical: true,
                content,
                viewport: rect.height(),
            };
            let track = rect.with_min_x(rect.right() - 14.0);
            bar.show(ui, focus.with("scrollbar"), track, scroll, &theme);
        });
        if let Some(link) = clicked {
            self.open_from_preview(&link, preview.doc);
        }
    }

    fn open_from_preview(&mut self, link: &str, from: DocId) {
        let path = self.docs.get(&from).and_then(|d| d.path.as_deref());
        let folder = path.and_then(Path::parent);
        match resolve(link, folder, self.root.as_deref()) {
            Some(Target::Address(address)) => self.actions.push(Action::OpenLink(address)),
            Some(Target::File(path)) => self.actions.push(Action::Open {
                path,
                preview: true,
            }),
            None => self.error(format!("Delta does not open links like {link}")),
        }
    }
}

/// The document that a tab shows a preview of.
pub fn previewed(tab: &Tab) -> Option<DocId> {
    match &tab.content {
        Content::Preview(preview) => Some(preview.doc),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_lead_to_addresses_and_files() {
        let (folder, root) = (Path::new("w/docs"), Path::new("w"));
        let to = |link| resolve(link, Some(folder), Some(root));
        let file = |parts: &[&str]| Some(Target::File(parts.iter().collect()));
        for link in ["https://a.b/c", "mailto:a@b.c", "javascript:x"] {
            // What is safe to open is decided where links are opened.
            assert_eq!(to(link), Some(Target::Address(link.into())));
        }
        assert_eq!(to("a.md#part"), file(&["w", "docs", "a.md"]));
        assert_eq!(to("./b%20c/d.rs?x"), file(&["w", "docs", "b c", "d.rs"]));
        assert_eq!(to("../LICENSE"), file(&["w", "LICENSE"]));
        assert_eq!(to("/src/main.rs"), file(&["w", "src", "main.rs"]));
        assert_eq!(to("//server/share"), None);
        assert_eq!(to(""), None);
        assert_eq!(resolve("a.md", None, Some(root)), None);
    }
}
