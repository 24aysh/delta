//! What the Extensions view knows from Open VSX. It is dropped when the view closes, and nothing is
//! requested before the view opens.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};

use super::app::{App, Message};
use super::extensions::{Event, Filter};
use super::installer::{is_incomplete, known_server};
use super::pictures::Pictures;
use crate::core::extension::{Installed, Manifest, Support};
use crate::core::registry::{self, Listing, Page};
use crate::lsp::servers;

const PAGE: usize = 30;
/// Requests of one kind that run at the same time.
const AT_ONCE: usize = 3;
const TYPING: Duration = Duration::from_millis(300);
/// In bytes.
const MAX_ICON: u64 = 1 << 20;

/// How much of an extension works, for people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub support: Support,
    pub text: String,
    has_themes: bool,
    has_icons: bool,
}

impl Verdict {
    pub fn new(manifest: &Manifest) -> Self {
        let known = known_server(&manifest.id);
        Self {
            has_themes: !manifest.themes.is_empty(),
            has_icons: !manifest.icon_themes.is_empty(),
            ..Self::describe(
                &manifest.id,
                manifest.support(known),
                &manifest.features(known).join(", "),
            )
        }
    }

    pub fn of_installed(extension: &Installed) -> Self {
        let mut verdict = Self::new(&extension.manifest);
        if is_incomplete(extension) {
            verdict.support = Support::Partial;
            "Incomplete: install it again".clone_into(&mut verdict.text);
        }
        verdict
    }

    fn describe(id: &str, support: Support, features: &str) -> Self {
        let missing = servers::for_extension(&id.to_lowercase()).and_then(servers::missing_program);
        let (support, text) = match (support, missing) {
            (_, Some(program)) => {
                let text = format!("Needs {program}, which is not installed");
                (Support::Partial, text)
            }
            (Support::Full, _) => (support, format!("Works: {features}")),
            (Support::Partial, _) => (support, format!("Works partly: {features}")),
            (Support::Pack, _) => (support, format!("Pack of {features}")),
            (Support::None, _) => (support, "Not supported in Delta".to_owned()),
        };
        Self {
            support,
            text,
            has_themes: false,
            has_icons: false,
        }
    }
}

/// An extension that is known to work.
pub struct Recommended {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    support: Support,
    features: &'static str,
}

impl Recommended {
    pub fn publisher(&self) -> &'static str {
        self.id.split('.').next().unwrap_or_default()
    }

    pub fn verdict(&self) -> Verdict {
        Verdict::describe(self.id, self.support, self.features)
    }
}

macro_rules! recommended {
    ($($group:literal [$($id:literal $name:literal $description:literal $support:ident $features:literal;)*])*) => {
        &[$(($group, &[$(Recommended {
            id: $id,
            name: $name,
            description: $description,
            support: Support::$support,
            features: $features,
        }),*])),*]
    };
}

pub static RECOMMENDED: &[(&str, &[Recommended])] = recommended! {
    "IntelliSense" [
        "rust-lang.rust-analyzer" "rust-analyzer" "Rust" Full "Language server";
        "detachhead.basedpyright" "BasedPyright" "Python: types and completions" Full "Language server";
        "charliermarsh.ruff" "Ruff" "Python: linter and formatter" Full "Language server";
        "astral-sh.ty" "ty" "Python: fast type checker" Full "Language server";
        "vscode.typescript-language-features" "TypeScript and JavaScript" "TypeScript, JavaScript and React" Full "Language server";
        "llvm-vs-code-extensions.vscode-clangd" "clangd" "C and C++" Full "Language server";
        "golang.Go" "Go" "Go" Partial "Language server, Snippets for Go";
        "ziglang.vscode-zig" "Zig Language" "Zig" Full "Language server";
        "sumneko.lua" "Lua" "Lua" Full "Language server";
        "vscode.html-language-features" "HTML" "HTML" Full "Language server";
        "vscode.css-language-features" "CSS" "CSS, SCSS and Less" Full "Language server";
        "vscode.json-language-features" "JSON" "JSON" Full "Language server";
        "redhat.vscode-yaml" "YAML" "YAML" Full "Language server";
        "tamasfe.even-better-toml" "Even Better TOML" "TOML" Full "Language server";
        "mads-hartmann.bash-ide-vscode" "Bash IDE" "Shell scripts" Full "Language server";
    ]
    "File Icons" [
        "PKief.material-icon-theme" "Material Icon Theme" "Material Design icons for files and folders" Full "File icons";
        "vscode-icons-team.vscode-icons" "vscode-icons" "Colorful logos for files and folders" Full "File icons";
        "Catppuccin.catppuccin-vsc-icons" "Catppuccin Icons" "Soft outlined icons in four flavors" Full "File icons";
        "miguelsolorio.symbols" "Symbols" "A minimal icon theme" Full "File icons";
    ]
    "Themes" [
        "zhuangtongfa.material-theme" "One Dark Pro" "Atom's One Dark theme" Full "5 color themes";
        "GitHub.github-vscode-theme" "GitHub Theme" "The light and dark colors of GitHub" Full "9 color themes";
        "Catppuccin.catppuccin-vsc" "Catppuccin" "Soothing pastel themes" Full "4 color themes";
        "dracula-theme.theme-dracula" "Dracula Theme" "The famous dark theme" Full "2 color themes";
        "enkia.tokyo-night" "Tokyo Night" "The lights of downtown Tokyo at night" Full "3 color themes";
        "teabyii.ayu" "Ayu" "Bright colors in three flavors" Full "6 color themes, File icons";
        "jdinhlife.gruvbox" "Gruvbox Theme" "Retro groove colors" Full "6 color themes";
    ]
    "Snippets" [
        "EricSia.pythonsnippets3" "Python Snippets 3" "Python with examples" Full "Snippets for Python";
        "xabikos.JavaScriptSnippets" "JavaScript (ES6) code snippets" "JavaScript and TypeScript" Full "Snippets";
        "HansUXdev.bootstrap5-snippets" "Bootstrap 5 Snippets" "HTML with Bootstrap 5 and Font Awesome" Full "Snippets";
        "Nash.awesome-flutter-snippets" "Awesome Flutter Snippets" "Flutter widgets and classes" Full "Snippets for Dart";
    ]
};

impl Filter {
    pub const ALL: [Self; 4] = [
        Self::Themes,
        Self::FileIcons,
        Self::Snippets,
        Self::Languages,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Themes => "Themes",
            Self::FileIcons => "File Icons",
            Self::Snippets => "Snippets",
            Self::Languages => "Languages",
        }
    }

    /// Category on Open VSX, which counts file icons as themes.
    fn category(self) -> &'static str {
        match self {
            Self::Themes | Self::FileIcons => "Themes",
            Self::Snippets => "Snippets",
            Self::Languages => "Programming Languages",
        }
    }

    /// The recommendations of this kind.
    pub fn recommended(self) -> &'static [Recommended] {
        let group = match self {
            Self::Themes => "Themes",
            Self::FileIcons => "File Icons",
            Self::Snippets => "Snippets",
            Self::Languages => "IntelliSense",
        };
        let mut groups = RECOMMENDED.iter();
        groups
            .find(|(name, _)| *name == group)
            .map_or(&[], |(_, all)| all)
    }

    /// Whether an extension belongs here, as far as that is known.
    pub fn fits(self, verdict: Option<&Verdict>) -> bool {
        verdict.is_none_or(|verdict| match self {
            Self::Themes => verdict.has_themes,
            Self::FileIcons => verdict.has_icons,
            Self::Snippets | Self::Languages => true,
        })
    }

    fn query(self, typed: &str) -> String {
        match self {
            Self::FileIcons => format!("{typed} icons"),
            // The most downloaded extensions with this category do much else.
            Self::Snippets if typed.is_empty() => "snippets".to_owned(),
            _ => typed.to_owned(),
        }
    }
}

/// Something about one extension that a visible row needs.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Fetch {
    /// By the id of an extension.
    Listing(String),
    /// By the id of an extension.
    Manifest(String),
    /// By its address.
    Icon(String),
    /// The icon of an installed extension, by its file.
    IconFile(PathBuf),
}

impl Fetch {
    /// Pictures come from a storage of their own and do not hold up the rest.
    fn lane(&self) -> usize {
        usize::from(matches!(self, Self::Icon(_) | Self::IconFile(_)))
    }
}

pub enum Answer {
    Page { search: u64, result: Result<Page> },
    Listing(Fetch, Result<Option<Listing>>),
    Manifest(Fetch, String, Result<Manifest>),
    Icon(Fetch, String, Result<Vec<u8>>),
}

pub struct Market {
    /// Tells apart the answers for a market that is gone.
    pub born: u64,
    pub pictures: Pictures,
    /// Live data for the recommended extensions.
    pub listings: HashMap<&'static str, Listing>,
    /// `None` for extensions that could not be checked.
    pub verdicts: HashMap<String, Option<Verdict>>,
    asked: HashSet<Fetch>,
    running: [usize; 2],
    /// Why the last request for a row failed.
    pub problem: Option<String>,

    pub results: Vec<Listing>,
    /// Why the search failed.
    pub error: Option<String>,
    pub loading: bool,
    search: u64,
    /// Offset of the next page.
    next: usize,
    total: usize,
    due: Option<Instant>,
    pub scroll: f32,
    pub selected: Option<usize>,
}

impl Market {
    pub fn new(born: u64) -> Self {
        Self {
            born,
            pictures: Pictures::default(),
            listings: HashMap::new(),
            verdicts: HashMap::new(),
            asked: HashSet::new(),
            running: [0; 2],
            problem: None,
            results: Vec::new(),
            error: None,
            loading: false,
            search: 0,
            next: 0,
            total: 0,
            due: None,
            scroll: 0.0,
            selected: None,
        }
    }

    /// Searches once typing stops, or at once.
    pub fn search_soon(&mut self, now: bool) {
        self.due = Some(if now {
            Instant::now()
        } else {
            Instant::now() + TYPING
        });
    }

    /// Whether results are on their way.
    pub fn is_busy(&self) -> bool {
        self.loading || self.due.is_some()
    }

    pub fn has_more(&self) -> bool {
        self.next < self.total && !self.loading && self.error.is_none()
    }

    /// Asks again for everything that is missing.
    pub fn retry(&mut self) {
        self.problem = None;
        self.asked.clear();
        self.verdicts.retain(|_, verdict| verdict.is_some());
    }

    /// Time until the search has to start.
    pub fn wait(&self) -> Option<Duration> {
        Some(self.due?.saturating_duration_since(Instant::now()))
    }

    /// Takes in an answer. Those to older searches are dropped.
    pub fn answer(&mut self, answer: Answer) {
        match answer {
            Answer::Page { search, result } => {
                if search == self.search {
                    self.loading = false;
                    self.add_page(result);
                }
            }
            Answer::Listing(fetch, result) => {
                self.finished(&fetch);
                match (fetch, result) {
                    (Fetch::Listing(id), Ok(Some(listing))) => {
                        let mut known = RECOMMENDED.iter().flat_map(|(_, group)| group.iter());
                        if let Some(known) = known.find(|r| r.id == id) {
                            self.listings.insert(known.id, listing);
                        }
                    }
                    (_, Err(e)) => self.problem = Some(format!("{e:#}")),
                    _ => {}
                }
            }
            Answer::Manifest(fetch, id, result) => {
                self.finished(&fetch);
                self.verdicts
                    .insert(id, result.ok().map(|m| Verdict::new(&m)));
            }
            Answer::Icon(fetch, address, result) => {
                self.finished(&fetch);
                // A missing icon is no reason to complain: there is a placeholder.
                if let Ok(bytes) = result {
                    self.pictures.insert(&address, bytes);
                    // Only some pictures are kept, so it may be needed again.
                    self.asked.remove(&fetch);
                }
            }
        }
    }

    fn finished(&mut self, fetch: &Fetch) {
        let running = &mut self.running[fetch.lane()];
        *running = running.saturating_sub(1);
    }

    fn add_page(&mut self, result: Result<Page>) {
        let page = match result {
            Ok(page) => page,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                if self.next == 0 {
                    self.results.clear();
                }
                return;
            }
        };
        if self.next == 0 {
            self.results.clear();
            self.scroll = 0.0;
            self.selected = None;
        }
        self.next += PAGE;
        self.total = page.total;
        for listing in page.items {
            // Pages overlap when the order changes between two requests.
            if self.results.iter().all(|known| known.id != listing.id) {
                self.results.push(listing);
            }
        }
    }
}

impl App {
    /// Starts the search that is due, or goes back to the recommendations.
    pub(super) fn search_marketplace(&self, market: &mut Market) {
        if market.wait().is_none_or(|wait| !wait.is_zero()) {
            return;
        }
        market.due = None;
        // What failed before gets another chance.
        market.retry();
        market.search += 1;
        market.next = 0;
        market.error = None;
        market.loading = false;
        if self.extensions.is_searching() {
            self.load_page(market);
        } else {
            market.results.clear();
            market.scroll = 0.0;
        }
    }

    /// Requests the next page of results.
    pub(super) fn load_page(&self, market: &mut Market) {
        market.loading = true;
        market.error = None;
        let (born, search, offset) = (market.born, market.search, market.next);
        let typed = self.extensions.query.trim();
        let filter = self.extensions.filter;
        let query = filter.map_or_else(|| typed.to_owned(), |f| f.query(typed));
        self.spawn(move || {
            let mut result = registry::search(&query, filter.map(Filter::category), offset, PAGE);
            // Open VSX does not know that such a query names one extension.
            if let (Ok(page), 0, true) = (&mut result, offset, query.contains('.'))
                && !page
                    .items
                    .first()
                    .is_some_and(|l| l.id.eq_ignore_ascii_case(&query))
                && let Ok(Some(exact)) = registry::listing(&query)
            {
                page.items.retain(|l| l.id != exact.id);
                page.items.insert(0, exact);
            }
            Some(message(born, Answer::Page { search, result }))
        });
    }

    /// Requests something unless that was done before or too many requests are running. The row
    /// asks again in the next frame.
    pub(super) fn fetch(&self, market: &mut Market, fetch: Fetch) {
        let running = &mut market.running[fetch.lane()];
        if *running >= AT_ONCE || !market.asked.insert(fetch.clone()) {
            return;
        }
        *running += 1;
        let born = market.born;
        self.spawn(move || {
            let answer = match &fetch {
                Fetch::Listing(id) => {
                    let result = registry::listing(id);
                    Answer::Listing(fetch, result)
                }
                Fetch::Manifest(id) => {
                    let (id, result) = (id.clone(), registry::manifest(id));
                    Answer::Manifest(fetch, id, result)
                }
                Fetch::Icon(address) => {
                    let (address, result) = (address.clone(), registry::icon(address));
                    Answer::Icon(fetch, address, result)
                }
                Fetch::IconFile(file) => {
                    let (key, result) = (file.to_string_lossy().into_owned(), read_icon(file));
                    Answer::Icon(fetch, key, result)
                }
            };
            Some(message(born, answer))
        });
    }
}

/// Reads the icon of an installed extension.
pub fn read_icon(file: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(file)?
        .take(MAX_ICON + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_ICON, "the icon is too large");
    Ok(bytes)
}

fn message(born: u64, answer: Answer) -> Message {
    Message::Extension(Box::new(Event::Market(born, answer)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(ids: &[&str], total: usize) -> Result<Page> {
        let listing = |id: &&str| Listing {
            id: (*id).to_owned(),
            ..Listing::default()
        };
        Ok(Page {
            items: ids.iter().map(listing).collect(),
            total,
        })
    }

    #[test]
    fn late_answers_are_dropped_and_pages_add_up() {
        let mut market = Market::new(1);
        market.search = 2;
        market.answer(Answer::Page {
            search: 1,
            result: page(&["a.old"], 1),
        });
        assert!(market.results.is_empty());
        market.answer(Answer::Page {
            search: 2,
            result: page(&["a.a", "a.b"], 100),
        });
        assert!(market.has_more());
        market.answer(Answer::Page {
            search: 2,
            result: page(&["a.b", "a.c"], 40),
        });
        let ids: Vec<&str> = market.results.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids, ["a.a", "a.b", "a.c"]);
        assert!(!market.has_more());
        market.answer(Answer::Page {
            search: 2,
            result: Err(anyhow::anyhow!("offline")),
        });
        assert_eq!(
            (market.results.len(), market.error.as_deref()),
            (3, Some("offline"))
        );
        market.next = 0;
        market.answer(Answer::Page {
            search: 2,
            result: Err(anyhow::anyhow!("offline")),
        });
        assert!(market.results.is_empty(), "they belong to another search");
    }

    #[test]
    fn a_forgotten_icon_is_requested_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("icon.png");
        assert!(read_icon(&file).is_err());
        std::fs::write(&file, [1; 8]).unwrap();

        let (mut market, fetch) = (Market::new(1), Fetch::IconFile(file.clone()));
        market.asked.insert(fetch.clone());
        market.answer(Answer::Icon(
            fetch.clone(),
            "a".to_owned(),
            read_icon(&file),
        ));
        assert!(market.pictures.has("a") && !market.asked.contains(&fetch));

        std::fs::write(&file, vec![1; MAX_ICON as usize + 1]).unwrap();
        market.asked.insert(fetch.clone());
        market.answer(Answer::Icon(
            fetch.clone(),
            "b".to_owned(),
            read_icon(&file),
        ));
        assert!(
            !market.pictures.has("b") && market.asked.contains(&fetch),
            "not asked forever"
        );
    }

    #[test]
    fn recommendations_are_unique_and_have_valid_ids() {
        let ids: Vec<&str> = RECOMMENDED
            .iter()
            .flat_map(|(_, all)| all.iter())
            .map(|r| r.id)
            .collect();
        for (i, id) in ids.iter().enumerate() {
            assert!(
                !ids[..i].iter().any(|other| other.eq_ignore_ascii_case(id)),
                "{id}"
            );
            assert_eq!(id.split('.').count(), 2, "{id}");
        }
        for recommended in RECOMMENDED[0].1 {
            assert!(
                known_server(recommended.id),
                "{} has a server",
                recommended.id
            );
        }
        for filter in Filter::ALL {
            assert!(!filter.recommended().is_empty(), "{}", filter.label());
        }
    }

    #[test]
    fn verdicts_are_honest() {
        let parse = |json| Verdict::new(&Manifest::parse(json, None).unwrap());
        let theme = parse(
            r#"{"publisher": "a", "name": "b", "version": "1.0.0", "contributes": {"themes":
               [{"label": "X", "uiTheme": "vs-dark", "path": "./x.json"}]}}"#,
        );
        assert_eq!(theme.text, "Works: Color theme");
        assert!(Filter::Themes.fits(Some(&theme)) && Filter::Themes.fits(None));
        assert!(!Filter::FileIcons.fits(Some(&theme)));
        let code = parse(r#"{"publisher": "a", "name": "b", "version": "1.0.0", "main": "x.js"}"#);
        assert_eq!(
            (code.support, code.text.as_str()),
            (Support::None, "Not supported in Delta")
        );
    }
}
