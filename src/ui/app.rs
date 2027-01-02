//! Application state, the frame loop and communication with worker threads.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::Result;
use egui::{Context, Id, Rect, Ui, ViewportCommand, pos2, vec2};
use notify::Watcher as _;

use super::backups::Backups;
use super::commands::Cmd;
use super::dialog::{Dialog, Then};
use super::document::{Content, DiffView, DocId, Document, Group, Reveal, Tab, Tick, View};
use super::editor_view::Clipboard;
use super::explorer::Explorer;
use super::extensions::{self, Extensions};
use super::file_icons::FileIcons;
use super::find_widget::FindWidget;
use super::grid::Metrics;
use super::inertia::Inertia;
use super::keymap::{Keymap, Stroke};
use super::language::Languages;
use super::markdown::Parsed;
use super::menu::Menu;
use super::panel::{Panel, ShellsFor};
use super::preview::{Preview, previewed};
use super::problems::Problems;
use super::python::{self, Python};
use super::quick::{Found, Quick};
use super::scm::Scm;
use super::search_view::{Replaced, SearchView};
use super::snippets::Snippets;
use super::terminal::Look;
use super::theme::{self, Theme};
use super::toasts::{Severity, Toasts};
use super::{chrome, draw, fonts, terminal_view, window};
use crate::core::backup::Backup;
use crate::core::buffer::{Eol, Selection};
use crate::core::diff;
use crate::core::editing::Indent;
use crate::core::files::{self, Scanned};
use crate::core::git::{self, FileState, Status};
use crate::core::python::Interpreter;
use crate::core::settings::{AutoSave, OpenFiles, Paths, Settings, State};
use crate::core::shell::Profile;
use crate::core::snippet::Snippet;
use crate::core::workspace_search::FileHits;
use crate::lsp::{Client, CodeAction, Event};

/// What to open at startup.
#[derive(Clone, Debug)]
pub struct Launch {
    pub folder: Option<PathBuf>,
    /// Files with an optional one-based line and column.
    pub files: Vec<(PathBuf, Option<(usize, usize)>)>,
    /// Start empty instead of reopening the last folder.
    pub fresh: bool,
    pub paths: Paths,
}

/// Results from worker threads.
pub enum Message {
    Fonts(fonts::SystemFonts),
    /// Installed monospace fonts, to choose the value of a setting from.
    FontFamilies(&'static str, Vec<String>),
    /// For the folder with this path.
    Watcher(PathBuf, Result<notify::RecommendedWatcher>),
    FilesChanged(Vec<PathBuf>),
    SettingsWatcher(notify::RecommendedWatcher),
    SettingsChanged(Vec<PathBuf>),
    Git(Result<Option<Status>>),
    Head(DocId, Option<String>),
    GitDone(&'static str, Result<()>),
    Branches(Result<Vec<String>>),
    Diff {
        path: PathBuf,
        staged: bool,
        old: String,
        new: String,
        rows: Vec<diff::Row>,
    },
    /// Text that an earlier process could not save, with the files it is in.
    Rescued(Vec<(String, Backup)>),
    /// Unsaved text was copied, in these versions.
    BackedUp(Vec<(DocId, u64)>, Result<()>),
    /// Files that are not open were changed, with the sentence that says so.
    Written(Result<String>),
    /// Replacing in files is done.
    Replaced(Replaced),
    /// The change bars of a document.
    Compared(DocId, Vec<diff::Change>),
    /// What is in the folders of the explorer now.
    Listed(Scanned),
    Index(PathBuf, Vec<String>),
    Hits(u64, FileHits),
    SearchDone(u64, Result<bool>),
    PickedFiles(Vec<PathBuf>),
    PickedFolder(PathBuf),
    PickedSave(DocId, Option<PathBuf>),
    Trashed(PathBuf, Result<()>),
    /// Snippets of a language, with the problems found in their files.
    Snippets(&'static str, Vec<Snippet>, Vec<String>),
    ServerStarted(u64, Result<Box<Client>, String>),
    Server(u64, Event),
    /// The Python interpreter for some files.
    Interpreter(python::Place, Option<Interpreter>),
    /// Interpreters to choose from, and which of them is in use.
    Interpreters(Vec<Interpreter>, Option<usize>),
    PickedInterpreter(Result<PathBuf, String>),
    /// The shells of this computer.
    Shells(ShellsFor, Vec<Profile>),
    /// Places to choose from, with a hint that says what they are.
    Places(&'static str, Vec<Found>),
    Extension(Box<extensions::Event>),
    /// The text of the preview in a tab.
    Preview(u64, Box<Parsed>),
}

/// Things the interface asks for; carried out after the frame has been drawn.
#[derive(Clone, Debug)]
pub enum Action {
    Run(Cmd),
    Open {
        path: PathBuf,
        preview: bool,
    },
    OpenAt {
        path: PathBuf,
        line: usize,
        columns: std::ops::Range<usize>,
        preview: bool,
    },
    OpenToSide(PathBuf),
    OpenFolder(PathBuf),
    ActivateTab {
        group: usize,
        index: usize,
    },
    CloseTab(u64),
    CloseOthers {
        group: usize,
        tab: u64,
    },
    CloseRight {
        group: usize,
        tab: u64,
    },
    PinTab {
        group: usize,
        tab: u64,
    },
    NewFileIn(PathBuf),
    NewFolderIn(PathBuf),
    Rename(PathBuf),
    Delete(PathBuf),
    CopyText(String),
    RevealInManager(PathBuf),
    TerminalAt(PathBuf),
    FindInFolder(PathBuf),
    Goto {
        line: usize,
        column: usize,
    },
    SetLanguage(&'static str),
    SetEol(Eol),
    SetIndent(Indent),
    SetTheme(Arc<str>),
    /// By id; an empty one stands for no icons.
    SetIconTheme(Arc<str>),
    Extension(extensions::Request),
    /// Opens the browser.
    OpenLink(String),
    SetSetting(&'static str, serde_json::Value),
    /// For the open folder.
    SelectInterpreter(PathBuf),
    BrowseInterpreter,
    /// With a shell that is named like in the setting.
    NewTerminal(String),
    RunFile(PathBuf),
    Checkout(String),
    CreateBranch(String),
    /// Starts a rule for a command in `keybindings.json`.
    BindKey(Cmd),
    InsertSnippet(Arc<str>),
    EditSnippets {
        path: PathBuf,
        language: Option<&'static str>,
    },
    RenameSymbol(String),
    /// Something that a language server, given by its number, offered to do.
    /// It belongs to the text of these versions.
    Fix(u64, Rc<CodeAction>, Rc<[(DocId, u64)]>),
    Stage(Vec<PathBuf>),
    Unstage(Vec<PathBuf>),
    Discard(Vec<PathBuf>),
    OpenDiff {
        path: PathBuf,
        staged: bool,
    },
    TerminalCopy,
    TerminalPaste,
    FocusEditor,
}

/// The part of the window that gets the keyboard back when a popup closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Editor,
    Terminal,
    Explorer,
    Extensions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideView {
    Explorer,
    Search,
    Scm,
    Extensions,
}

/// A place in a file, for Go Back and Go Forward.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub path: PathBuf,
    pub offset: usize,
}

pub struct App {
    pub(super) theme: Rc<Theme>,
    /// System preference that the current theme was chosen for.
    system_theme: Option<egui::Theme>,
    /// Terminal that the code runner uses.
    pub(super) run_terminal: Option<u64>,
    pub(super) settings: Settings,
    inertia: Inertia,
    pub(super) paths: Paths,
    pub(super) state: State,

    pub(super) docs: HashMap<DocId, Document>,
    pub(super) groups: Vec<Group>,
    pub(super) active_group: usize,
    pub(super) group_weights: Vec<f32>,
    pub(super) closed: Vec<PathBuf>,
    pub(super) back: Vec<Place>,
    pub(super) forward: Vec<Place>,
    pub(super) clipboard: Clipboard,
    pub(super) snippets: Snippets,
    pub(super) languages: Languages,
    pub(super) python: Python,
    pub(super) problems: Problems,
    pub(super) extensions: Extensions,
    pub(super) file_icons: FileIcons,
    next_id: u64,

    pub(super) root: Option<PathBuf>,
    pub(super) index: Vec<String>,
    pub(super) git: Option<Status>,
    pub(super) git_states: HashMap<PathBuf, FileState>,
    /// The folders of the explorer are being read, and have to be read once more after that.
    explorer_busy: bool,
    explorer_again: bool,
    index_busy: bool,
    index_again: bool,
    git_busy: bool,
    git_again: bool,
    watcher: Option<notify::RecommendedWatcher>,
    /// Notices when other programs change the settings.
    settings_watcher: Option<notify::RecommendedWatcher>,
    settings_changed: Option<Instant>,
    /// `settings.json` and `keybindings.json` as they were last read.
    /// What the file with the state had when it was last read or written.
    known_state: State,
    pub(super) backups: Backups,
    /// Old programs of the run button were deleted already.
    pub(super) cleaned_builds: bool,
    known_settings: [String; 2],
    files_changed: Option<Instant>,
    /// Files that changed on disk since the language servers were last told.
    changed_paths: Vec<PathBuf>,

    pub(super) sidebar_visible: bool,
    pub(super) side_view: SideView,
    pub(super) explorer: Explorer,
    pub(super) search: SearchView,
    pub(super) scm: Scm,
    pub(super) panel: Panel,
    pub(super) find: FindWidget,
    pub(super) quick: Option<Quick>,
    pub(super) menu: Option<Menu>,
    /// Left edges of the menu bar buttons, for moving between menus with the keyboard.
    pub(super) menu_bar_x: Vec<f32>,
    pub(super) menu_bar_hovered: bool,
    pub(super) dialog: Option<Dialog>,
    pub(super) pending_save: Option<(Vec<DocId>, Then)>,
    pub(super) toasts: Toasts,
    pub(super) output: Vec<String>,
    pub(super) status_note: Option<(String, Instant)>,

    pub(super) keymap: Keymap,
    /// The first half of a chord that waits for the second.
    pub(super) chord: Option<Stroke>,
    /// A paste came for the V that is being pressed.
    pub(super) pasted: bool,
    /// How far back Ctrl+Tab went while Ctrl is held.
    pub(super) cycling: Option<usize>,
    /// Whether the side bar, the panel and full screen were on before Zen Mode.
    pub(super) zen: Option<(bool, bool, bool)>,
    pub(super) escaped_at: Option<Instant>,
    /// The next paste event answers a click on Paste in the terminal menu.
    pub(super) paste_to_terminal: bool,
    pub(super) focus: Focus,
    pub(super) want_focus: Option<Id>,
    pub(super) actions: Vec<Action>,
    pub(super) editor_metrics: Metrics,
    pub(super) terminal_metrics: Metrics,
    cjk_loaded: bool,
    pub(super) was_focused: bool,
    quitting: bool,
    title: String,

    pub(super) ctx: Context,
    pub(super) tx: Sender<Message>,
    rx: Receiver<Message>,
}

impl App {
    pub fn new(ctx: &Context, launch: Launch) -> Self {
        ctx.set_fonts(fonts::definitions(&fonts::SystemFonts::default()));
        ctx.options_mut(|o| {
            o.zoom_with_keyboard = false;
            o.quit_shortcuts.clear();
        });
        let settings_text = launch.paths.read_settings();
        let settings = match &settings_text {
            Ok(text) => Settings::parse(text).map_err(|e| format!("{e:#}")),
            Err(e) => Err(format!("{e:#}")),
        };
        let (settings, problem) = match settings {
            Ok(settings) => (settings, None),
            Err(e) => (Settings::default(), Some(e)),
        };
        let state = State::load(&launch.paths.state);
        let known_state = state.clone();
        let (tx, rx) = channel();
        // Real values follow in the first frame, once the fonts are in place.
        let placeholder = Metrics::placeholder();
        let mut app = Self {
            theme: Rc::new(Theme::load(&theme::THEMES[0])),
            system_theme: None,
            run_terminal: None,
            panel: Panel::new(state.panel_height),
            explorer: Explorer::new(state.sidebar_width),
            settings,
            inertia: Inertia::default(),
            paths: launch.paths.clone(),
            state,
            known_state,
            docs: HashMap::new(),
            groups: vec![Group::default()],
            active_group: 0,
            group_weights: vec![1.0],
            closed: Vec::new(),
            back: Vec::new(),
            forward: Vec::new(),
            clipboard: Clipboard::default(),
            snippets: Snippets::default(),
            languages: Languages::default(),
            python: Python::default(),
            problems: Problems::default(),
            extensions: Extensions::new(&launch.paths.extensions),
            file_icons: FileIcons::default(),
            next_id: 1,
            root: None,
            index: Vec::new(),
            git: None,
            git_states: HashMap::new(),
            explorer_busy: false,
            explorer_again: false,
            index_busy: false,
            index_again: false,
            git_busy: false,
            git_again: false,
            watcher: None,
            settings_watcher: None,
            settings_changed: None,
            backups: Backups::new(&launch.paths.backups),
            cleaned_builds: false,
            known_settings: [settings_text.unwrap_or_default(), String::new()],
            files_changed: None,
            changed_paths: Vec::new(),
            sidebar_visible: true,
            side_view: SideView::Explorer,
            search: SearchView::default(),
            scm: Scm::default(),
            find: FindWidget::default(),
            quick: None,
            menu: None,
            menu_bar_x: Vec::new(),
            menu_bar_hovered: false,
            dialog: None,
            pending_save: None,
            toasts: Toasts::default(),
            output: Vec::new(),
            status_note: None,
            keymap: Keymap::default(),
            chord: None,
            pasted: false,
            cycling: None,
            zen: None,
            escaped_at: None,
            paste_to_terminal: false,
            focus: Focus::Editor,
            want_focus: None,
            actions: Vec::new(),
            editor_metrics: placeholder.clone(),
            terminal_metrics: placeholder,
            cjk_loaded: false,
            was_focused: true,
            quitting: false,
            title: String::new(),
            ctx: ctx.clone(),
            tx,
            rx,
        };
        app.apply_theme();
        app.set_icon_theme(&app.settings.icon_theme.clone());
        app.load_keymap();
        app.load_fonts(false);
        // Parsing the bundled grammars takes a moment; do it before a file needs them.
        std::thread::spawn(|| {
            crate::core::syntax::grammars();
        });
        if let Some(problem) = problem {
            app.error(problem);
        }
        app.open_launch(launch);
        app.rescue_text();
        app.watch_settings();
        app
    }

    fn open_launch(&mut self, launch: Launch) {
        let last = self.state.last_folder.clone().filter(|p| p.is_dir());
        let reopen = launch.folder.is_none() && launch.files.is_empty() && !launch.fresh;
        let folder = launch.folder.or(if reopen { last } else { None });
        if let Some(folder) = folder {
            self.set_folder(Some(folder));
        }
        for (path, position) in launch.files {
            if !path.exists() {
                let id = self.new_id();
                let doc = Document::missing(id, &path, &self.settings);
                self.docs.insert(id, doc);
                self.show_doc(id, false);
                continue;
            }
            self.open_path(&path, false);
            if let Some((line, column)) = position {
                self.goto(line, column);
            }
        }
        if self.groups.iter().all(|g| g.tabs.is_empty()) {
            self.open_welcome();
        }
    }

    // ----- small helpers ------------------------------------------------------------------------

    pub(super) fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Runs `job` on its own thread and delivers its message to the interface.
    pub(super) fn spawn(&self, job: impl FnOnce() -> Option<Message> + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            if let Some(message) = job() {
                // Nobody listens anymore once the window is closing.
                drop(tx.send(message));
                ctx.request_repaint();
            }
        });
    }

    /// Keeps the change bars next to the line numbers up to date.
    fn update_changes(&mut self) {
        let mut due = Vec::new();
        for doc in self.docs.values_mut() {
            match doc.tick() {
                Tick::Idle => {}
                Tick::Wait(wait) => self.ctx.request_repaint_after(wait),
                Tick::Compare(head, text) => due.push((doc.id, head, text)),
            }
        }
        for (id, head, text) in due {
            self.spawn(move || {
                let changes = diff::changes(&head, &text.to_string());
                Some(Message::Compared(id, changes))
            });
        }
    }

    pub(super) fn log(&mut self, source: &str, text: &str) {
        self.output.push(format!("[{source}] {text}"));
        if self.output.len() > 2_000 {
            self.output.drain(..500);
        }
    }

    pub(super) fn error(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.log("error", &text);
        self.toasts.push(Severity::Error, text);
    }

    pub(super) fn notify(&mut self, text: impl Into<String>) {
        self.toasts.push(Severity::Info, text.into());
    }

    pub(super) fn note(&mut self, text: impl Into<String>) {
        self.status_note = Some((text.into(), Instant::now()));
    }

    pub(super) fn editor_id(tab: u64) -> Id {
        Id::new(("editor", tab))
    }

    pub(super) fn terminal_id(terminal: u64) -> Id {
        Id::new(("terminal", terminal))
    }

    pub(super) fn explorer_id() -> Id {
        Id::new("explorer-tree")
    }

    pub(super) fn focus_editor(&mut self) {
        self.focus = Focus::Editor;
        self.want_focus = self.active_tab().map(|t| Self::editor_id(t.id));
    }

    // ----- settings and appearance --------------------------------------------------------------

    pub(super) fn apply_theme(&mut self) {
        self.system_theme = self.ctx.system_theme();
        self.set_theme(&self.wanted_theme());
    }

    /// Name of the color theme that the settings ask for.
    pub(super) fn wanted_theme(&self) -> String {
        match self
            .system_theme
            .filter(|_| self.settings.detect_color_scheme)
        {
            Some(egui::Theme::Light) => self.settings.light_theme.clone(),
            Some(egui::Theme::Dark) => self.settings.dark_theme.clone(),
            None => self.settings.color_theme.clone(),
        }
    }

    pub(super) fn set_theme(&mut self, name: &str) {
        self.theme = Rc::new(self.load_theme(name));
        let light = !self.theme.dark;
        self.panel.set_colors(&terminal_view::colors(&self.theme));
        for doc in self.docs.values_mut() {
            doc.highlighter.reset(&doc.buffer);
        }
        for tab in self.groups.iter_mut().flat_map(|g| &mut g.tabs) {
            if let Content::Diff(diff) = &mut tab.content {
                for side in [&mut diff.old, &mut diff.new] {
                    side.highlighter.reset(&side.buffer);
                }
            }
        }
        let theme = Rc::clone(&self.theme);
        let mut visuals = if light {
            egui::Visuals::light()
        } else {
            egui::Visuals::dark()
        };
        visuals.panel_fill = theme.editor_bg;
        visuals.window_fill = theme.hover_bg;
        visuals.window_stroke = egui::Stroke::new(1.0, theme.widget_border);
        visuals.menu_corner_radius = 4.into();
        visuals.override_text_color = Some(theme.foreground);
        visuals.selection.bg_fill = theme.selection;
        visuals.selection.stroke = egui::Stroke::new(1.0, theme.foreground);
        visuals.text_cursor.stroke = egui::Stroke::new(1.0, theme.foreground);
        let base = if light {
            egui::Theme::Light
        } else {
            egui::Theme::Dark
        };
        self.ctx.options_mut(|o| o.theme_preference = base.into());
        self.ctx.set_visuals_of(base, visuals);
        self.ctx.all_styles_mut(|style| {
            style.interaction.tooltip_delay = 0.5;
            style.interaction.selectable_labels = false;
            style.animation_time = 0.0;
            style.override_font_id = Some(fonts::ui(12.0));
        });
    }

    fn load_fonts(&mut self, cjk: bool) {
        self.cjk_loaded = cjk;
        let editor = self.settings.font_family.clone();
        let terminal = self.settings.terminal_font_family.clone();
        self.spawn(move || Some(Message::Fonts(fonts::load_system(&editor, &terminal, cjk))));
    }

    /// Reads `settings.json` again after it was saved.
    pub(super) fn reload_settings(&mut self) {
        let text = self.paths.read_settings();
        let new = text
            .as_deref()
            .map_or_else(|e| Err(anyhow::anyhow!("{e:#}")), Settings::parse);
        self.known_settings[0] = text.unwrap_or_default();
        if self.settings_watcher.is_none() {
            // The folder may be new.
            self.watch_settings();
        }
        let new = match new {
            Ok(new) => new,
            Err(e) => return self.error(format!("{e:#}")),
        };
        let old = std::mem::replace(&mut self.settings, new);
        let new = &self.settings;
        let themes = |s: &Settings| {
            let names = [&s.color_theme, &s.dark_theme, &s.light_theme].map(String::clone);
            (names, s.detect_color_scheme)
        };
        let theme_changed = themes(&old) != themes(new);
        let fonts_changed = (&old.font_family, &old.terminal_font_family)
            != (&new.font_family, &new.terminal_font_family);
        let native = new.native_title_bar;
        let servers_changed = old.language_servers != new.language_servers;
        let look = Look::of(new);
        let look_changed = look != Look::of(&old);
        let python_changed = old.python_interpreter != new.python_interpreter;
        let icons = (old.icon_theme != new.icon_theme).then(|| new.icon_theme.clone());
        if theme_changed {
            self.apply_theme();
        }
        if fonts_changed {
            self.load_fonts(self.cjk_loaded);
        }
        if let Some(icons) = icons {
            self.set_icon_theme(&icons);
        }
        if old.native_title_bar != native {
            self.ctx
                .send_viewport_cmd(ViewportCommand::Decorations(native));
        }
        if servers_changed {
            self.review_servers();
        }
        if look_changed {
            self.panel.set_look(look);
        }
        if python_changed {
            self.interpreter_changed();
        }
    }

    /// Changes one setting in the file, keeping everything else in it.
    pub(super) fn set_setting(&mut self, key: &str, value: serde_json::Value) {
        let text = match self.paths.settings_to_edit() {
            Ok(text) => text,
            Err(e) => return self.error(format!("{e:#}")),
        };
        let text = crate::core::settings::set_key(&text, key, &value);
        match self.paths.write_settings(&text) {
            Ok(()) => {
                self.reload_settings();
                self.check_disk();
            }
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    /// Reads `keybindings.json` again after it was saved.
    pub(super) fn load_keymap(&mut self) {
        let text = std::fs::read_to_string(&self.paths.keybindings).unwrap_or_default();
        let (keymap, problems) = Keymap::with_user(&text);
        self.known_settings[1] = text;
        self.keymap = keymap;
        for problem in problems {
            self.error(problem);
        }
    }

    pub(super) fn choose_theme(&mut self, name: &str) {
        if self.settings.detect_color_scheme {
            self.set_setting("window.autoDetectColorScheme", false.into());
        }
        // Remembered, so that switching between light and dark comes back to this theme.
        let dark = self.find_theme(name).is_some_and(|t| t.dark);
        let (key, preferred) = if dark {
            (
                "workbench.preferredDarkColorTheme",
                &self.settings.dark_theme,
            )
        } else {
            (
                "workbench.preferredLightColorTheme",
                &self.settings.light_theme,
            )
        };
        if preferred != name {
            self.set_setting(key, name.into());
        }
        self.set_setting("workbench.colorTheme", name.into());
        self.apply_theme();
    }

    pub(super) fn toggle_theme(&mut self) {
        let (name, dark) = if self.theme.dark {
            (&self.settings.light_theme, false)
        } else {
            (&self.settings.dark_theme, true)
        };
        // A preferred theme of the wrong kind would make the switch do nothing.
        let name = self
            .find_theme(name)
            .filter(|t| t.dark == dark)
            .map(|t| t.name);
        let default = theme::THEMES.iter().find(|t| t.dark == dark);
        if let Some(name) = name.or_else(|| default.map(|t| t.name.into())) {
            self.choose_theme(&name);
        }
    }

    // ----- folder -------------------------------------------------------------------------------

    /// Switches to a folder (or to none) and restores what was open there.
    pub(super) fn set_folder(&mut self, folder: Option<PathBuf>) {
        self.remember_session();
        self.groups = vec![Group::default()];
        self.group_weights = vec![1.0];
        self.active_group = 0;
        self.docs.clear();
        self.back.clear();
        self.forward.clear();
        self.index.clear();
        self.git = None;
        self.git_states.clear();
        self.watcher = None;
        self.search.clear();
        self.root = folder;
        self.snippets.forget();
        self.restart_servers();
        self.problems.clear();
        self.explorer.set_root(self.root.clone());
        let Some(root) = self.root.clone() else {
            self.state.last_folder = None;
            self.save_state();
            self.open_welcome();
            return;
        };
        self.log("window", &format!("Opened folder {}", root.display()));
        self.state.remember_folder(&root);
        if let Some(session) = self.state.sessions.get(&root).cloned() {
            for file in session.files.iter().filter(|f| f.is_file()) {
                self.open_path(file, false);
            }
            if let Some(active) = session.active.filter(|f| f.is_file()) {
                self.open_path(&active, false);
            }
        }
        self.save_state();
        self.refresh_index();
        self.refresh_git();
        self.watch(root);
        if self.groups[0].tabs.is_empty() {
            self.open_welcome();
        }
    }

    fn watch(&self, root: PathBuf) {
        let mut watcher = self.watcher(Message::FilesChanged);
        self.spawn(move || {
            if let Ok(w) = &mut watcher
                && let Err(e) = w.watch(&root, notify::RecursiveMode::Recursive)
            {
                watcher = Err(e);
            }
            Some(Message::Watcher(root, watcher.map_err(Into::into)))
        });
    }

    fn watcher(
        &self,
        message: fn(Vec<PathBuf>) -> Message,
    ) -> notify::Result<notify::RecommendedWatcher> {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            if event.kind.is_access() {
                return;
            }
            drop(tx.send(message(event.paths)));
            ctx.request_repaint();
        })
    }

    /// Follows changes that other programs make to the settings, if there are any settings yet.
    fn watch_settings(&self) {
        let snippets = self.paths.snippets.clone();
        let Some(folder) = self.paths.settings.parent().map(Path::to_path_buf) else {
            return;
        };
        if !folder.is_dir() {
            return;
        }
        let watcher = self.watcher(Message::SettingsChanged);
        self.spawn(move || {
            let mut watcher = watcher.ok()?;
            watcher
                .watch(&folder, notify::RecursiveMode::NonRecursive)
                .ok()?;
            if snippets.is_dir() {
                watcher
                    .watch(&snippets, notify::RecursiveMode::NonRecursive)
                    .ok()?;
            }
            Some(Message::SettingsWatcher(watcher))
        });
    }

    fn reread_settings(&mut self) {
        // Files that Delta has written itself are known already.
        if self.paths.read_settings().unwrap_or_default() != self.known_settings[0] {
            self.reload_settings();
        }
        if std::fs::read_to_string(&self.paths.keybindings).unwrap_or_default()
            != self.known_settings[1]
        {
            self.load_keymap();
        }
        self.check_disk();
    }

    /// Reads the folders of the explorer again. That takes a while with many of them, or on a
    /// network drive.
    fn refresh_explorer(&mut self) {
        if self.explorer_busy {
            self.explorer_again = true;
        } else if let Some(scan) = self.explorer.scan() {
            self.explorer_busy = true;
            self.spawn(move || Some(Message::Listed(scan.read())));
        }
    }

    /// Lists the files of the folder again. While a build writes files, this is wanted all the
    /// time, so it runs only once at a time.
    pub(super) fn refresh_index(&mut self) {
        if self.index_busy {
            self.index_again = true;
            return;
        }
        if let Some(root) = self.root.clone() {
            self.index_busy = true;
            self.spawn(move || {
                let files = files::index(&root);
                Some(Message::Index(root, files))
            });
        }
    }

    pub(super) fn refresh_git(&mut self) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if self.git_busy {
            self.git_again = true;
            return;
        }
        self.git_busy = true;
        self.spawn(move || Some(Message::Git(git::status(&root))));
    }

    fn set_git(&mut self, status: Option<Status>) {
        self.git_states.clear();
        if let Some(status) = &status {
            for path in &status.ignored {
                self.git_states.insert(path.clone(), FileState::Ignored);
            }
            for entry in status.staged.iter().chain(&status.unstaged) {
                self.git_states.insert(entry.path.clone(), entry.state);
                // Folders take the color of the most important change below them.
                let parents = entry.path.ancestors().skip(1);
                for dir in parents.take_while(|p| p.starts_with(&status.root)) {
                    let state = self
                        .git_states
                        .entry(dir.to_path_buf())
                        .or_insert(entry.state);
                    *state = (*state).max(entry.state);
                }
            }
        }
        if self.git != status {
            self.git = status;
        }
        let ids: Vec<DocId> = self.docs.keys().copied().collect();
        for id in ids {
            self.refresh_head(id);
        }
    }

    /// Fetches the committed version of a document, for its change bars.
    pub(super) fn refresh_head(&mut self, id: DocId) {
        let root = self.git.as_ref().map(|g| g.root.clone());
        let Some(doc) = self.docs.get_mut(&id) else {
            return;
        };
        match (root, doc.path.clone()) {
            (Some(root), Some(path)) if path.starts_with(&root) && !doc.binary => {
                self.spawn(move || Some(Message::Head(id, git::show(&root, "HEAD", &path).ok())));
            }
            _ => doc.set_head(None),
        }
    }

    /// Runs a git command in the background, then refreshes the status.
    pub(super) fn git_job(
        &mut self,
        label: &'static str,
        job: impl FnOnce(&Path) -> Result<()> + Send + 'static,
    ) {
        let Some(root) = self.git.as_ref().map(|g| g.root.clone()) else {
            return self.error("There is no Git repository in this folder.");
        };
        self.log("git", label);
        self.spawn(move || Some(Message::GitDone(label, job(&root))));
    }

    // ----- session ------------------------------------------------------------------------------

    fn remember_session(&mut self) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let path_of = |tab: &Tab| self.docs.get(&tab.doc()?)?.path.clone();
        let session = OpenFiles {
            files: self
                .groups
                .iter()
                .flat_map(|g| &g.tabs)
                .filter_map(path_of)
                .collect(),
            active: self.active_tab().and_then(path_of),
        };
        self.state.sessions.insert(root, session);
    }

    pub(super) fn save_state(&mut self) {
        self.state.sidebar_width = Some(self.explorer.width);
        self.state.panel_height = Some(self.panel.height);
        // Other windows may have saved something in the meantime.
        if self.paths.state.exists() {
            let saved = State::load(&self.paths.state);
            self.state.merge(&self.known_state, saved);
        }
        if let Err(e) = self.state.save(&self.paths.state) {
            self.log("error", &format!("{e:#}"));
        }
        self.known_state = self.state.clone();
    }

    // ----- tabs ---------------------------------------------------------------------------------

    pub(super) fn active_tab(&self) -> Option<&Tab> {
        self.groups.get(self.active_group)?.active_tab()
    }

    pub(super) fn active_doc(&self) -> Option<&Document> {
        self.docs.get(&self.active_tab()?.doc()?)
    }

    /// The document and view that commands act on.
    pub(super) fn active_editor(&mut self) -> Option<(&mut Document, &mut View)> {
        let tab = self.groups.get_mut(self.active_group)?.active_tab_mut()?;
        let doc = self.docs.get_mut(&tab.doc()?)?;
        // Whoever gets the view may move its cursors in the text of now. Edits that were made
        // through another view would move them once more afterwards.
        tab.view.cursors.sync(&doc.buffer);
        (!doc.binary).then_some((doc, &mut tab.view))
    }

    pub(super) fn open_welcome(&mut self) {
        let group = &mut self.groups[self.active_group];
        if let Some(i) = group
            .tabs
            .iter()
            .position(|t| matches!(t.content, Content::Welcome))
        {
            group.activate(i);
            return;
        }
        self.add_tab(Content::Welcome, false);
    }

    /// Adds a tab after the active one, replacing the preview tab if there is one.
    pub(super) fn add_tab(&mut self, content: Content, preview: bool) {
        let tab = Tab {
            id: self.new_id(),
            content,
            view: View::default(),
            preview,
        };
        let docs = &self.docs;
        let group = &mut self.groups[self.active_group];
        let replaceable = group.tabs.iter().position(|t| {
            let dirty = t
                .doc()
                .and_then(|id| docs.get(&id))
                .is_some_and(Document::is_dirty);
            t.preview && !dirty
        });
        let index = match replaceable {
            Some(i) => {
                group.tabs[i] = tab;
                i
            }
            None => {
                let i = (group.active + 1).min(group.tabs.len());
                group.tabs.insert(i, tab);
                i
            }
        };
        group.activate(index);
        self.drop_unused_docs();
        self.focus_editor();
    }

    /// Shows a document in the active group, reusing its tab.
    pub(super) fn show_doc(&mut self, id: DocId, preview: bool) {
        let group = &mut self.groups[self.active_group];
        if let Some(i) = group.position_of(id) {
            group.activate(i);
            if !preview {
                group.tabs[i].preview = false;
            }
            self.focus_editor();
        } else {
            self.add_tab(Content::Text(id), preview);
        }
        self.reveal_active_in_explorer();
    }

    pub(super) fn reveal_active_in_explorer(&mut self) {
        if let Some(path) = self.active_doc().and_then(|d| d.path.clone()) {
            self.explorer.reveal(&path);
        }
    }

    pub(super) fn open_path(&mut self, path: &Path, preview: bool) -> bool {
        self.push_place();
        let known = self
            .docs
            .values()
            .find(|d| d.path.as_deref() == Some(path))
            .map(|d| d.id);
        if let Some(id) = known {
            self.show_doc(id, preview);
            return true;
        }
        let id = self.new_id();
        match Document::open(id, path, &self.settings) {
            Ok(doc) => {
                self.docs.insert(id, doc);
                self.show_doc(id, preview);
                self.refresh_head(id);
                true
            }
            Err(e) => {
                self.error(format!("{e:#}"));
                false
            }
        }
    }

    pub(super) fn new_untitled(&mut self) {
        let id = self.new_id();
        let used: Vec<String> = self
            .docs
            .values()
            .filter(|d| d.path.is_none())
            .map(|d| d.title().to_owned())
            .collect();
        let number = (1..)
            .find(|n| !used.contains(&format!("Untitled-{n}")))
            .unwrap_or(1);
        let doc = Document::untitled(id, number, &self.settings);
        self.docs.insert(id, doc);
        self.add_tab(Content::Text(id), false);
    }

    fn drop_unused_docs(&mut self) {
        let tabs = || self.groups.iter().flat_map(|g| &g.tabs);
        let edited: Vec<DocId> = tabs().filter_map(Tab::doc).collect();
        let previewed: Vec<DocId> = tabs().filter_map(previewed).collect();
        self.docs.retain(|id, doc| {
            if edited.contains(id) {
                return true;
            }
            // Changes that were not saved went with their editor. A preview goes on with the file.
            previewed.contains(id)
                && doc.path.is_some()
                && (!doc.is_dirty() || doc.reload().is_ok())
        });
    }

    /// Closes tabs, asking first when that would lose changes.
    pub(super) fn close_tabs(&mut self, tabs: Vec<u64>) {
        let shown_elsewhere = |doc: DocId| {
            self.groups
                .iter()
                .flat_map(|g| &g.tabs)
                .any(|t| t.doc() == Some(doc) && !tabs.contains(&t.id))
        };
        let mut dirty: Vec<DocId> = self
            .groups
            .iter()
            .flat_map(|g| &g.tabs)
            .filter(|t| tabs.contains(&t.id))
            .filter_map(Tab::doc)
            .filter(|id| self.docs.get(id).is_some_and(Document::is_dirty))
            .filter(|id| !shown_elsewhere(*id))
            .collect();
        dirty.sort_unstable();
        dirty.dedup();
        if dirty.is_empty() {
            self.close_tabs_now(&tabs);
        } else {
            self.dialog = Some(Dialog::SaveChanges {
                docs: dirty,
                then: Then::CloseTabs(tabs),
            });
        }
    }

    pub(super) fn close_tabs_now(&mut self, tabs: &[u64]) {
        for group in &mut self.groups {
            let mut i = 0;
            while i < group.tabs.len() {
                if !tabs.contains(&group.tabs[i].id) {
                    i += 1;
                    continue;
                }
                let tab = group.tabs.remove(i);
                if group.active > i || group.active == group.tabs.len() {
                    group.active = group.active.saturating_sub(1);
                }
                group.reveal_tab = true;
                if let Some(path) = tab.doc().and_then(|id| self.docs.get(&id)?.path.clone()) {
                    self.closed.push(path);
                }
            }
        }
        self.remove_empty_groups();
        self.drop_unused_docs();
        self.focus_editor();
    }

    pub(super) fn remove_empty_groups(&mut self) {
        let mut i = 0;
        while i < self.groups.len() && self.groups.len() > 1 {
            if self.groups[i].tabs.is_empty() {
                self.groups.remove(i);
                self.group_weights.remove(i);
                if self.active_group > i || self.active_group == self.groups.len() {
                    self.active_group = self.active_group.saturating_sub(1);
                }
            } else {
                i += 1;
            }
        }
    }

    pub(super) fn split_editor(&mut self) {
        let content = match self.active_tab().map(|t| &t.content) {
            Some(Content::Text(id)) => Content::Text(*id),
            Some(Content::Extension(id)) => Content::Extension(id.clone()),
            Some(Content::Preview(p)) => Content::Preview(Box::new(Preview::new(p.doc))),
            _ => Content::Welcome,
        };
        // The rows go along, because the scroll position counts them.
        let view = self.active_tab().map(|t| {
            let view = &t.view;
            (view.cursors.clone(), view.rows.clone(), view.scroll)
        });
        let at = self.active_group + 1;
        self.insert_group(at);
        self.active_group = at;
        self.add_tab(content, false);
        if let (Some((cursors, rows, scroll)), Some(tab)) = (view, self.groups[at].active_tab_mut())
        {
            tab.view.cursors = cursors;
            tab.view.rows = rows;
            tab.view.scroll = scroll;
        }
    }

    fn insert_group(&mut self, at: usize) {
        self.groups.insert(at, Group::default());
        self.group_weights.insert(at, 1.0);
    }

    /// The group to the right of the active one, which is made if there is none.
    pub(super) fn group_beside(&mut self) -> usize {
        let at = self.active_group + 1;
        if at == self.groups.len() {
            self.insert_group(at);
        }
        at
    }

    // ----- navigation history -------------------------------------------------------------------

    fn here(&self) -> Option<Place> {
        let offset = self.active_tab()?.view.cursors.primary().head;
        let path = self.active_doc()?.path.clone()?;
        Some(Place { path, offset })
    }

    pub(super) fn push_place(&mut self) {
        if let Some(place) = self.here()
            && self.back.last() != Some(&place)
        {
            self.back.push(place);
            self.forward.clear();
            if self.back.len() > 100 {
                self.back.remove(0);
            }
        }
    }

    pub(super) fn travel(&mut self, backwards: bool) {
        let here = self.here();
        let from = if backwards {
            &mut self.back
        } else {
            &mut self.forward
        };
        let mut target = from.pop();
        if target.is_some() && target == here {
            target = from.pop();
        }
        let Some(target) = target else { return };
        let (back, forward) = (self.back.clone(), self.forward.clone());
        if self.open_path(&target.path, true)
            && let Some((doc, view)) = self.active_editor()
        {
            // The text can have become shorter since.
            let offset = target.offset.min(doc.buffer.len_chars());
            view.cursors.set(Selection::caret(offset));
            view.reveal(Reveal::Center);
        }
        (self.back, self.forward) = (back, forward);
        let to = if backwards {
            &mut self.forward
        } else {
            &mut self.back
        };
        to.extend(here);
    }

    /// Moves the cursor to a one-based line and column.
    pub(super) fn goto(&mut self, line: usize, column: usize) {
        self.push_place();
        if let Some((doc, view)) = self.active_editor() {
            let line = line.max(1).min(doc.buffer.len_lines()) - 1;
            let column = (column.max(1) - 1).min(doc.buffer.line_len(line));
            let at = doc.buffer.line_start(line) + column;
            view.cursors.set(Selection::caret(at));
            view.reveal(Reveal::Center);
        }
        self.focus_editor();
    }

    // ----- saving -------------------------------------------------------------------------------

    /// Saves a document. Returns false if it could not be saved right away.
    pub(super) fn save_doc(&mut self, id: DocId, overwrite: bool) -> bool {
        self.save_doc_as(id, overwrite, false)
    }

    /// `by_itself` tells that nobody has asked for it, so the lines that are being edited stay as
    /// they are.
    fn save_doc_as(&mut self, id: DocId, overwrite: bool, by_itself: bool) -> bool {
        let Some(doc) = self.docs.get(&id) else {
            return false;
        };
        let Some(path) = doc.path.clone() else {
            self.pick_save_path(id);
            return false;
        };
        let on_disk = files::modified(&path);
        if !overwrite && doc.mtime.is_some() && on_disk.is_some() && on_disk != doc.mtime {
            self.dialog = Some(Dialog::Overwrite(id));
            return false;
        }
        self.write_doc(id, &path, by_itself)
    }

    fn write_doc(&mut self, id: DocId, path: &Path, by_itself: bool) -> bool {
        self.clean_up(id, by_itself);
        let Some(doc) = self.docs.get_mut(&id) else {
            return false;
        };
        if let Err(e) = doc.save(path) {
            self.pending_save = None;
            self.error(format!("{e:#}"));
            return false;
        }
        if path == self.paths.settings {
            self.reload_settings();
        }
        if path == self.paths.keybindings {
            self.load_keymap();
        }
        let project = self.root.as_ref().map(|r| r.join(".vscode"));
        if path
            .parent()
            .is_some_and(|p| p == self.paths.snippets || Some(p) == project.as_deref())
        {
            self.snippets.forget();
        }
        if let Some(doc) = self.docs.get(&id) {
            self.languages.saved(path, doc);
        }
        self.refresh_git();
        true
    }

    /// Applies the "on save" settings.
    fn clean_up(&mut self, id: DocId, by_itself: bool) {
        let trim = self.settings.trim_trailing_whitespace;
        let newline = self.settings.insert_final_newline;
        let Some(doc) = self.docs.get_mut(&id) else {
            return;
        };
        // The lines with cursors of all views.
        let mut busy = Vec::new();
        if by_itself {
            let tabs = self.groups.iter_mut().flat_map(|g| &mut g.tabs);
            for tab in tabs.filter(|t| t.doc() == Some(id)) {
                tab.view.cursors.sync(&doc.buffer);
                let all = tab.view.cursors.all().iter();
                busy.extend(all.map(|s| doc.buffer.line_of(s.head)));
            }
        }
        // Edit through a visible view, so its cursor moves along.
        let view = self
            .groups
            .iter_mut()
            .flat_map(|g| &mut g.tabs)
            .find(|t| t.doc() == Some(id))
            .map(|t| &mut t.view.cursors);
        let Some(cursors) = view else { return };
        if trim {
            let mut edits = super::run::trailing_whitespace(&doc.buffer);
            edits.retain(|e| !busy.contains(&doc.buffer.line_of(e.range.start)));
            cursors.apply_edits(&mut doc.buffer, &edits);
        }
        let end = doc.buffer.len_chars();
        if newline && end > 0 && doc.buffer.char_at(end - 1) != Some('\n') {
            let edit = crate::core::buffer::Edit::new(end..end, "\n");
            cursors.apply_edits(&mut doc.buffer, &[edit]);
        }
    }

    pub(super) fn pick_save_path(&mut self, id: DocId) {
        let Some(doc) = self.docs.get(&id) else {
            return;
        };
        let mut dialog = rfd::FileDialog::new().set_title("Save As");
        let folder = doc
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.root.clone());
        if let Some(folder) = folder {
            dialog = dialog.set_directory(folder);
        }
        let name = match &doc.path {
            Some(path) => files::file_name(path),
            None => {
                let ext = doc.lang.extensions.first().copied().unwrap_or("txt");
                format!("{}.{ext}", doc.title())
            }
        };
        dialog = dialog.set_file_name(name);
        self.spawn(move || Some(Message::PickedSave(id, dialog.save_file())));
    }

    fn picked_save(&mut self, id: DocId, path: Option<PathBuf>) {
        let Some(path) = path else {
            self.pending_save = None;
            return;
        };
        if self.write_doc(id, &path, false) {
            if let Some(doc) = self.docs.get_mut(&id) {
                doc.set_path(path.clone());
            }
            self.explorer.refresh();
            self.refresh_index();
            self.refresh_head(id);
            self.saved(id);
        }
    }

    /// Continues with what was waiting for a document to be saved.
    pub(super) fn saved(&mut self, id: DocId) {
        if let Some((waiting, _)) = &mut self.pending_save {
            waiting.retain(|d| *d != id);
            self.save_waiting();
        }
    }

    pub(super) fn save_then(&mut self, docs: Vec<DocId>, then: Then) {
        self.pending_save = Some((docs, then));
        self.save_waiting();
    }

    /// Saves one document after the other, because each of them can lead to a question. The answer
    /// continues with [`Self::saved`] or forgets what was waiting.
    fn save_waiting(&mut self) {
        while let Some((waiting, _)) = &mut self.pending_save {
            let Some(id) = waiting.pop() else { break };
            if self.docs.contains_key(&id) && !self.save_doc(id, false) {
                return;
            }
        }
        match self.pending_save.take() {
            // A question can stay open for long, so there may be new changes: ask about those.
            Some((_, Then::CloseTabs(tabs))) => self.close_tabs(tabs),
            Some((_, then)) => self.leave(then),
            None => {}
        }
    }

    pub(super) fn proceed(&mut self, then: Then) {
        match then {
            Then::CloseTabs(tabs) => self.close_tabs_now(&tabs),
            Then::SwitchFolder(folder) => self.set_folder(folder),
            Then::Quit => {
                self.quitting = true;
                self.ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    /// Does `then`, asking about unsaved documents first.
    pub(super) fn leave(&mut self, then: Then) {
        let mut dirty: Vec<DocId> = self
            .docs
            .values()
            .filter(|d| d.is_dirty())
            .map(|d| d.id)
            .collect();
        dirty.sort_unstable();
        if dirty.is_empty() {
            self.proceed(then);
        } else {
            self.dialog = Some(Dialog::SaveChanges { docs: dirty, then });
        }
    }

    fn auto_save(&mut self, lost_focus: bool) {
        let delay = Duration::from_millis(self.settings.auto_save_delay_ms);
        for doc in self.docs.values_mut().filter(|d| d.is_dirty()) {
            // The first edit is only noted later in this frame.
            doc.edited_at.get_or_insert_with(Instant::now);
        }
        let due: Vec<DocId> = match self.settings.auto_save {
            AutoSave::Off => return,
            AutoSave::OnFocusChange if !lost_focus => return,
            AutoSave::OnFocusChange | AutoSave::AfterDelay => self
                .docs
                .values()
                .filter(|d| d.path.is_some() && !d.deleted && d.is_dirty())
                // If that did not work, or the user did not want it, the next change is soon enough.
                .filter(|d| d.auto_saved != Some(d.buffer.version()))
                .filter(|d| {
                    let waited = d.edited_at.map_or(delay, |t| t.elapsed());
                    if waited < delay && !lost_focus {
                        self.ctx.request_repaint_after(delay - waited);
                    }
                    waited >= delay || lost_focus
                })
                .map(|d| d.id)
                .collect(),
        };
        if self.dialog.is_none() {
            for id in due {
                self.save_doc_as(id, false, true);
                if let Some(doc) = self.docs.get_mut(&id) {
                    doc.auto_saved = Some(doc.buffer.version());
                }
            }
        }
    }

    // ----- disk changes -------------------------------------------------------------------------

    /// Picks up changes that other programs made to open files.
    pub(super) fn check_disk(&mut self) {
        let mut failed = Vec::new();
        for doc in self.docs.values_mut() {
            let Some(path) = &doc.path else { continue };
            let now = files::modified(path);
            if now.is_none() && doc.mtime.is_some() {
                doc.deleted = true;
            } else if now.is_some() && now != doc.mtime && !doc.buffer.is_dirty() {
                if let Err(e) = doc.reload() {
                    failed.push(format!("{e:#}"));
                }
            } else if now.is_some() {
                doc.deleted = false;
            }
        }
        for message in failed {
            self.error(message);
        }
    }

    fn files_changed(&mut self, paths: &[PathBuf]) {
        self.python.files_changed(paths);
        let matters = |path: &PathBuf| {
            if path.components().any(|c| c.as_os_str() == ".git") {
                // Commits, checkouts and staging are interesting; git's own bookkeeping is not.
                return path
                    .file_name()
                    .is_some_and(|n| n == "HEAD" || n == "index");
            }
            !path
                .ancestors()
                .any(|p| self.git_states.get(p) == Some(&FileState::Ignored))
        };
        const MAX: usize = 1000;
        let interesting: Vec<PathBuf> = paths.iter().filter(|p| matters(p)).cloned().collect();
        if interesting.is_empty() {
            return;
        }
        self.files_changed.get_or_insert_with(Instant::now);
        for path in interesting {
            let inside_git = path.components().any(|c| c.as_os_str() == ".git");
            if !inside_git && self.changed_paths.len() < MAX && !self.changed_paths.contains(&path)
            {
                self.changed_paths.push(path);
            }
        }
    }

    // ----- frame loop ---------------------------------------------------------------------------

    fn receive(&mut self) {
        while let Ok(message) = self.rx.try_recv() {
            match message {
                Message::Fonts(system) => {
                    self.ctx.set_fonts(fonts::definitions(&system));
                    self.fonts_replaced();
                }
                Message::Extension(event) => self.extension_event(*event),
                Message::Preview(tab, text) => self.preview_ready(tab, (*text).into()),
                Message::FontFamilies(key, names) => self.pick_font(key, names),
                // Another folder was opened before this one was watched.
                Message::Watcher(root, _) if self.root.as_ref() != Some(&root) => {}
                Message::Watcher(_, Ok(watcher)) => self.watcher = Some(watcher),
                Message::Watcher(_, Err(e)) => {
                    self.log(
                        "watcher",
                        &format!("File changes will not be noticed: {e:#}"),
                    );
                }
                Message::FilesChanged(paths) => self.files_changed(&paths),
                Message::SettingsWatcher(watcher) => self.settings_watcher = Some(watcher),
                Message::SettingsChanged(paths) => {
                    if paths.iter().any(|p| p.starts_with(&self.paths.snippets)) {
                        self.snippets.forget();
                    }
                    if paths.contains(&self.paths.settings)
                        || paths.contains(&self.paths.keybindings)
                    {
                        self.settings_changed = Some(Instant::now());
                    }
                }
                Message::Git(result) => {
                    self.git_busy = false;
                    match result {
                        Ok(status) => self.set_git(status),
                        Err(e) => self.log("git", &format!("{e:#}")),
                    }
                    if std::mem::take(&mut self.git_again) {
                        self.refresh_git();
                    }
                }
                Message::Head(id, head) => {
                    if let Some(doc) = self.docs.get_mut(&id) {
                        doc.set_head(head.map(|h| h.replace("\r\n", "\n")));
                    }
                }
                Message::GitDone(label, result) => {
                    match result {
                        Ok(()) if label == "commit" => self.scm.message.clear(),
                        Ok(()) => {}
                        Err(e) => self.error(format!("Git: {e:#}")),
                    }
                    self.refresh_git();
                    self.check_disk();
                }
                Message::Branches(Ok(branches)) => self.quick = Some(Quick::branches(&branches)),
                Message::Branches(Err(e)) => self.error(format!("Git: {e:#}")),
                Message::Diff {
                    path,
                    staged,
                    old,
                    new,
                    rows,
                } => self.show_diff(DiffView::new(path, staged, &old, &new, rows)),
                Message::Rescued(found) => self.rescued(found),
                Message::BackedUp(done, result) => self.backed_up(done, result),
                Message::Replaced(done) => self.replaced(done),
                Message::Written(result) => {
                    match result {
                        Ok(text) => self.note(text),
                        Err(e) => self.error(format!("Not all files were changed: {e:#}")),
                    }
                    self.refresh_git();
                }
                Message::Compared(id, changes) => {
                    if let Some(doc) = self.docs.get_mut(&id) {
                        doc.compared(changes);
                    }
                }
                Message::Listed(scanned) => {
                    self.explorer_busy = false;
                    self.explorer.update(scanned);
                    if std::mem::take(&mut self.explorer_again) {
                        self.refresh_explorer();
                    }
                }
                Message::Index(root, files) => {
                    self.index_busy = false;
                    if std::mem::take(&mut self.index_again) {
                        self.refresh_index();
                    }
                    if self.root.as_ref() == Some(&root) {
                        self.index = files;
                    }
                }
                Message::Hits(id, hits) => self.search.add(id, hits),
                Message::SearchDone(id, result) => self.search.done(id, result),
                Message::PickedFiles(paths) => {
                    for path in paths {
                        self.open_path(&path, false);
                    }
                }
                Message::PickedFolder(folder) => {
                    self.leave(Then::SwitchFolder(Some(folder)));
                }
                Message::PickedSave(id, path) => self.picked_save(id, path),
                Message::Interpreter(place, found) => self.interpreter_found(place, found),
                Message::Interpreters(all, used) => self.show_interpreters(&all, used),
                Message::Shells(purpose, shells) => self.show_shells(purpose, shells),
                Message::PickedInterpreter(Ok(path)) => self.select_interpreter(Some(path)),
                Message::PickedInterpreter(Err(problem)) => self.error(problem),
                Message::Snippets(language, all, problems) => {
                    self.snippets.set(language, all);
                    for problem in problems {
                        self.error(problem);
                    }
                }
                Message::ServerStarted(id, result) => self.server_started(id, result),
                Message::Server(id, event) => self.server_event(id, event),
                Message::Places(hint, places) => self.quick = Some(Quick::places(hint, places)),
                Message::Trashed(path, Ok(())) => {
                    // Tabs of deleted files close, unless that would lose changes.
                    let gone: Vec<u64> = self
                        .groups
                        .iter()
                        .flat_map(|g| &g.tabs)
                        .filter(|t| {
                            t.doc().and_then(|id| self.docs.get(&id)).is_some_and(|d| {
                                !d.is_dirty()
                                    && d.path.as_ref().is_some_and(|p| p.starts_with(&path))
                            })
                        })
                        .map(|t| t.id)
                        .collect();
                    let focus = self.focus;
                    self.close_tabs_now(&gone);
                    self.focus = focus;
                    self.want_focus = None;
                    self.explorer.refresh();
                    self.refresh_index();
                    self.refresh_git();
                }
                Message::Trashed(path, Err(e)) => {
                    self.error(format!("could not delete {}: {e:#}", path.display()));
                }
            }
        }
        if let Some(at) = self.settings_changed {
            // Editors empty a file before they write it, so wait until that is done.
            const WRITTEN: Duration = Duration::from_millis(100);
            match WRITTEN.checked_sub(at.elapsed()) {
                Some(rest) => self.ctx.request_repaint_after(rest),
                None => {
                    self.settings_changed = None;
                    self.reread_settings();
                }
            }
        }
        if let Some(at) = self.files_changed {
            // Collect bursts, such as a checkout, into one refresh.
            const QUIET: Duration = Duration::from_millis(300);
            match QUIET.checked_sub(at.elapsed()) {
                Some(rest) => self.ctx.request_repaint_after(rest),
                None => {
                    self.files_changed = None;
                    let changed = std::mem::take(&mut self.changed_paths);
                    self.languages.files_changed(&changed);
                    self.check_disk();
                    self.refresh_explorer();
                    self.refresh_index();
                    self.refresh_git();
                }
            }
        }
    }

    fn update_metrics(&mut self) {
        let s = &self.settings;
        let points = |setting: f32, size: f32, default: f32| match setting {
            0.0 => size * default,
            points if points >= 8.0 => points,
            multiple => size * multiple.max(0.8),
        };
        let height = points(s.line_height, s.font_size, 1.36);
        let font = fonts::editor(s.font_size);
        self.editor_metrics =
            Metrics::new(&self.ctx, font, height, s.font_weight, s.font_ligatures);
        let height = points(s.terminal_line_height, s.terminal_font_size, 1.2);
        let font = fonts::terminal(s.terminal_font_size);
        let ligatures = s.terminal_font_ligatures;
        self.terminal_metrics =
            Metrics::new(&self.ctx, font, height, s.terminal_font_weight, ligatures);
    }

    fn update_title(&mut self) {
        let mut parts = Vec::new();
        if let Some(tab) = self.active_tab() {
            let (title, dirty) = self.tab_title(tab);
            parts.push(if dirty { format!("● {title}") } else { title });
        }
        parts.extend(self.root.as_deref().map(files::file_name));
        parts.push("Delta".to_owned());
        let title = parts.join(" - ");
        if title != self.title {
            self.ctx
                .send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    pub(super) fn tab_title(&self, tab: &Tab) -> (String, bool) {
        match &tab.content {
            Content::Text(id) => self
                .docs
                .get(id)
                .map(|d| (d.title().to_owned(), d.is_dirty()))
                .unwrap_or_default(),
            Content::Diff(diff) => (diff.title.clone(), false),
            Content::Welcome => ("Welcome".to_owned(), false),
            Content::Preview(preview) => {
                let title = self.docs.get(&preview.doc).map_or("", |d| d.title());
                (format!("Preview {title}").trim_end().to_owned(), false)
            }
            Content::Extension(id) => (self.extension_title(id), false),
        }
    }

    /// Gives the keyboard back to the main view after a popup or a button had it.
    fn settle_focus(&mut self) {
        let popup = self.quick.is_some() || self.menu.is_some() || self.dialog.is_some();
        if let Some(id) = self.want_focus.take() {
            if popup {
                self.want_focus = Some(id);
            } else {
                self.ctx.memory_mut(|m| m.request_focus(id));
                self.ctx.request_repaint();
            }
            return;
        }
        let focused = self.ctx.memory(|m| m.focused());
        let editor = self.active_tab().map(|t| Self::editor_id(t.id));
        let terminal = self.panel.active_terminal().map(Self::terminal_id);
        match focused {
            Some(id) if Some(id) == editor => self.focus = Focus::Editor,
            Some(id) if Some(id) == terminal => self.focus = Focus::Terminal,
            Some(id) if id == Self::explorer_id() => self.focus = Focus::Explorer,
            Some(id) if id == Self::extensions_id() => self.focus = Focus::Extensions,
            Some(_) => {}
            None if popup => {}
            None => {
                let target = match self.focus {
                    Focus::Terminal if self.panel.shows_terminal() => terminal,
                    Focus::Explorer if self.shows(SideView::Explorer) => Some(Self::explorer_id()),
                    Focus::Extensions if self.shows(SideView::Extensions) => {
                        Some(Self::extensions_id())
                    }
                    _ => editor,
                };
                if let Some(id) = target {
                    self.ctx.memory_mut(|m| m.request_focus(id));
                }
            }
        }
    }

    pub(super) fn shows(&self, view: SideView) -> bool {
        self.sidebar_visible && self.side_view == view
    }

    fn close_requested(&mut self) {
        if !self.ctx.input(|i| i.viewport().close_requested()) || self.quitting {
            return;
        }
        if self.docs.values().any(Document::is_dirty) {
            self.ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            if self.dialog.is_none() {
                self.leave(Then::Quit);
            } else {
                self.notify("There are unsaved changes. Answer the open question before closing.");
            }
        }
    }

    /// Draws the whole window.
    pub fn frame(&mut self, ui: &mut Ui) {
        let zoom = 1.2_f32.powf(self.settings.zoom_level);
        if (self.ctx.zoom_factor() - zoom).abs() > 0.001 {
            self.ctx.set_zoom_factor(zoom);
        }
        if self.settings.detect_color_scheme && self.ctx.system_theme() != self.system_theme {
            self.apply_theme();
        }
        self.update_metrics();
        self.receive();
        self.close_requested();
        let focused = self.ctx.input(|i| i.focused);
        let lost_focus = self.was_focused && !focused;
        if focused && !self.was_focused {
            self.check_disk();
            self.check_extensions();
        }
        self.was_focused = focused;
        self.auto_save(lost_focus);
        self.poll_terminals();
        self.note_recent_editors();
        self.update_extensions();
        self.take_menu_keys();
        self.handle_shortcuts();
        self.update_changes();
        self.update_backups();

        self.update_interpreter();
        self.update_servers();

        self.layout(ui);

        self.show_assist(ui);
        self.show_quick(ui);
        self.show_toasts(ui);
        self.show_menu(ui);
        self.show_dialog(ui);
        for action in std::mem::take(&mut self.actions) {
            self.act(action);
        }
        self.settle_focus();
        self.update_title();
        if !self.cjk_loaded && fonts::needs_cjk() {
            self.load_fonts(true);
        }
    }

    fn layout(&mut self, ui: &mut Ui) {
        let theme = Rc::clone(&self.theme);
        let full = ui.max_rect();
        // Without anything around it, the editor fills the window.
        let has_cards = self.zen.is_none() || self.sidebar_visible || self.panel.visible;
        let (margin, gap) = if has_cards { (GAP, GAP) } else { (0.0, 0.0) };
        draw::fill(ui.painter(), full, theme.title_bg);

        let [title_height, status_height, activity_width] = if self.zen.is_some() {
            [0.0; 3]
        } else {
            [35.0, 24.0, 48.0]
        };
        let title = full.with_max_y(full.top() + title_height);
        let status = full.with_min_y(full.bottom() - status_height);
        // The bars above and below have enough space of their own.
        let above_and_below = if self.zen.is_some() { margin } else { 0.0 };
        let middle = Rect::from_min_max(title.left_bottom(), status.right_top())
            .shrink2(vec2(margin, above_and_below));
        let mut cards = Vec::new();
        let activity = middle.with_max_x(middle.left() + activity_width);
        let mut rest = middle.with_min_x(activity.right());

        if self.sidebar_visible {
            let max = (rest.width() - 200.0).max(170.0);
            self.explorer.width = self.explorer.width.clamp(170.0, max);
            let side = rest.with_max_x(rest.left() + self.explorer.width);
            rest.min.x = side.right() + gap;
            cards.push(activity.union(side));
            draw::region(ui, side, "sidebar", |ui| self.show_sidebar(ui, side));
        } else if activity.width() > 0.0 {
            rest.min.x += gap;
            cards.push(activity);
        }
        let mut panel_rect = None;
        if self.panel.visible {
            let max = (rest.height() - 100.0).max(100.0);
            self.panel.height = self.panel.height.clamp(77.0_f32.min(max), max);
            let height = if self.panel.maximized {
                rest.height()
            } else {
                self.panel.height
            };
            let panel = rest.with_min_y(rest.bottom() - height);
            rest.max.y = panel.top() - gap;
            cards.push(panel);
            panel_rect = Some(panel);
        }
        if rest.height() > 1.0 {
            cards.push(rest);
            draw::region(ui, rest, "editors", |ui| self.show_editors(ui, rest));
        }
        if let Some(panel) = panel_rect {
            draw::region(ui, panel, "panel", |ui| self.show_panel(ui, panel));
        }
        if self.zen.is_none() {
            draw::region(ui, activity, "activity", |ui| {
                self.show_activity_bar(ui, activity)
            });
            draw::region(ui, title, "title", |ui| self.show_title_bar(ui, title));
            draw::region(ui, status, "status", |ui| self.show_status_bar(ui, status));
        }

        if has_cards {
            for card in cards {
                draw::card(ui.painter(), card, theme.title_bg, theme.card_border());
            }
        }

        // Dividers are last, so they win over the views next to them.
        if self.sidebar_visible {
            let x = activity.right() + self.explorer.width + gap / 2.0;
            let line =
                Rect::from_center_size(pos2(x, middle.center().y), vec2(5.0, middle.height()));
            if let Some(pos) = divider(ui, "sidebar-divider", line, true, &theme) {
                self.explorer.width = pos.x - gap / 2.0 - activity.right();
                // Dragging far to the left hides the side bar, as in VS Code.
                if self.explorer.width < 80.0 {
                    self.sidebar_visible = false;
                }
            }
        }
        if let Some(panel) = panel_rect.filter(|_| !self.panel.maximized) {
            let line = Rect::from_center_size(
                pos2(panel.center().x, panel.top() - gap / 2.0),
                vec2(panel.width(), 5.0),
            );
            if let Some(pos) = divider(ui, "panel-divider", line, false, &theme) {
                self.panel.height = panel.bottom() - pos.y - gap / 2.0;
            }
        }
        // The edge of the window wins over everything that reaches it.
        let is_floating = ui.input(|i| {
            let window = i.viewport();
            window.maximized != Some(true) && window.fullscreen != Some(true)
        });
        if self.zen.is_none() && !self.settings.native_title_bar && is_floating {
            chrome::resize_edges(ui);
        }
    }
}

/// The space between the side bar, the editor and the panel, and to the edge of the window.
const GAP: f32 = 4.0;

/// A draggable border. Returns the pointer position while it is dragged.
pub fn divider(
    ui: &Ui,
    name: &str,
    rect: Rect,
    vertical: bool,
    theme: &Theme,
) -> Option<egui::Pos2> {
    let response = ui.interact(rect, Id::new(name), egui::Sense::drag());
    let cursor = if vertical {
        egui::CursorIcon::ResizeHorizontal
    } else {
        egui::CursorIcon::ResizeVertical
    };
    let active = response.dragged() || response.is_pointer_button_down_on();
    if response.hovered() || active {
        let shrunk = if vertical {
            rect.shrink2(vec2(1.0, 0.0))
        } else {
            rect.shrink2(vec2(0.0, 1.0))
        };
        let delay = ui.ctx().animate_bool_with_time(response.id, true, 0.3);
        if delay > 0.9 || active {
            draw::fill(ui.painter(), shrunk, theme.focus);
        }
    } else {
        ui.ctx().animate_bool_with_time(response.id, false, 0.0);
    }
    let response = response.on_hover_and_drag_cursor(cursor);
    if active {
        response.interact_pointer_pos()
    } else {
        None
    }
}

/// Cancels a running search when dropped or replaced.
#[derive(Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    /// Cancels the previous job and returns the flag for a new one.
    pub fn restart(&mut self) -> Arc<AtomicBool> {
        self.0.store(true, Ordering::Relaxed);
        self.0 = Arc::default();
        Arc::clone(&self.0)
    }
}

impl Drop for CancelFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if self.settings.inertial_scroll {
            self.inertia.update(ctx, input);
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        self.frame(ui);
        window::ask_for_next_frame(frame);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.remember_session();
        self.save_state();
        self.close_backups();
    }
}

#[cfg(test)]
mod tests {
    use egui::RawInput;

    use super::*;
    use crate::core::buffer::Edit;
    use crate::lsp::{Change, Position, Span, TextEdit};

    /// The application without a window, with two files.
    struct Window {
        app: App,
        dir: tempfile::TempDir,
    }

    impl Window {
        fn new(settings: &[u8]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let file = |name: &str, text: &[u8]| {
                let path = dir.path().join(name);
                std::fs::write(&path, text).unwrap();
                path
            };
            file("settings.json", settings);
            let files = [("a.txt", "one\ntwo\nthree\n"), ("b.txt", "other\n")]
                .map(|(name, text)| (file(name, text.as_bytes()), None));
            let launch = Launch {
                folder: None,
                files: files.into(),
                fresh: false,
                paths: Paths::inside(dir.path()),
            };
            let mut window = Self {
                app: App::new(&Context::default(), launch),
                dir,
            };
            window.frame();
            window
        }

        fn frame(&mut self) {
            let ctx = self.app.ctx.clone();
            drop(ctx.run_ui(RawInput::default(), |ui| self.app.frame(ui)));
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        /// Shows a file and types at its start. Returns its document.
        fn type_into(&mut self, name: &str) -> DocId {
            let path = self.path(name);
            assert!(self.app.open_path(&path, false));
            let (doc, view) = self.app.active_editor().unwrap();
            view.cursors.set(Selection::caret(0));
            view.cursors
                .apply_edits(&mut doc.buffer, &[Edit::new(0..0, "new ")]);
            doc.id
        }

        fn change_on_disk(&mut self, name: &str) {
            let path = self.path(name);
            std::fs::write(&path, "theirs\n").unwrap();
            let later = std::time::SystemTime::now() + Duration::from_secs(5);
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(later).unwrap();
        }

        fn answer(&mut self, button: usize) {
            let dialog = self.app.dialog.take().unwrap();
            self.app.answer(dialog, button);
        }

        fn text(&mut self) -> String {
            self.app
                .active_editor()
                .unwrap()
                .0
                .buffer
                .rope()
                .to_string()
        }
    }

    #[test]
    fn a_cancelled_save_also_cancels_quitting() {
        // Cancel, or load the file from disk.
        for no in [2, 1] {
            let mut window = Window::new(b"");
            let a = window.type_into("a.txt");
            window.change_on_disk("a.txt");
            window.app.leave(Then::Quit);
            window.answer(0);
            assert!(matches!(window.app.dialog, Some(Dialog::Overwrite(id)) if id == a));
            window.answer(no);
            assert!(window.app.pending_save.is_none());

            window.type_into("b.txt");
            assert!(window.app.save_doc(a, true));
            window.app.saved(a);
            assert!(!window.app.quitting);
        }
    }

    #[test]
    fn quitting_asks_again_about_newer_changes() {
        let mut window = Window::new(b"");
        let a = window.type_into("a.txt");
        window.change_on_disk("a.txt");
        window.app.leave(Then::Quit);
        window.answer(0);
        let b = window.type_into("b.txt");
        window.answer(0);
        assert!(!window.app.quitting);
        assert!(
            matches!(&window.app.dialog, Some(Dialog::SaveChanges { docs, .. }) if *docs == [b])
        );
        window.answer(0);
        assert!(window.app.quitting);
        assert!(window.app.docs.values().all(|d| !d.is_dirty()));
        assert!(window.app.docs.contains_key(&a));
        let saved = std::fs::read_to_string(window.path("b.txt")).unwrap();
        assert_eq!(saved, "new other\n");
    }

    #[test]
    fn every_conflict_is_asked_about() {
        let mut window = Window::new(b"");
        for name in ["a.txt", "b.txt"] {
            window.type_into(name);
            window.change_on_disk(name);
        }
        window.app.leave(Then::Quit);
        window.answer(0);
        for _ in 0..2 {
            assert!(!window.app.quitting);
            window.answer(0);
        }
        assert!(window.app.quitting);
        for name in ["a.txt", "b.txt"] {
            let saved = std::fs::read_to_string(window.path(name)).unwrap();
            assert!(saved.starts_with("new "), "{saved}");
        }
    }

    #[test]
    fn going_back_into_a_shorter_text_is_safe() {
        let mut window = Window::new(b"");
        let (a, b) = (window.path("a.txt"), window.path("b.txt"));
        window.app.open_path(&a, false);
        let (doc, view) = window.app.active_editor().unwrap();
        view.cursors.set(Selection::caret(doc.buffer.len_chars()));
        window.app.push_place();
        window.app.open_path(&b, false);
        window.app.open_path(&a, false);
        let (doc, view) = window.app.active_editor().unwrap();
        let all = 0..doc.buffer.len_chars();
        view.cursors
            .apply_edits(&mut doc.buffer, &[Edit::new(all, "")]);
        window.app.open_path(&b, false);
        window.app.travel(true);
        window.frame();
        let (doc, view) = window.app.active_editor().unwrap();
        assert_eq!(doc.path.as_ref(), Some(&a));
        let at = view.cursors.primary().range();
        assert_eq!(at, 0..0);
        view.cursors
            .apply_edits(&mut doc.buffer, &[Edit::new(at, "x")]);
        window.frame();
        assert_eq!(window.text(), "x");
    }

    #[test]
    fn unreadable_settings_are_never_replaced() {
        let settings = b"{\n  // caf\xE9\n  \"editor.fontSize\": 21\n}\n";
        let mut window = Window::new(settings);
        assert_eq!(window.app.toasts.errors().count(), 1);
        window.app.toasts.clear();
        window.app.set_setting("editor.wordWrap", "on".into());
        assert_eq!(window.app.toasts.errors().count(), 1);
        assert_eq!(
            std::fs::read(window.path("settings.json")).unwrap(),
            settings
        );

        std::fs::write(window.path("settings.json"), "{\"editor.fontSize\": 21}").unwrap();
        window.app.set_setting("editor.wordWrap", "on".into());
        let text = std::fs::read_to_string(window.path("settings.json")).unwrap();
        assert!(text.contains("21") && text.contains("wordWrap"), "{text}");
    }

    #[test]
    fn fixes_for_an_older_text_are_refused() {
        let mut window = Window::new(b"");
        let id = window.type_into("a.txt");
        let at = |character| Position { line: 1, character };
        let action = CodeAction {
            title: "Fix".into(),
            kind: String::new(),
            preferred: false,
            edit: Some(vec![Change::Edit {
                path: window.path("a.txt"),
                version: None,
                edits: vec![TextEdit {
                    span: Span {
                        start: at(0),
                        end: at(3),
                    },
                    text: "2".into(),
                }],
            }]),
            command: None,
            raw: None,
        };
        let versions = [(id, window.app.docs[&id].buffer.version())];
        window.type_into("a.txt");
        window.app.run_code_action(1, &action, &versions);
        assert_eq!(window.text(), "new new one\ntwo\nthree\n");
        let versions = [(id, window.app.docs[&id].buffer.version())];
        window.app.run_code_action(1, &action, &versions);
        assert_eq!(window.text(), "new new one\n2\nthree\n");
    }

    /// Runs a frame in which a key was pressed or let go, with Ctrl and Shift held.
    fn press_with_ctrl_shift(window: &mut Window, event: egui::Event) {
        window.frame();
        let ctx = window.app.ctx.clone();
        let input = RawInput {
            modifiers: egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
            events: vec![event],
            ..RawInput::default()
        };
        drop(ctx.run_ui(input, |ui| window.app.frame(ui)));
    }

    fn v(pressed: bool) -> egui::Event {
        egui::Event::Key {
            key: egui::Key::V,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
        }
    }

    /// Whether the active tab is a preview, and once it has been read, its text.
    fn preview(window: &mut Window) -> Option<String> {
        window.app.active_preview()?;
        for _ in 0..500 {
            window.frame();
            if let Some(Content::Preview(p)) = window.app.active_tab().map(|t| &t.content)
                && let Some(text) = p.finished()
            {
                return Some(text.to_owned());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the preview was not read");
    }

    #[test]
    fn ctrl_shift_v_previews_markdown_and_pastes_elsewhere() {
        let mut window = Window::new(b"");
        let file = window.path("a.md");
        std::fs::write(&file, "# Title\n\nSome *text*").unwrap();
        let paste = || egui::Event::Paste("pasted".into());
        let other = window.path("a.txt");
        window.app.open_path(&other, false);
        press_with_ctrl_shift(&mut window, paste());
        press_with_ctrl_shift(&mut window, v(false));
        assert!(window.text().starts_with("pasted"));

        window.app.open_path(&file, true);
        press_with_ctrl_shift(&mut window, paste());
        press_with_ctrl_shift(&mut window, v(false));
        assert_eq!(preview(&mut window).as_deref(), Some("TitleSome text"));
        let tabs = &window.app.groups[0].tabs;
        let titles: Vec<String> = tabs.iter().map(|t| window.app.tab_title(t).0).collect();
        assert_eq!(titles, ["a.txt", "a.md", "Preview a.md", "b.txt"]);

        // An empty clipboard has nothing to paste, but the key means the same.
        window.app.run(Cmd::ShowSource);
        assert_eq!(window.text(), "# Title\n\nSome *text*");
        press_with_ctrl_shift(&mut window, v(false));
        assert!(window.app.active_preview().is_some());
        assert_eq!(window.app.groups[0].tabs.len(), 4, "the same preview");
    }

    #[test]
    fn a_preview_follows_its_file() {
        let mut window = Window::new(b"");
        let file = window.path("a.md");
        std::fs::write(&file, "one").unwrap();
        window.app.open_path(&file, false);
        window.app.run(Cmd::OpenPreviewAside);
        assert_eq!((window.app.groups.len(), window.app.active_group), (2, 0));
        let doc = window.type_into("a.md");
        window.app.active_group = 1;
        assert_eq!(preview(&mut window).as_deref(), Some("new one"));

        // The editor is closed without saving, so the preview shows the file again.
        let source = window.app.groups[0]
            .tabs
            .iter()
            .find(|t| t.doc() == Some(doc));
        let source = source.unwrap().id;
        window.app.close_tabs(vec![source]);
        window.answer(1);
        window.app.active_group = 1;
        assert_eq!(preview(&mut window).as_deref(), Some("one"));
        std::fs::write(&file, "two").unwrap();
        window.app.docs.get_mut(&doc).unwrap().reload().unwrap();
        assert_eq!(preview(&mut window).as_deref(), Some("two"));

        let tab = window.app.groups[1].tabs[0].id;
        window.app.close_tabs(vec![tab]);
        assert!(!window.app.docs.contains_key(&doc));
    }

    #[test]
    fn jumps_after_edits_in_another_group_land_on_the_line() {
        let mut window = Window::new(b"{}");
        let a = window.path("a.txt");
        window.app.open_path(&a, false);
        window.app.run(Cmd::SplitEditor);
        window.frame();
        // Typed in the second group, while the first one still has its cursor from before.
        window.type_into("a.txt");
        let (doc, view) = window.app.active_editor().unwrap();
        view.cursors
            .apply_edits(&mut doc.buffer, &[Edit::new(0..0, "a\nb\n")]);
        window.app.active_group = 0;
        window.app.goto(4, 1);
        window.frame();
        let (doc, view) = window.app.active_editor().unwrap();
        assert_eq!(doc.buffer.line_of(view.cursors.primary().head), 3);
    }

    #[test]
    fn auto_save_does_not_ask_twice_and_leaves_the_line_alone() {
        let settings = br#"{"files.autoSave": "afterDelay", "files.trimTrailingWhitespace": true}"#;
        let mut window = Window::new(settings);
        window.app.settings.auto_save_delay_ms = 0;
        window.type_into("a.txt");
        let (doc, view) = window.app.active_editor().unwrap();
        let end = doc.buffer.line_end(1);
        view.cursors.set(Selection::caret(0));
        view.cursors
            .apply_edits(&mut doc.buffer, &[Edit::new(end..end, " ")]);
        window.frame();
        window.frame();
        let saved = || std::fs::read_to_string(window.path("a.txt")).unwrap();
        // The cursor is in the first line, which keeps its blank.
        assert_eq!(saved(), "new one\ntwo\nthree\n");
        let (doc, view) = window.app.active_editor().unwrap();
        view.cursors.set(Selection::caret(3));
        view.cursors
            .apply_edits(&mut doc.buffer, &[Edit::new(4..7, "")]);
        window.frame();
        let text = std::fs::read_to_string(window.path("a.txt")).unwrap();
        assert_eq!(text, "new \ntwo\nthree\n");

        window.change_on_disk("a.txt");
        window.type_into("a.txt");
        window.frame();
        assert!(matches!(window.app.dialog, Some(Dialog::Overwrite(_))));
        window.app.dialog = None;
        for _ in 0..3 {
            window.frame();
            assert!(window.app.dialog.is_none());
        }
        let text = std::fs::read_to_string(window.path("a.txt")).unwrap();
        assert_eq!(text, "theirs\n");
        window.type_into("a.txt");
        window.frame();
        assert!(window.app.dialog.is_some());
    }

    /// Draws frames until something is so, as worker threads take a moment.
    fn wait_for(window: &mut Window, what: impl Fn(&Window) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !what(window) {
            assert!(Instant::now() < deadline, "that never happened");
            std::thread::sleep(Duration::from_millis(10));
            window.frame();
        }
    }

    #[test]
    fn unsaved_text_survives_a_crash() {
        let mut window = Window::new(b"{}");
        window.type_into("a.txt");
        window.app.new_untitled();
        let (doc, view) = window.app.active_editor().unwrap();
        view.cursors
            .apply_edits(&mut doc.buffer, &[Edit::new(0..0, "never saved")]);
        window.frame();
        let folder = window.path("backups");
        let copies = |folder: &Path| {
            let folders = std::fs::read_dir(folder).into_iter().flatten().flatten();
            let files = folders.flat_map(|f| std::fs::read_dir(f.path()).into_iter().flatten());
            let names = files.flatten().map(|f| f.file_name());
            names
                .filter(|n| n.to_string_lossy().ends_with(".json"))
                .count()
        };
        wait_for(&mut window, |_| copies(&folder) == 2);

        // Without the end of the window, this is what a crash looks like.
        let Window { app, dir } = window;
        drop(app);
        let launch = |dir: &tempfile::TempDir| Launch {
            folder: None,
            files: Vec::new(),
            fresh: false,
            paths: Paths::inside(dir.path()),
        };
        let mut window = Window {
            app: App::new(&Context::default(), launch(&dir)),
            dir,
        };
        wait_for(&mut window, |w| w.app.docs.len() == 2);
        let mut texts: Vec<String> = window
            .app
            .docs
            .values()
            .map(|d| d.buffer.rope().to_string())
            .collect();
        texts.sort();
        assert_eq!(texts, ["never saved", "new one\ntwo\nthree\n"]);
        assert!(window.app.docs.values().all(Document::is_dirty));

        // Saving takes the copy away, and so does closing the window.
        let a = window.path("a.txt");
        window.app.open_path(&a, false);
        window.app.run(Cmd::Save);
        wait_for(&mut window, |_| copies(&folder) == 1);
        window.app.close_backups();
        assert_eq!(copies(&folder), 0);
    }

    #[test]
    fn quick_clipboard_keys_in_the_terminal() {
        let mut window = Window::new(b"{}");
        window.app.new_terminal(false, None);
        window.frame();
        window.frame();
        // The keys are over by the end of the frame, so only their events tell what was pressed.
        let key = |key, pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let events = vec![
            key(egui::Key::ControlLeft, true),
            key(egui::Key::ShiftLeft, true),
            egui::Event::Copy,
            key(egui::Key::ShiftLeft, false),
            key(egui::Key::ControlLeft, false),
        ];
        let id = window.app.panel.active_terminal().unwrap();
        let terminal = window.app.panel.find(id).unwrap();
        terminal.submit("echo one");
        let shows = |window: &Window, what: &str| {
            let id = window.app.panel.active_terminal().unwrap();
            let terminal = window.app.panel.get(id).unwrap();
            let term = terminal.term.lock();
            let screen: String = term.grid().display_iter().map(|c| c.c).collect();
            screen.contains(what)
        };
        wait_for(&mut window, |w| shows(w, "one"));
        let input = RawInput {
            events,
            ..Default::default()
        };
        let ctx = window.app.ctx.clone();
        drop(ctx.run_ui(input, |ui| window.app.frame(ui)));
        std::thread::sleep(Duration::from_millis(200));
        window.frame();
        assert!(!shows(&window, "^C"));
    }

    /// Runs a frame at a time in seconds and returns what was painted.
    fn at(window: &mut Window, time: f64, events: Vec<egui::Event>) -> Vec<egui::Shape> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            time: Some(time),
            events,
            ..RawInput::default()
        };
        let ctx = window.app.ctx.clone();
        let output = ctx.run_ui(input, |ui| window.app.frame(ui));
        output.shapes.into_iter().map(|s| s.shape).collect()
    }

    fn press(key: egui::Key) -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]
    }

    fn click(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn escape_closes_the_find_box() {
        let mut window = Window::new(b"{}");
        let path = window.path("a.txt");
        window.app.open_path(&path, false);
        let mut time = 1.0;
        let mut frame = |window: &mut Window, events| {
            time += 0.1;
            at(window, time, events);
        };
        let find = egui::Id::new("find-input");
        frame(&mut window, vec![]);
        // While its field has the focus.
        window.app.open_find(false);
        frame(&mut window, vec![]);
        frame(&mut window, vec![]);
        assert!(window.app.ctx.memory(|m| m.has_focus(find)));
        frame(&mut window, press(egui::Key::Escape));
        assert!(!window.app.find.open);
        frame(&mut window, vec![]);
        let tab = window.app.active_tab().unwrap().id;
        let editor = App::editor_id(tab);
        assert!(window.app.ctx.memory(|m| m.has_focus(editor)));

        // From the text, which keeps its cursors then.
        window.app.open_find(true);
        frame(&mut window, vec![]);
        window.app.focus_editor();
        let (_, view) = window.app.active_editor().unwrap();
        view.cursors.set(Selection::new(0, 3));
        frame(&mut window, vec![]);
        frame(&mut window, vec![]);
        assert!(window.app.find.open);
        frame(&mut window, press(egui::Key::Escape));
        assert!(!window.app.find.open);
        let (_, view) = window.app.active_editor().unwrap();
        assert_eq!(view.cursors.primary(), Selection::new(0, 3));
        frame(&mut window, vec![]);
        frame(&mut window, press(egui::Key::Escape));
        let (_, view) = window.app.active_editor().unwrap();
        assert!(view.cursors.primary().is_empty());

        // Not while something else is open that Escape is for.
        window.app.open_find(false);
        frame(&mut window, vec![]);
        frame(&mut window, vec![]);
        window.app.run(Cmd::CommandPalette);
        frame(&mut window, press(egui::Key::Escape));
        assert!(window.app.find.open && window.app.quick.is_none());
    }

    #[test]
    fn a_double_click_below_the_files_makes_a_new_one() {
        let mut window = Window::new(b"{}");
        let folder = window.dir.path().to_path_buf();
        window.app.explorer.set_root(Some(folder.clone()));
        window.app.root = Some(folder);
        at(&mut window, 1.0, vec![]);
        at(&mut window, 1.1, vec![]);
        let tree = window.app.ctx.read_response(App::explorer_id()).unwrap();
        let pos = tree.rect.center_bottom() - egui::vec2(0.0, 20.0);
        at(&mut window, 1.2, click(pos, true));
        at(&mut window, 1.25, click(pos, false));
        let edit = egui::Id::new("explorer-edit");
        let is_editing = |window: &Window| window.app.ctx.memory(|m| m.has_focus(edit));
        at(&mut window, 1.3, vec![]);
        assert!(!is_editing(&window));
        at(&mut window, 1.35, click(pos, true));
        at(&mut window, 1.4, click(pos, false));
        at(&mut window, 1.45, vec![]);
        at(&mut window, 1.5, vec![egui::Event::Text("new.py".into())]);
        assert!(is_editing(&window));
        at(&mut window, 1.55, press(egui::Key::Enter));
        at(&mut window, 1.6, vec![]);
        assert!(window.path("new.py").is_file());
        let (doc, _) = window.app.active_editor().unwrap();
        assert!(doc.path.as_ref().unwrap().ends_with("new.py"));
    }

    #[test]
    fn only_the_terminal_in_use_has_a_cursor() {
        let mut window = Window::new(b"{}");
        window.app.new_terminal(false, None);
        let color = window.app.theme.terminal_cursor;
        let shows = |shapes: &[egui::Shape]| {
            shapes.iter().any(|shape| {
                matches!(shape, egui::Shape::Rect(r)
                    if r.fill == color && r.rect.width() == 2.0 && r.rect.height() > 10.0)
            })
        };
        let mut time = 1.0;
        let deadline = Instant::now() + Duration::from_secs(10);
        // The shell may still move the cursor, and it does not blink while it moves.
        let mut seen = Vec::new();
        while !seen.ends_with(&[true, true, false, false, true, true]) {
            assert!(Instant::now() < deadline, "{seen:?}");
            std::thread::sleep(Duration::from_millis(20));
            time += 0.25;
            seen.push(shows(&at(&mut window, time, vec![])));
        }
        let path = window.path("a.txt");
        window.app.open_path(&path, false);
        window.app.focus_editor();
        let active = window.app.panel.active_terminal().unwrap();
        at(&mut window, time + 0.01, vec![]);
        for _ in 0..8 {
            time += 0.25;
            at(&mut window, time, vec![]);
            let terminal = window.app.panel.get(active).unwrap();
            assert!(terminal.cursor_since.is_none());
        }
    }
}
