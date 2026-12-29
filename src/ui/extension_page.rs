//! The tab with everything about one extension.

use egui::{CursorIcon, EventFilter, Id, Key, Modifiers, Rect, Sense, Ui, WidgetType, pos2, vec2};

use super::app::{Action, App, Message};
use super::codicon;
use super::document::{Content, Tab};
use super::draw::{self, Scrollbar, Text};
use super::extensions::{
    Event, Picture, Request, act, paint_picture, short_count, show_problem, show_progress,
    verdict_mark,
};
use super::installer::is_incomplete;
use super::markdown::{Look, Markdown};
use super::marketplace::{Verdict, read_icon};
use super::pictures::Pictures;
use super::theme::Theme;
use crate::core::extension::{Installed, Manifest, Support};
use crate::core::registry::{self, Details, Listing};

const HEADER: f32 = 172.0;
const ICON: f32 = 112.0;
const MARGIN: f32 = 24.0;
/// The icon and margins are smaller in pages below this width.
const NARROW: f32 = 500.0;
/// Width of the column with facts, and of a page that has room for it.
const FACTS: f32 = 240.0;
const WIDE: f32 = 760.0;
const LINE: f32 = 40.0;

/// What a worker thread found out about an extension.
pub struct Loaded {
    /// Only known on Open VSX, not for an installed extension.
    listing: Option<Listing>,
    manifest: Manifest,
    readme: Option<String>,
    icon: Option<Vec<u8>>,
    facts: Vec<(&'static str, String)>,
    repository: Option<String>,
}

pub struct Page {
    shown: Option<Shown>,
    problem: Option<String>,
    pictures: Pictures,
    scroll: f32,
}

struct Shown {
    listing: Option<Listing>,
    manifest: Manifest,
    verdict: Verdict,
    readme: Markdown,
    facts: Vec<(&'static str, String)>,
    repository: Option<String>,
}

impl Page {
    fn new() -> Self {
        Self {
            shown: None,
            problem: None,
            pictures: Pictures::default(),
            scroll: 0.0,
        }
    }
}

impl Loaded {
    fn from_disk(extension: &Installed) -> Self {
        let names = ["README.md", "readme.md", "Readme.md"];
        let mut texts = names
            .iter()
            .filter_map(|n| std::fs::read(extension.dir.join(n)).ok());
        let manifest = extension.manifest.clone();
        let icon = manifest.icon.as_deref();
        Self {
            listing: None,
            readme: texts
                .next()
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
            icon: icon.and_then(|file| read_icon(&extension.dir.join(file)).ok()),
            facts: facts(&manifest, &manifest.categories, "", None),
            repository: None,
            manifest,
        }
    }

    fn from_market(details: Details) -> Self {
        let icon = details
            .listing
            .icon
            .as_deref()
            .and_then(|url| registry::icon(url).ok());
        Self {
            facts: facts(
                &details.manifest,
                &details.categories,
                &details.license,
                details.size,
            ),
            listing: Some(details.listing),
            manifest: details.manifest,
            readme: details.readme,
            repository: details.repository,
            icon,
        }
    }
}

fn facts(
    manifest: &Manifest,
    categories: &[String],
    license: &str,
    size: Option<u64>,
) -> Vec<(&'static str, String)> {
    let size = match size {
        None => String::new(),
        Some(n @ 0..1_000_000) => format!("{} KB", n.div_ceil(1000)),
        Some(n) => format!("{:.1} MB", n as f64 / 1e6),
    };
    let mut facts = vec![
        ("Identifier", manifest.id.clone()),
        ("Version", manifest.version.clone()),
        ("Size", size),
        ("License", license.to_owned()),
        ("Categories", categories.join(", ")),
    ];
    facts.retain(|(_, value)| !value.is_empty());
    facts
}

/// Turns a link of a README into a full address. Links to files lead into the repository.
fn resolve(link: &str, repository: Option<&str>) -> Option<String> {
    let has_scheme = link
        .split(['/', '?', '#'])
        .next()
        .is_some_and(|start| start.contains(':'));
    if has_scheme {
        return Some(link.to_owned());
    }
    let repository = repository?.trim_end_matches('/');
    let repository = repository.strip_suffix(".git").unwrap_or(repository);
    let path = link.trim_start_matches("./").trim_start_matches('/');
    Some(format!("{repository}/blob/HEAD/{path}"))
}

impl App {
    pub(super) fn shows_extension(&self, id: &str) -> bool {
        self.active_tab().is_some_and(|tab| is_page(tab, id))
    }

    /// Opens the tab of an extension.
    pub(super) fn open_extension(&mut self, id: &str) {
        self.load_extension(id, false);
        let group = &mut self.groups[self.active_group];
        if let Some(i) = group.tabs.iter().position(|tab| is_page(tab, id)) {
            group.activate(i);
            self.focus_editor();
        } else {
            self.add_tab(Content::Extension(id.to_owned()), true);
        }
    }

    /// Starts to load the page of an extension unless it is there already.
    fn load_extension(&mut self, id: &str, again: bool) {
        let key = id.to_lowercase();
        if self.extensions.pages.contains_key(&key) && !again {
            return;
        }
        self.extensions.pages.insert(key, Page::new());
        let installed = self.extensions.store().get(id).cloned();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let id = id.to_owned();
        self.spawn(move || {
            let event =
                |id: String, result| Message::Extension(Box::new(Event::Details { id, result }));
            if let Some(installed) = installed {
                // What is on the disk is shown until the rest arrives.
                let loaded = Box::new(Loaded::from_disk(&installed));
                drop(tx.send(event(id.clone(), Ok(loaded))));
                ctx.request_repaint();
            }
            let result = registry::details(&id).map(|d| Box::new(Loaded::from_market(d)));
            Some(event(id, result))
        });
    }

    pub(super) fn extension_loaded(&mut self, id: &str, result: anyhow::Result<Box<Loaded>>) {
        let installed = self.extensions.store().get(id).map(Verdict::of_installed);
        let Some(page) = self.extensions.pages.get_mut(&id.to_lowercase()) else {
            return;
        };
        let loaded = match result {
            Ok(loaded) => *loaded,
            Err(e) => {
                page.problem = Some(format!("{e:#}"));
                return;
            }
        };
        page.problem = None;
        if let Some(icon) = loaded.icon {
            page.pictures.insert("icon", icon);
        }
        page.shown = Some(Shown {
            verdict: installed.unwrap_or_else(|| Verdict::new(&loaded.manifest)),
            readme: Markdown::parse(loaded.readme.as_deref().unwrap_or_default()),
            listing: loaded.listing,
            manifest: loaded.manifest,
            facts: loaded.facts,
            repository: loaded.repository,
        });
    }

    /// Forgets the pages whose tabs were closed.
    pub(super) fn drop_unused_pages(&mut self) {
        let tabs = || self.groups.iter().flat_map(|g| &g.tabs);
        self.extensions
            .pages
            .retain(|id, _| tabs().any(|tab| is_page(tab, id)));
    }

    fn shown_page(&self, id: &str) -> Option<&Shown> {
        self.extensions
            .pages
            .get(&id.to_lowercase())?
            .shown
            .as_ref()
    }

    /// Shows something else about how much of an extension works.
    pub(super) fn set_verdict(&mut self, id: &str, verdict: Verdict) {
        let page = self.extensions.pages.get_mut(&id.to_lowercase());
        if let Some(shown) = page.and_then(|p| p.shown.as_mut()) {
            shown.verdict = verdict.clone();
        }
        if let Some(market) = &mut self.extensions.market {
            market.verdicts.insert(id.to_owned(), Some(verdict));
        }
    }

    pub(super) fn page_verdict(&self, id: &str) -> Option<&Verdict> {
        Some(&self.shown_page(id)?.verdict)
    }

    pub(super) fn page_name(&self, id: &str) -> Option<&str> {
        Some(&self.shown_page(id)?.manifest.name)
    }

    /// Name for the tab.
    pub(super) fn extension_title(&self, id: &str) -> String {
        format!("Extension: {}", self.page_name(id).unwrap_or(id))
    }

    pub(super) fn show_extension_page(&mut self, ui: &mut Ui, rect: Rect, tab: u64, id: &str) {
        let key = id.to_lowercase();
        let Some(mut page) = self.extensions.pages.remove(&key) else {
            // A split or a moved tab can outlive its page.
            return self.load_extension(id, false);
        };
        let theme = self.theme.clone();
        let focus = Self::editor_id(tab);
        let response = ui.interact(rect, focus, Sense::click());
        if response.clicked() {
            response.request_focus();
        }
        let mut again = false;
        draw::region(ui, rect, &format!("extension-{tab}"), |ui| {
            if let Some(shown) = &mut page.shown {
                let bottom = self.show_page_header(ui, rect, id, shown, &mut page.pictures, &theme);
                let header = rect.with_max_y(bottom);
                draw::border_bottom(ui.painter(), header, theme.widget_border);
                let body = rect.with_min_y(header.bottom());
                self.show_page_body(ui, body, focus, shown, &mut page.scroll, &theme);
            } else if let Some(problem) = &page.problem {
                again = show_problem(ui, &mut rect.clone(), problem, &theme);
            } else {
                let line = Rect::from_min_size(rect.min + vec2(MARGIN, 16.0), vec2(200.0, 20.0));
                Text::new(theme.description).left(ui.painter(), line, "Loading...");
            }
        });
        self.extensions.pages.insert(key, page);
        if again {
            self.load_extension(id, true);
        }
    }

    /// Returns where it ends.
    fn show_page_header(
        &mut self,
        ui: &Ui,
        rect: Rect,
        id: &str,
        shown: &Shown,
        pictures: &mut Pictures,
        theme: &Theme,
    ) -> f32 {
        let painter = ui.painter();
        let manifest = &shown.manifest;
        let (margin, size, gap, title_size) = if rect.width() < NARROW {
            (14.0, 48.0, 14.0, 18.0)
        } else {
            (MARGIN, ICON, 22.0, 24.0)
        };
        let icon = Rect::from_min_size(rect.min + vec2(margin, 24.0), vec2(size, size));
        let picture = if pictures.has("icon") {
            Picture::Address("icon")
        } else {
            Picture::Missing
        };
        paint_picture(ui, icon, &picture, pictures, theme);

        let left = icon.right() + gap;
        let line = |y: f32, height: f32| {
            Rect::from_min_max(
                pos2(left, rect.top() + y),
                pos2(rect.right() - margin, rect.top() + y + height),
            )
        };
        let title = Text::new(theme.foreground).size(title_size).bold();
        title.left(painter, line(18.0, 32.0), &manifest.name);

        let quiet = Text::new(theme.description);
        let row = line(52.0, 20.0);
        let y = row.center().y;
        let mut x = quiet.left(painter, row, &manifest.publisher).right();
        if let Some(listing) = &shown.listing {
            if listing.verified {
                draw::icon(
                    painter,
                    pos2(x + 12.0, y),
                    codicon::VERIFIED,
                    14.0,
                    theme.link,
                );
                x += 16.0;
            }
            draw::icon(
                painter,
                pos2(x + 24.0, y),
                codicon::CLOUD_DOWNLOAD,
                15.0,
                theme.description,
            );
            let count = short_count(listing.downloads);
            x = quiet
                .left(painter, row.with_min_x(x + 36.0), &count)
                .right();
            if let Some(rating) = listing.rating {
                let star = egui::Color32::from_rgb(0xFF, 0x8E, 0x00);
                draw::icon(painter, pos2(x + 22.0, y), codicon::STAR_FULL, 13.0, star);
                quiet.left(painter, row.with_min_x(x + 34.0), &format!("{rating:.1}"));
            }
        }
        Text::new(theme.foreground).left(painter, line(74.0, 20.0), &manifest.description);

        let (glyph, color) = verdict_mark(shown.verdict.support, theme);
        let row = line(96.0, 20.0);
        draw::icon(
            painter,
            pos2(row.left() + 7.0, row.center().y),
            glyph,
            14.0,
            color,
        );
        let text = Text::new(theme.foreground).size(12.0);
        text.left(
            painter,
            row.with_min_x(row.left() + 20.0),
            &shown.verdict.text,
        );

        let extra = self.show_page_buttons(ui, line(126.0, 26.0), id, shown, theme);
        rect.top() + HEADER + extra
    }

    /// Returns how much more room than one line they need.
    fn show_page_buttons(
        &mut self,
        ui: &Ui,
        rect: Rect,
        id: &str,
        shown: &Shown,
        theme: &Theme,
    ) -> f32 {
        let own_id = || id.to_owned();
        if let Some(job) = self.extensions.job(id) {
            let area = rect.with_max_x(rect.left() + 220.0).shrink2(vec2(0.0, 2.0));
            if show_progress(ui, area, ui.id(), job, theme) {
                self.actions.push(act(Request::Cancel(own_id())));
            }
            return 0.0;
        }
        let mut buttons = Vec::new();
        match self.extensions.store().get(id) {
            None => {
                let works = shown.verdict.support != Support::None;
                buttons.push(("Install", works, Request::Install(own_id())));
            }
            Some(extension) => {
                if is_incomplete(extension) {
                    buttons.push(("Install Again", true, Request::Install(own_id())));
                } else if self.newer_version(id).is_some() {
                    buttons.push(("Update", true, Request::Update(own_id())));
                }
                if extension.enabled && !extension.manifest.themes.is_empty() {
                    buttons.push(("Set Color Theme", true, Request::PickTheme(own_id())));
                }
                if extension.enabled && !extension.manifest.icon_themes.is_empty() {
                    buttons.push(("Set File Icon Theme", true, Request::PickIcons(own_id())));
                }
                let label = if extension.enabled {
                    "Disable"
                } else {
                    "Enable"
                };
                buttons.push((label, false, Request::Enable(own_id(), !extension.enabled)));
                buttons.push(("Uninstall", false, Request::Uninstall(own_id())));
            }
        }
        let mut corner = rect.min;
        for (label, primary, request) in buttons {
            let width = Text::new(theme.button_fg).width(ui.painter(), label) + 22.0;
            if corner.x > rect.left() && corner.x + width > rect.right() {
                corner = pos2(rect.left(), corner.y + rect.height() + 6.0);
            }
            let area = Rect::from_min_size(corner, vec2(width, rect.height()));
            corner.x += width + 8.0;
            if draw::button(ui, area, label, primary, theme).clicked() {
                self.actions.push(act(request));
            }
        }
        corner.y - rect.top()
    }

    fn show_page_body(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        focus: Id,
        shown: &mut Shown,
        scroll: &mut f32,
        theme: &Theme,
    ) {
        let is_wide = rect.width() > WIDE;
        let column = if is_wide { FACTS + MARGIN } else { 0.0 };
        let width = (rect.width() - 2.0 * MARGIN - column).max(80.0);
        let look = Look {
            theme,
            size: 14.0,
            code_size: 13.0,
            page: true,
        };
        let is_empty = shown.readme.is_empty();
        let height = if is_empty {
            20.0
        } else {
            shown.readme.measure(ui, width, &look).y
        };
        let content = height + 2.0 * MARGIN;
        let end = (content - rect.height()).max(0.0);
        *scroll -= draw::wheel(ui, rect).y;
        if ui.memory(|m| m.has_focus(focus)) {
            *scroll += scroll_keys(ui, focus, rect.height(), end);
        }
        *scroll = scroll.clamp(0.0, end);

        draw::region(ui, rect, "body", |ui| {
            let origin = pos2(
                rect.left() + MARGIN,
                (rect.top() + MARGIN - *scroll).round(),
            );
            if is_empty {
                let line = Rect::from_min_size(origin, vec2(width, 20.0));
                Text::new(theme.description).left(ui.painter(), line, "It has no description.");
            } else if let Some(link) = shown.readme.show(ui, origin, width, &look) {
                match link.strip_prefix('#') {
                    Some(name) => {
                        let place = shown.readme.anchor(name);
                        *scroll = place.map_or(*scroll, |y| (y + MARGIN - 8.0).clamp(0.0, end));
                    }
                    None => {
                        let address = resolve(&link, shown.repository.as_deref());
                        self.actions.extend(address.map(Action::OpenLink));
                    }
                }
            }
            if is_wide {
                let left = rect.right() - FACTS - MARGIN + 8.0;
                let area = Rect::from_min_max(pos2(left, rect.top() + MARGIN), rect.max);
                self.show_facts(ui, area.with_max_x(rect.right() - MARGIN), shown, theme);
            }
            let bar = Scrollbar {
                vertical: true,
                content,
                viewport: rect.height(),
            };
            let track = rect.with_min_x(rect.right() - 14.0);
            bar.show(ui, focus.with("scrollbar"), track, scroll, theme);
        });
    }

    fn show_facts(&mut self, ui: &Ui, rect: Rect, shown: &Shown, theme: &Theme) {
        let mut top = rect.top();
        let mut next = |height: f32| {
            let line = Rect::from_min_size(pos2(rect.left(), top), vec2(rect.width(), height));
            top += height;
            line
        };
        for (label, value) in &shown.facts {
            let area = next(LINE + 4.0);
            let (first, second) = area
                .with_max_y(area.top() + LINE)
                .split_top_bottom_at_fraction(0.5);
            Text::new(theme.description)
                .size(11.0)
                .left(ui.painter(), first, label);
            Text::new(theme.foreground)
                .size(12.0)
                .left(ui.painter(), second, value);
        }
        let on_market = shown.listing.as_ref().map(|listing| {
            let path = listing.id.replacen('.', "/", 1);
            ("Open VSX", format!("https://open-vsx.org/extension/{path}"))
        });
        let repository = shown
            .repository
            .clone()
            .map(|address| ("Repository", address));
        for (label, address) in repository.into_iter().chain(on_market) {
            let text = Text::new(theme.link).size(12.0);
            let line = next(22.0);
            let area = line.with_max_x(line.left() + text.width(ui.painter(), label));
            let response = ui.interact(area, ui.id().with(label), Sense::click());
            draw::name(&response, WidgetType::Link, label);
            text.left(ui.painter(), area.expand2(vec2(1.0, 0.0)), label);
            if response.hovered() {
                let y = area.center().y + 7.0;
                let stroke = egui::Stroke::new(1.0, theme.link);
                ui.painter().hline(area.x_range(), y, stroke);
            }
            let response = response.on_hover_cursor(CursorIcon::PointingHand);
            if response.on_hover_text(&address).clicked() {
                self.actions.push(Action::OpenLink(address));
            }
        }
    }
}

fn is_page(tab: &Tab, id: &str) -> bool {
    matches!(&tab.content, Content::Extension(known) if known.eq_ignore_ascii_case(id))
}

/// How far the keys that were pressed scroll.
pub(super) fn scroll_keys(ui: &Ui, focus: Id, page: f32, end: f32) -> f32 {
    let filter = EventFilter {
        vertical_arrows: true,
        ..Default::default()
    };
    ui.memory_mut(|m| m.set_focus_lock_filter(focus, filter));
    ui.input_mut(|i| {
        let mut pressed = |key| i.consume_key(Modifiers::NONE, key);
        let mut by = 0.0;
        for (key, distance) in [
            (Key::ArrowDown, LINE),
            (Key::ArrowUp, -LINE),
            (Key::PageDown, page - LINE),
            (Key::Space, page - LINE),
            (Key::PageUp, LINE - page),
            (Key::Home, -end),
            (Key::End, end),
        ] {
            if pressed(key) {
                by += distance;
            }
        }
        by
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_lead_out_of_the_readme() {
        let repository = Some("https://github.com/a/b.git");
        let cases = [
            ("https://example.com/x", Some("https://example.com/x")),
            ("mailto:a@b.c", Some("mailto:a@b.c")),
            (
                "./docs/a.md",
                Some("https://github.com/a/b/blob/HEAD/docs/a.md"),
            ),
            (
                "/LICENSE#mit:x",
                Some("https://github.com/a/b/blob/HEAD/LICENSE#mit:x"),
            ),
        ];
        for (link, address) in cases {
            assert_eq!(resolve(link, repository).as_deref(), address, "{link}");
        }
        assert_eq!(resolve("docs/a.md", None), None);
    }
}
