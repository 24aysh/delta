//! The Extensions view: what is installed, what is recommended and what a search finds.

use std::cell::OnceCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use egui::{Color32, Id, Key, Modifiers, Rect, Sense, Ui, WidgetType, pos2, vec2};

use super::app::{Action, App, Message, SideView};
use super::codicon;
use super::dialog::Dialog;
use super::draw::{self, IconButton, Input, Scrollbar, Text};
use super::extension_page::{Loaded, Page};
use super::file_icons;
use super::fonts;
use super::installer::{Job, Plan, Question, is_incomplete};
use super::marketplace::{Answer, Fetch, Market, RECOMMENDED, Recommended, Verdict};
use super::menu::{Menu, Row as MenuRow, item};
use super::pictures::Pictures;
use super::theme::Theme;
use crate::core::extension::{Installed, Store, Support};
use crate::core::registry::Listing;

const HEADER: f32 = 22.0;
const GROUP: f32 = 26.0;
const ROW: f32 = 82.0;
const ICON: f32 = 32.0;
const STAR: Color32 = Color32::from_rgb(0xFF, 0x8E, 0x00);
/// How often a progress bar moves.
const TICK: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Themes,
    FileIcons,
    Snippets,
    Languages,
}

/// What can be done with extensions. Most of it names one by its id.
#[derive(Clone, Debug)]
pub enum Request {
    Open(String),
    Install(String),
    Update(String),
    Cancel(String),
    Enable(String, bool),
    Uninstall(String),
    PickTheme(String),
    PickIcons(String),
    /// Shows the view with a filter.
    Browse(Filter),
}

/// Results from worker threads.
pub enum Event {
    Icons(PathBuf, Result<Box<file_icons::Loaded>>),
    /// For the market with this number.
    Market(u64, Answer),
    /// `None` if there is no newer version to update to.
    Prepared {
        question: Question,
        job: Arc<Job>,
        result: Result<Option<Arc<Plan>>>,
    },
    /// The folder of an extension is gone, or could not be deleted.
    Removed {
        id: String,
        result: std::io::Result<()>,
    },
    Installed {
        id: String,
        job: Arc<Job>,
        result: Result<Installed>,
        is_main: bool,
    },
    /// The newest versions by the id of the extension, `None` for those that Open VSX does not have.
    Newer {
        result: Result<Vec<(String, Option<String>)>>,
        asked_for: bool,
    },
    Details {
        id: String,
        result: Result<Box<Loaded>>,
    },
    Problem(String),
}

pub struct Extensions {
    dir: PathBuf,
    /// Read when it is needed first.
    store: OnceCell<Store>,
    /// File of the color theme in use, if it comes from an extension.
    pub theme_file: Option<PathBuf>,
    pub query: String,
    pub filter: Option<Filter>,
    pub focus: bool,
    closed: [bool; 2],
    /// Only there while the view is open.
    pub market: Option<Box<Market>>,
    markets: u64,
    /// Contents of the tabs of extensions, by the id in lower case.
    pub pages: HashMap<String, Page>,
    pub jobs: Vec<(String, Arc<Job>)>,
    /// Questions that wait until no other dialog is open.
    pub questions: VecDeque<Dialog>,
    pub checked_for_updates: bool,
}

impl Extensions {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            store: OnceCell::new(),
            theme_file: None,
            query: String::new(),
            filter: None,
            focus: false,
            closed: [false; 2],
            market: None,
            markets: 0,
            pages: HashMap::new(),
            jobs: Vec::new(),
            questions: VecDeque::new(),
            checked_for_updates: false,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn store(&self) -> &Store {
        self.store.get_or_init(|| Store::open(&self.dir))
    }

    /// Whether another window has changed what is installed.
    pub fn is_outdated(&self) -> bool {
        self.store.get().is_some_and(Store::is_outdated)
    }

    /// Reads what is installed again, the next time somebody needs it.
    pub fn reopen(&mut self) {
        self.store.take();
    }

    pub fn store_mut(&mut self) -> Option<&mut Store> {
        self.store();
        self.store.get_mut()
    }

    pub fn job(&self, id: &str) -> Option<&Arc<Job>> {
        let (_, job) = self
            .jobs
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(id))?;
        Some(job)
    }

    /// Whether the view shows results instead of the installed extensions.
    pub fn is_searching(&self) -> bool {
        self.filter.is_some() || !self.query.trim().is_empty()
    }

    /// Files with snippets for a language from all enabled extensions.
    pub fn snippet_files(&self, language: &str) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for extension in self.store().all().iter().filter(|e| e.enabled) {
            for snippets in &extension.manifest.snippets {
                let file = extension.dir.join(&snippets.path);
                let applies = snippets.language == language || snippets.language.is_empty();
                if applies && !files.contains(&file) {
                    files.push(file);
                }
            }
        }
        files
    }
}

/// One line of the view.
#[derive(Clone, Copy)]
enum Line {
    /// An installation that is running.
    Job(usize),
    Installed(usize),
    Recommended(&'static Recommended),
    Result(usize),
    Header(Section),
    Group(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Installed,
    Recommended,
}

impl Line {
    fn height(self) -> f32 {
        match self {
            Self::Header(_) => HEADER,
            Self::Group(_) => GROUP,
            _ => ROW,
        }
    }

    fn is_extension(self) -> bool {
        !matches!(self, Self::Header(_) | Self::Group(_))
    }
}

/// Where the picture of an extension comes from.
pub enum Picture<'a> {
    Address(&'a str),
    File(PathBuf),
    Missing,
}

/// What a row shows about an extension.
struct Row<'a> {
    id: &'a str,
    name: &'a str,
    publisher: &'a str,
    description: &'a str,
    listing: Option<&'a Listing>,
    picture: Picture<'a>,
    verdict: Option<&'a Verdict>,
    /// The check whether it works has failed.
    is_unknown: bool,
    installed: Option<&'a Installed>,
    update: Option<&'a str>,
    job: Option<&'a Job>,
    /// It is in the list of installed ones, where there is no need to say that it is.
    is_own: bool,
}

/// What came out of drawing the rows.
#[derive(Default)]
struct Out {
    actions: Vec<Action>,
    menu: Option<Menu>,
    fetches: Vec<Fetch>,
}

/// "1.2M", "45K" or "310".
pub fn short_count(n: u64) -> String {
    let short = |n: f64, unit: &str| {
        let digits = if n < 9.95 { 1 } else { 0 };
        format!("{n:.digits$}{unit}")
    };
    match n {
        0..1_000 => n.to_string(),
        1_000..999_500 => short(n as f64 / 1e3, "K"),
        _ => short(n as f64 / 1e6, "M"),
    }
}

pub fn act(request: Request) -> Action {
    Action::Extension(request)
}

/// What can be done with an installed extension.
pub fn manage_menu(extension: &Installed, update: Option<&str>) -> Vec<MenuRow> {
    let manifest = &extension.manifest;
    let id = || manifest.id.clone();
    let mut rows = Vec::new();
    if let Some(version) = update {
        rows.push(item(
            &format!("Update to v{version}"),
            act(Request::Update(id())),
        ));
        rows.push(None);
    }
    if extension.enabled && !manifest.themes.is_empty() {
        rows.push(item("Set Color Theme", act(Request::PickTheme(id()))));
    }
    if extension.enabled && !manifest.icon_themes.is_empty() {
        rows.push(item("Set File Icon Theme", act(Request::PickIcons(id()))));
    }
    if rows.last().is_some_and(Option::is_some) {
        rows.push(None);
    }
    let label = if extension.enabled {
        "Disable"
    } else {
        "Enable"
    };
    rows.extend([
        item(label, act(Request::Enable(id(), !extension.enabled))),
        item("Uninstall", act(Request::Uninstall(id()))),
        None,
        item("Copy Extension ID", Action::CopyText(id())),
    ]);
    rows
}

/// The picture of an installed extension.
fn own_picture(extension: &Installed) -> Picture<'static> {
    match &extension.manifest.icon {
        Some(icon) => Picture::File(extension.dir.join(icon)),
        None => Picture::Missing,
    }
}

/// Paints the picture of an extension, or a placeholder until there is one.
pub fn paint_picture(
    ui: &Ui,
    rect: Rect,
    picture: &Picture<'_>,
    pictures: &mut Pictures,
    theme: &Theme,
) {
    let painter = ui.painter();
    let is_painted = match picture {
        Picture::Address(address) => pictures.picture(painter, address, rect),
        Picture::File(file) => pictures.picture(painter, &file.to_string_lossy(), rect),
        Picture::Missing => false,
    };
    if !is_painted {
        painter.rect_filled(rect, 4.0, theme.foreground.gamma_multiply(0.08));
        let color = theme.foreground.gamma_multiply(0.45);
        draw::icon(
            painter,
            rect.center(),
            codicon::EXTENSIONS,
            rect.width() * 0.6,
            color,
        );
    }
}

/// How much is done, and a button to stop. Returns whether that was clicked.
pub fn show_progress(ui: &Ui, rect: Rect, id: Id, job: &Job, theme: &Theme) -> bool {
    ui.ctx().request_repaint_after(TICK);
    let button = rect.with_min_x(rect.right() - rect.height());
    let bar = rect.with_max_x(button.left() - 4.0);
    let painter = ui.painter();
    painter.rect_filled(bar, 3.0, theme.button2_bg);
    let label = match job.done() {
        Some(done) => {
            let filled = bar.with_max_x(bar.left() + bar.width() * done);
            painter.rect_filled(filled, 3.0, theme.progress.gamma_multiply(0.5));
            format!("{:.0}%", done * 100.0)
        }
        None => job.label.to_owned(),
    };
    Text::new(theme.button2_fg)
        .size(11.0)
        .center(painter, bar, &label);
    let cancel = ui.interact(button, id.with("cancel"), Sense::click());
    draw::name(&cancel, WidgetType::Button, "Cancel");
    if cancel.hovered() {
        ui.painter().rect_filled(button, 4.0, theme.toolbar_hover);
    }
    draw::icon(
        ui.painter(),
        button.center(),
        codicon::CLOSE,
        14.0,
        theme.icon,
    );
    cancel.on_hover_text("Cancel").clicked()
}

/// A small button at the right end of a row. Returns whether it was clicked, and its left edge.
fn row_button(
    ui: &Ui,
    right: f32,
    y: f32,
    id: Id,
    label: &str,
    main: bool,
    theme: &Theme,
) -> (bool, f32) {
    let text = Text::new(if main {
        theme.button_fg
    } else {
        theme.button2_fg
    })
    .size(11.0);
    let width = text.width(ui.painter(), label) + 14.0;
    let rect = Rect::from_min_max(pos2(right - width, y - 9.0), pos2(right, y + 9.0));
    let response = ui.interact(rect, id.with(label), Sense::click());
    draw::name(&response, WidgetType::Button, label);
    let fill = match (main, response.hovered()) {
        (true, true) => theme.button_hover,
        (true, false) => theme.button_bg,
        (false, true) => theme.button2_hover,
        (false, false) => theme.button2_bg,
    };
    ui.painter().rect_filled(rect, 3.0, fill);
    draw::outline(ui.painter(), rect, 3.0, theme.button_border);
    text.center(ui.painter(), rect, label);
    (response.clicked(), rect.left())
}

/// The sign and color for how much works.
pub fn verdict_mark(support: Support, theme: &Theme) -> (char, Color32) {
    match support {
        Support::Full | Support::Pack => (codicon::CHECK, theme.git_untracked),
        Support::Partial => (codicon::WARNING, theme.warning),
        Support::None => (codicon::ERROR, theme.description),
    }
}

impl Row<'_> {
    fn show(
        &self,
        ui: &Ui,
        rect: Rect,
        lit: bool,
        pictures: &mut Pictures,
        theme: &Theme,
        out: &mut Out,
    ) {
        let id = Id::new(("extension-row", self.id, self.is_own));
        let response = ui.interact(rect, id, Sense::click());
        draw::name(&response, WidgetType::Button, self.name);
        // Most of it is cut off in a narrow side bar.
        let response = response.on_hover_ui_at_pointer(|ui| {
            ui.strong(self.name);
            for text in [self.description, self.verdict.map_or("", |v| &v.text)] {
                if !text.is_empty() {
                    ui.label(text);
                }
            }
        });
        if lit {
            draw::row(ui.painter(), rect, theme.list_inactive_bg);
        } else if ui.rect_contains_pointer(rect) {
            draw::row(ui.painter(), rect, theme.list_hover);
        }
        let is_dim = self.verdict.is_some_and(|v| v.support == Support::None)
            || self.installed.is_some_and(|e| !e.enabled);
        let dim = |color: Color32| {
            if is_dim {
                color.gamma_multiply(0.55)
            } else {
                color
            }
        };
        let icon = Rect::from_min_size(rect.min + vec2(14.0, 11.0), vec2(ICON, ICON));
        paint_picture(ui, icon, &self.picture, pictures, theme);
        if is_dim {
            let bg = if lit {
                theme.list_inactive_bg
            } else {
                theme.side_bg
            };
            draw::fill(ui.painter(), icon, bg.gamma_multiply(0.5));
        }

        let line = |n: f32| {
            let top = rect.top() + 5.0 + n * 18.0;
            Rect::from_min_max(
                pos2(icon.right() + 10.0, top),
                pos2(rect.right() - 14.0, top + 18.0),
            )
        };
        let painter = ui.painter();
        let quiet = Text::new(dim(theme.description)).size(11.0);
        let first = line(0.0);
        let bold = Text::new(dim(theme.side_fg)).bold();
        // The name comes first: numbers are only there if it leaves room for them.
        let name_end = first.left() + bold.width(painter, self.name) + 8.0;
        let right = self.show_numbers(ui, first.with_min_x(name_end), quiet) - 8.0;
        bold.left(painter, first.with_max_x(right), self.name);
        let text = Text::new(dim(theme.side_fg)).size(12.0);
        text.left(painter, line(1.0), self.description);
        self.show_verdict(ui, line(2.0), quiet, theme);

        let last = line(3.0);
        let right = self.show_buttons(ui, last, id, theme, out) - 8.0;
        let area = last.with_max_x(right);
        let used = quiet.left(painter, area, self.publisher);
        if self.listing.is_some_and(|l| l.verified) && used.right() + 14.0 < right {
            let center = pos2(used.right() + 9.0, last.center().y);
            draw::icon(painter, center, codicon::VERIFIED, 12.0, dim(theme.link));
        }

        if response.clicked() {
            out.actions.push(act(Request::Open(self.id.to_owned())));
        }
        if response.secondary_clicked()
            && let (Some(extension), Some(pos)) = (self.installed, response.interact_pointer_pos())
        {
            out.menu = Some(Menu::at(pos, manage_menu(extension, self.update)));
        }
    }

    /// Version, or downloads and rating, at the right end of the first line, as far as they fit into
    /// `rect`. Returns the left edge.
    fn show_numbers(&self, ui: &Ui, rect: Rect, text: Text) -> f32 {
        let painter = ui.painter();
        if self.is_own {
            let Some(extension) = self.installed else {
                return rect.right();
            };
            let version = &extension.manifest.version;
            let label = match self.update {
                Some(new) => format!("v{version} → v{new}"),
                None => format!("v{version}"),
            };
            if text.width(painter, &label) > rect.width() {
                return rect.right();
            }
            return text.right(painter, rect, &label).left();
        }
        let Some(listing) = self.listing else {
            return rect.right();
        };
        let downloads = short_count(listing.downloads);
        let needed = text.width(painter, &downloads) + 16.0;
        if needed > rect.width() {
            return rect.right();
        }
        let mut right = rect.right();
        let rating = listing.rating.map(|rating| format!("{rating:.1}"));
        if let Some(rating) = rating
            && needed + text.width(painter, &rating) + 20.0 <= rect.width()
        {
            let used = text.right(painter, rect, &rating);
            let center = pos2(used.left() - 8.0, rect.center().y);
            draw::icon(painter, center, codicon::STAR_FULL, 11.0, STAR);
            right = used.left() - 20.0;
        }
        let used = text.right(painter, rect.with_max_x(right), &downloads);
        let center = pos2(used.left() - 9.0, rect.center().y);
        draw::icon(painter, center, codicon::CLOUD_DOWNLOAD, 13.0, text.color);
        used.left() - 16.0
    }

    /// Says before the installation what works.
    fn show_verdict(&self, ui: &Ui, rect: Rect, text: Text, theme: &Theme) {
        let painter = ui.painter();
        let Some(verdict) = self.verdict else {
            let hint = if self.is_unknown {
                "Could not check what works"
            } else {
                "Checking what works..."
            };
            text.left(painter, rect, hint);
            return;
        };
        let (glyph, color) = verdict_mark(verdict.support, theme);
        draw::icon(
            painter,
            pos2(rect.left() + 6.0, rect.center().y),
            glyph,
            12.0,
            color,
        );
        text.left(painter, rect.with_min_x(rect.left() + 16.0), &verdict.text);
    }

    /// Returns the left edge of the buttons.
    fn show_buttons(&self, ui: &Ui, rect: Rect, id: Id, theme: &Theme, out: &mut Out) -> f32 {
        let own_id = || self.id.to_owned();
        let y = rect.center().y;
        if let Some(job) = self.job {
            let area = Rect::from_min_max(
                pos2(rect.right() - 96.0, y - 9.0),
                pos2(rect.right(), y + 9.0),
            );
            if show_progress(ui, area, id, job, theme) {
                out.actions.push(act(Request::Cancel(own_id())));
            }
            return area.left();
        }
        let Some(extension) = self.installed else {
            let works = self.verdict.is_none_or(|v| v.support != Support::None);
            let (clicked, left) = row_button(ui, rect.right(), y, id, "Install", works, theme);
            if clicked {
                out.actions.push(act(Request::Install(own_id())));
            }
            return left;
        };
        let gear = Rect::from_center_size(pos2(rect.right() - 9.0, y), vec2(20.0, 20.0));
        let button = IconButton::new(codicon::GEAR, "Manage").salt(id.value() as usize);
        if button.show(ui, gear, theme).clicked() {
            let menu = Menu::at(gear.left_bottom(), manage_menu(extension, self.update));
            out.menu = Some(menu);
        }
        let mut left = gear.left() - 4.0;
        if is_incomplete(extension) {
            let (clicked, edge) = row_button(ui, left, y, id, "Install Again", true, theme);
            if clicked {
                out.actions.push(act(Request::Install(own_id())));
            }
            return edge;
        }
        if self.update.is_some() {
            let (clicked, edge) = row_button(ui, left, y, id, "Update", true, theme);
            if clicked {
                out.actions.push(act(Request::Update(own_id())));
            }
            left = edge - 6.0;
        }
        let state = match (extension.enabled, self.is_own) {
            (false, _) => "Disabled",
            (true, false) => "Installed",
            (true, true) => return left,
        };
        let text = Text::new(theme.description).size(11.0).italics(true);
        text.right(ui.painter(), rect.with_max_x(left), state)
            .left()
    }
}

impl App {
    pub(super) fn act_on_extension(&mut self, request: Request) {
        match request {
            Request::Open(id) => self.open_extension(&id),
            Request::Install(id) | Request::Update(id) => self.install(&id),
            Request::Cancel(id) => self.cancel_install(&id),
            Request::Enable(id, enabled) => self.enable_extension(&id, enabled),
            Request::Uninstall(id) => self.uninstall(&id),
            Request::PickTheme(id) => self.pick_theme(Some(&id)),
            Request::PickIcons(id) => self.pick_icon_theme(Some(&id)),
            Request::Browse(filter) => {
                self.extensions.query.clear();
                self.extensions.filter = Some(filter);
                if let Some(market) = &mut self.extensions.market {
                    market.search_soon(true);
                }
                self.show_side(SideView::Extensions);
            }
        }
    }

    pub(super) fn extension_event(&mut self, event: Event) {
        match event {
            Event::Icons(file, result) => self.icons_loaded(&file, result),
            Event::Removed { id, result } => self.removed(&id, result),
            Event::Market(born, answer) => {
                if let Some(market) = self.extensions.market.as_mut().filter(|m| m.born == born) {
                    market.answer(answer);
                }
            }
            Event::Prepared {
                question,
                job,
                result,
            } => self.prepared(question, &job, result),
            Event::Installed {
                id,
                job,
                result,
                is_main,
            } => self.installed(&id, &job, result, is_main),
            Event::Newer { result, asked_for } => self.found_versions(result, asked_for),
            Event::Details { id, result } => self.extension_loaded(&id, result),
            Event::Problem(problem) => self.error(problem),
        }
    }

    /// Whether an extension works, if something on the screen has told that already.
    pub(super) fn known_support(&self, id: &str) -> Option<Support> {
        let market = self.extensions.market.as_ref();
        let in_view = market.and_then(|m| m.verdicts.get(id)?.as_ref());
        Some(in_view.or_else(|| self.page_verdict(id))?.support)
    }

    /// The name of an extension, or its id until the name is known.
    pub(super) fn extension_name(&self, id: &str) -> String {
        let installed = self.extensions.store().get(id);
        let mut recommended = RECOMMENDED.iter().flat_map(|(_, all)| all.iter());
        let recommended = recommended.find(|r| r.id.eq_ignore_ascii_case(id));
        let market = self.extensions.market.as_ref();
        let result = market.and_then(|m| m.results.iter().find(|l| l.id == id));
        installed
            .map(|e| e.manifest.name.as_str())
            .or_else(|| recommended.map(|r| r.name))
            .or_else(|| result.map(|l| l.name.as_str()))
            .or_else(|| self.page_name(id))
            .unwrap_or(id)
            .to_owned()
    }

    /// Opens a link in the browser, which can take a moment to start.
    pub(super) fn open_link(&self, address: String) {
        self.spawn(move || {
            let problem = super::installer::open_link(&address).err()?;
            let event = Event::Problem(format!("{problem:#}"));
            Some(Message::Extension(Box::new(event)))
        });
    }

    /// Work that goes on whether the view is open or not. Called once per frame.
    pub(super) fn update_extensions(&mut self) {
        if !self.shows(SideView::Extensions) {
            self.extensions.market = None;
        }
        self.drop_unused_pages();
        if self.dialog.is_none() {
            self.dialog = self.extensions.questions.pop_front();
        }
    }

    /// The search field, which has the keyboard while the view is used.
    pub(super) fn extensions_id() -> Id {
        Id::new("extensions-search")
    }

    pub(super) fn show_extensions(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme.clone();
        let mut market = match self.extensions.market.take() {
            Some(market) => market,
            None => {
                self.extensions.markets += 1;
                let mut market = Box::new(Market::new(self.extensions.markets));
                if self.extensions.is_searching() {
                    market.search_soon(true);
                }
                self.check_for_updates(false);
                market
            }
        };
        let lines = self.extension_lines(&market);
        self.extension_keys(ui, &mut market, &lines);

        let (left, right) = (rect.left() + 12.0, rect.right() - 12.0);
        let input =
            Rect::from_min_max(pos2(left, rect.top() + 2.0), pos2(right, rect.top() + 28.0));
        let id = Self::extensions_id();
        // The keyboard would go back to the editor after a click on something else in the view.
        let is_clicked = ui.input(|i| i.pointer.any_click()) && ui.rect_contains_pointer(rect);
        if is_clicked && self.menu.is_none() {
            ui.memory_mut(|m| m.request_focus(id));
        }
        let mut query = std::mem::take(&mut self.extensions.query);
        let response = Input::new(id, "Search Extensions in Marketplace")
            .trailing(22.0)
            .show(ui, input, &mut query, &theme);
        if std::mem::take(&mut self.extensions.focus) {
            response.request_focus();
            super::search_view::select_all(ui, id, &query);
        }
        if response.changed() {
            market.search_soon(query.trim().is_empty());
        }
        if !query.is_empty() {
            let clear = Rect::from_center_size(
                pos2(input.right() - 14.0, input.center().y),
                vec2(20.0, 20.0),
            );
            let button = IconButton::new(codicon::CLOSE, "Clear Extensions Search");
            if button.show(ui, clear, &theme).clicked() {
                query.clear();
                market.search_soon(true);
                response.request_focus();
            }
        }
        self.extensions.query = query;
        let mut y = self.show_filters(ui, rect.with_min_y(input.bottom() + 6.0), &mut market);
        self.search_marketplace(&mut market);
        if let Some(wait) = market.wait() {
            ui.ctx().request_repaint_after(wait);
        }

        let progress = Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), 2.0));
        if market.loading {
            show_waiting(ui, progress, &theme);
        }
        y = progress.bottom() + 2.0;
        let mut body = rect.with_min_y(y);
        let is_searching = self.extensions.is_searching();
        let problem = if is_searching {
            market.error.clone()
        } else {
            market.problem.clone()
        };
        if let Some(problem) = problem
            && show_problem(ui, &mut body, &problem, &theme)
        {
            if is_searching {
                self.load_page(&mut market);
            } else {
                market.retry();
            }
        }
        if is_searching && lines.is_empty() {
            show_no_results(ui, body, &market, &theme);
        } else {
            self.show_extension_list(ui, body, &mut market, &lines);
        }
        self.extensions.market = Some(market);
    }

    /// Up and Down choose a row while the keyboard is in the search field, Enter opens it.
    fn extension_keys(&mut self, ui: &Ui, market: &mut Market, lines: &[Line]) {
        if !ui.memory(|m| m.has_focus(Self::extensions_id())) {
            return;
        }
        let rows: Vec<usize> = (0..lines.len())
            .filter(|i| lines[*i].is_extension())
            .collect();
        let current = market
            .selected
            .and_then(|line| rows.iter().position(|i| *i == line));
        let mut at = current.unwrap_or(0);
        let page = (ui.clip_rect().height() / ROW) as usize;
        let moved = draw::list_keys(ui, &mut at, rows.len(), page, false);
        let down = |ui: &Ui| ui.input(|i| i.key_pressed(Key::ArrowDown));
        if moved || (current.is_none() && down(ui)) {
            // The first press chooses the first row.
            market.selected = rows.get(if current.is_none() { 0 } else { at }).copied();
            if let Some(line) = market.selected {
                let top: f32 = lines[..line].iter().map(|l| l.height()).sum();
                let room = (ui.clip_rect().height() - 80.0).max(ROW);
                market.scroll = market.scroll.clamp((top + ROW - room).min(top), top);
            }
        }
        if !ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            return;
        }
        let id = market.selected.and_then(|line| match lines.get(line)? {
            Line::Job(i) => Some(self.extensions.jobs.get(*i)?.0.clone()),
            Line::Installed(i) => Some(self.extensions.store().all().get(*i)?.manifest.id.clone()),
            Line::Recommended(r) => Some(r.id.to_owned()),
            Line::Result(i) => Some(market.results.get(*i)?.id.clone()),
            _ => None,
        });
        match id {
            Some(id) => self.actions.push(act(Request::Open(id))),
            None => market.search_soon(true),
        }
    }

    /// The filters below the search field, in as many lines as they need. Returns where they end.
    fn show_filters(&mut self, ui: &Ui, rect: Rect, market: &mut Market) -> f32 {
        const HEIGHT: f32 = 20.0;
        let theme = self.theme.clone();
        let text = Text::new(theme.side_fg).size(11.0);
        // Some themes have no border here.
        let faint = theme.side_fg.gamma_multiply(0.06);
        let mut corner = pos2(rect.left() + 12.0, rect.top());
        for filter in Filter::ALL {
            let width = text.width(ui.painter(), filter.label()) + 16.0;
            if corner.x + width > rect.right() - 12.0 {
                corner = pos2(rect.left() + 12.0, corner.y + HEIGHT + 4.0);
            }
            let chip = Rect::from_min_size(corner, vec2(width, HEIGHT));
            corner.x += width + 4.0;
            let is_on = self.extensions.filter == Some(filter);
            let response = ui.interact(
                chip,
                Id::new(("extensions-filter", filter.label())),
                Sense::click(),
            );
            draw::name(&response, WidgetType::Button, filter.label());
            let (fill, border, color) = match (is_on, response.hovered()) {
                (true, _) => (
                    theme.option_active_bg,
                    theme.option_active_border,
                    theme.foreground,
                ),
                (false, true) => (theme.toolbar_hover, theme.input_border, theme.side_fg),
                (false, false) => (faint, theme.input_border, theme.side_fg),
            };
            ui.painter().rect_filled(chip, 10.0, fill);
            draw::outline(ui.painter(), chip, 10.0, border);
            Text { color, ..text }.center(ui.painter(), chip, filter.label());
            if response.clicked() {
                self.extensions.filter = (!is_on).then_some(filter);
                market.search_soon(true);
            }
        }
        corner.y + HEIGHT + 4.0
    }

    fn extension_lines(&self, market: &Market) -> Vec<Line> {
        if self.extensions.is_searching() {
            return self.result_lines(market);
        }
        let mut lines = vec![Line::Header(Section::Installed)];
        if !self.extensions.closed[0] {
            // Updates are shown in the row of the installed extension.
            let is_new = |id: &str| self.extensions.store().get(id).is_none();
            let jobs = self.extensions.jobs.iter().enumerate();
            lines.extend(
                jobs.filter(|(_, (id, _))| is_new(id))
                    .map(|(i, _)| Line::Job(i)),
            );
            lines.extend((0..self.extensions.store().all().len()).map(Line::Installed));
        }
        lines.push(Line::Header(Section::Recommended));
        if !self.extensions.closed[1] {
            for (group, all) in RECOMMENDED {
                lines.push(Line::Group(group));
                lines.extend(all.iter().map(Line::Recommended));
            }
        }
        lines
    }

    /// What was found. A filter without a query starts with the recommendations.
    fn result_lines(&self, market: &Market) -> Vec<Line> {
        let filter = self.extensions.filter;
        let is_typed = !self.extensions.query.trim().is_empty();
        let known = filter
            .filter(|_| !is_typed)
            .map_or(&[][..], Filter::recommended);
        let results = market.results.iter().enumerate();
        let results = results.filter(|(_, listing)| {
            let verdict = market.verdicts.get(&listing.id).and_then(Option::as_ref);
            // Open VSX puts file icons and color themes into the same category.
            filter.is_none_or(|f| f.fits(verdict)) && known.iter().all(|r| r.id != listing.id)
        });
        let results = results.map(|(i, _)| Line::Result(i));
        if known.is_empty() {
            return results.collect();
        }
        let mut lines = vec![Line::Group("Recommended")];
        lines.extend(known.iter().map(Line::Recommended));
        lines.push(Line::Group("More on Open VSX"));
        lines.extend(results);
        lines
    }

    fn show_extension_list(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        market: &mut Market,
        lines: &[Line],
    ) {
        let theme = self.theme.clone();
        let content: f32 = lines.iter().map(|l| l.height()).sum();
        market.scroll -= draw::wheel(ui, rect).y;
        market.scroll = market.scroll.clamp(0.0, (content - rect.height()).max(0.0));
        let mut out = Out::default();
        let mut toggled = None;
        draw::region(ui, rect, "extensions", |ui| {
            let mut top = rect.top() - market.scroll;
            for (i, line) in lines.iter().enumerate() {
                let area = Rect::from_min_size(
                    pos2(rect.left(), top.round()),
                    vec2(rect.width(), line.height()),
                );
                top = area.top() + line.height();
                if area.bottom() < rect.top() || area.top() > rect.bottom() {
                    continue;
                }
                match line {
                    Line::Header(section) => {
                        if self.show_section_header(ui, area, *section, i > 0) {
                            toggled = Some(*section);
                        }
                    }
                    Line::Group(name) => {
                        let area = Rect::from_min_max(area.min + vec2(14.0, 4.0), area.max);
                        Text::new(theme.description).size(11.0).bold().left(
                            ui.painter(),
                            area,
                            name,
                        );
                    }
                    _ => {
                        let lit = market.selected == Some(i);
                        self.show_extension_row(ui, area, *line, lit, market, &mut out);
                    }
                }
            }
            let bar = Scrollbar {
                vertical: true,
                content,
                viewport: rect.height(),
            };
            let track = rect.with_min_x(rect.right() - 10.0);
            bar.show(
                ui,
                Id::new("extensions-scrollbar"),
                track,
                &mut market.scroll,
                &theme,
            );
        });
        if let Some(section) = toggled {
            let closed = &mut self.extensions.closed[section as usize];
            *closed = !*closed;
        }
        let is_near_end = market.scroll + rect.height() + 3.0 * ROW > content;
        if self.extensions.is_searching() && market.has_more() && is_near_end {
            self.load_page(market);
        }
        for fetch in out.fetches {
            self.fetch(market, fetch);
        }
        self.actions.append(&mut out.actions);
        if out.menu.is_some() {
            self.menu = out.menu;
        }
    }

    fn show_section_header(&self, ui: &Ui, rect: Rect, section: Section, border: bool) -> bool {
        let theme = &self.theme;
        let title = match section {
            Section::Installed => "INSTALLED",
            Section::Recommended => "RECOMMENDED",
        };
        let response = ui.interact(rect, Id::new(("extensions-section", title)), Sense::click());
        draw::name(&response, WidgetType::CollapsingHeader, title);
        let closed = self.extensions.closed[section as usize];
        let glyph = if closed {
            codicon::CHEVRON_RIGHT
        } else {
            codicon::CHEVRON_DOWN
        };
        let painter = ui.painter();
        draw::icon(
            painter,
            pos2(rect.left() + 12.0, rect.center().y),
            glyph,
            16.0,
            theme.icon,
        );
        let area = rect.with_min_x(rect.left() + 22.0);
        Text::new(theme.side_fg)
            .size(11.0)
            .bold()
            .left(painter, area, title);
        if border {
            draw::border_top(painter, rect, theme.side_section_border);
        }
        if section == Section::Installed {
            let count = self.extensions.store().all().len();
            super::search_view::badge(ui, rect, &count.to_string(), theme);
        }
        response.clicked()
    }

    fn show_extension_row(
        &self,
        ui: &Ui,
        rect: Rect,
        line: Line,
        lit: bool,
        market: &mut Market,
        out: &mut Out,
    ) {
        let Market {
            pictures,
            listings,
            verdicts,
            results,
            ..
        } = market;
        let store = self.extensions.store();
        let mut row = match line {
            Line::Job(i) => {
                let Some((id, job)) = self.extensions.jobs.get(i) else {
                    return;
                };
                let listing = results.iter().find(|l| l.id == *id);
                Row {
                    name: &job.name,
                    publisher: id.split('.').next().unwrap_or_default(),
                    is_own: true,
                    ..Row::from_market(id, listing.or_else(|| listings.get(id.as_str())), verdicts)
                }
            }
            Line::Installed(i) => {
                let Some(extension) = store.all().get(i) else {
                    return;
                };
                let manifest = &extension.manifest;
                if !verdicts.contains_key(&manifest.id) {
                    verdicts.insert(manifest.id.clone(), Some(Verdict::of_installed(extension)));
                }
                Row {
                    id: &manifest.id,
                    name: &manifest.name,
                    publisher: &manifest.publisher,
                    description: &manifest.description,
                    listing: None,
                    picture: own_picture(extension),
                    verdict: verdicts.get(&manifest.id).and_then(Option::as_ref),
                    is_unknown: false,
                    installed: Some(extension),
                    update: None,
                    job: None,
                    is_own: true,
                }
            }
            Line::Recommended(known) => {
                if !verdicts.contains_key(known.id) {
                    verdicts.insert(known.id.to_owned(), Some(known.verdict()));
                }
                let listing = listings.get(known.id);
                if listing.is_none() {
                    out.fetches.push(Fetch::Listing(known.id.to_owned()));
                }
                let mut row = Row::from_market(known.id, listing, verdicts);
                (row.name, row.description) = (known.name, known.description);
                row.publisher = known.publisher();
                row
            }
            Line::Result(i) => {
                let Some(listing) = results.get(i) else {
                    return;
                };
                if !verdicts.contains_key(&listing.id) {
                    out.fetches.push(Fetch::Manifest(listing.id.clone()));
                }
                Row::from_market(&listing.id, Some(listing), verdicts)
            }
            Line::Header(_) | Line::Group(_) => return,
        };
        row.installed = row.installed.or_else(|| store.get(row.id));
        row.update = row.installed.and_then(|_| self.newer_version(row.id));
        row.job = self.extensions.job(row.id).map(|job| &**job);
        match &row.picture {
            Picture::Address(address) if !pictures.has(address) => {
                out.fetches.push(Fetch::Icon((*address).to_owned()));
            }
            Picture::File(file) if !pictures.has(&file.to_string_lossy()) => {
                out.fetches.push(Fetch::IconFile(file.clone()));
            }
            _ => {}
        }
        row.show(ui, rect, lit, pictures, &self.theme, out);
    }
}

impl<'a> Row<'a> {
    fn from_market(
        id: &'a str,
        listing: Option<&'a Listing>,
        verdicts: &'a HashMap<String, Option<Verdict>>,
    ) -> Self {
        let verdict = verdicts.get(id);
        let icon = listing.and_then(|l| l.icon.as_deref());
        Self {
            id,
            name: listing.map_or("", |l| &l.name),
            publisher: listing.map_or("", |l| &l.publisher),
            description: listing.map_or("", |l| &l.description),
            listing,
            picture: icon.map_or(Picture::Missing, Picture::Address),
            verdict: verdict.and_then(Option::as_ref),
            is_unknown: verdict.is_some_and(Option::is_none),
            installed: None,
            update: None,
            job: None,
            is_own: false,
        }
    }
}

fn show_no_results(ui: &Ui, rect: Rect, market: &Market, theme: &Theme) {
    let text = match (&market.error, market.is_busy()) {
        (Some(_), _) => return,
        (None, true) => "Searching...",
        (None, false) => "No extensions found.",
    };
    let line = Rect::from_min_size(rect.min + vec2(20.0, 8.0), vec2(rect.width() - 40.0, 20.0));
    Text::new(theme.side_fg).left(ui.painter(), line, text);
}

/// A line that runs along while something loads.
fn show_waiting(ui: &Ui, rect: Rect, theme: &Theme) {
    ui.ctx().request_repaint_after(Duration::from_millis(33));
    let time = ui.input(|i| i.time);
    let at = (time * 0.7).fract() as f32;
    let width = rect.width() * 0.25;
    let left = rect.left() - width + at * (rect.width() + width);
    let part = Rect::from_min_size(pos2(left, rect.top()), vec2(width, rect.height()));
    draw::fill(ui.painter(), part.intersect(rect), theme.progress);
}

/// Shows why something could not be loaded and takes that space from `rect`. Returns whether to
/// try again.
pub fn show_problem(ui: &mut Ui, rect: &mut Rect, problem: &str, theme: &Theme) -> bool {
    let text = Text::new(theme.side_fg);
    let mut job = egui::text::LayoutJob::default();
    job.append(problem, 0.0, text.format());
    job.wrap.max_width = rect.width() - 62.0;
    job.wrap.max_rows = 8;
    fonts::note_text(&job.text);
    let galley = ui.painter().layout_job(job);
    let top = rect.top() + 8.0;
    draw::icon(
        ui.painter(),
        pos2(rect.left() + 26.0, top + 8.0),
        codicon::WARNING,
        16.0,
        theme.warning,
    );
    let height = galley.size().y;
    ui.painter()
        .galley(pos2(rect.left() + 42.0, top), galley, theme.side_fg);
    let button = Rect::from_min_size(
        pos2(rect.left() + 42.0, top + height + 10.0),
        vec2(72.0, 24.0),
    );
    rect.min.y = button.bottom() + 12.0;
    draw::button(ui, button, "Retry", true, theme).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_short() {
        let cases = [
            (310, "310"),
            (1_000, "1.0K"),
            (45_230, "45K"),
            (999_499, "999K"),
            (999_500, "1.0M"),
            (7_217_140, "7.2M"),
            (44_164_802, "44M"),
        ];
        for (n, text) in cases {
            assert_eq!(short_count(n), text);
        }
    }
}
