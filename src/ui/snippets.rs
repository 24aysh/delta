//! Where snippets come from, what their variables stand for, and when suggestions open.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use super::app::{Action, App, Message};
use super::document::{Document, View};
use super::quick::Quick;
use super::suggest::{Item, Source, Suggest};
use super::theme::Theme;
use crate::core::buffer::{Buffer, Selection};
use crate::core::editing::{self, is_word};
use crate::core::files;
use crate::core::lang::{self, Language};
use crate::core::settings::write_with_parents;
use crate::core::snippet::{self, Replace, Snippet};
use crate::core::words;
use crate::lsp::Kind;

/// Delta's own snippets, for languages where nothing else is installed.
const BUNDLED: &[(&str, &str)] = &[
    ("c", include_str!("../../assets/snippets/c.json")),
    ("cpp", include_str!("../../assets/snippets/c.json")),
    ("cpp", include_str!("../../assets/snippets/cpp.json")),
    ("go", include_str!("../../assets/snippets/go.json")),
    ("html", include_str!("../../assets/snippets/html.json")),
    ("java", include_str!("../../assets/snippets/java.json")),
    (
        "javascript",
        include_str!("../../assets/snippets/javascript.json"),
    ),
    (
        "javascriptreact",
        include_str!("../../assets/snippets/javascript.json"),
    ),
    ("python", include_str!("../../assets/snippets/python.json")),
    ("rust", include_str!("../../assets/snippets/rust.json")),
    (
        "shellscript",
        include_str!("../../assets/snippets/shellscript.json"),
    ),
    (
        "typescript",
        include_str!("../../assets/snippets/javascript.json"),
    ),
    (
        "typescript",
        include_str!("../../assets/snippets/typescript.json"),
    ),
    (
        "typescriptreact",
        include_str!("../../assets/snippets/javascript.json"),
    ),
    (
        "typescriptreact",
        include_str!("../../assets/snippets/typescript.json"),
    ),
];

/// Snippets by language; `None` while the files are being read.
#[derive(Default)]
pub struct Snippets {
    by_language: HashMap<&'static str, Option<Rc<[Snippet]>>>,
}

impl Snippets {
    pub fn set(&mut self, language: &'static str, all: Vec<Snippet>) {
        self.by_language.insert(language, Some(all.into()));
    }

    /// Reads everything again when it is needed next.
    pub fn forget(&mut self) {
        self.by_language.clear();
    }
}

/// Why the popup opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Typing,
    /// A character after which a language server wants to be asked, such as a dot.
    Char(char),
    Explicit,
}

/// Reads all snippets for a language, the user's own first, and lists what went wrong.
fn read_all(
    language: &'static str,
    folders: &[PathBuf],
    from_extensions: &[PathBuf],
) -> (Vec<Snippet>, Vec<String>) {
    let mut all = Vec::new();
    let mut problems = Vec::new();
    let mut read = |path: &Path, language: Option<&str>| match snippet::read_file(path, language) {
        Ok(snippets) => snippets,
        Err(e) => {
            problems.push(format!("{e:#}"));
            Vec::new()
        }
    };
    for folder in folders {
        let own = folder.join(format!("{language}.json"));
        if own.is_file() {
            all.extend(read(&own, Some(language)));
        }
        for path in snippet_files(folder) {
            if path.extension().is_some_and(|e| e == "code-snippets") {
                all.extend(
                    read(&path, None)
                        .into_iter()
                        .filter(|s| s.applies_to(language)),
                );
            }
        }
    }
    for path in from_extensions {
        // These name their languages in the manifest, but may limit single snippets further.
        let snippets = read(path, None).into_iter();
        all.extend(snippets.filter(|s| s.applies_to(language)));
    }
    let taken: Vec<String> = all
        .iter()
        .flat_map(|s: &Snippet| s.prefixes.clone())
        .collect();
    for (_, text) in BUNDLED.iter().filter(|(id, _)| *id == language) {
        let bundled = snippet::parse_file(text, Some(language)).unwrap_or_default();
        all.extend(
            bundled
                .into_iter()
                .filter(|s| !s.prefixes.iter().any(|p| taken.contains(p))),
        );
    }
    (all, problems)
}

/// Snippet files in a folder, sorted by name.
fn snippet_files(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let is_snippets = |p: &PathBuf| {
        p.extension()
            .is_some_and(|e| e == "json" || e == "code-snippets")
    };
    let mut files: Vec<PathBuf> = entries.map(|e| e.path()).filter(is_snippets).collect();
    files.sort();
    files
}

/// Values for the variables in snippets, taken before the text changes.
pub struct Variables {
    path: Option<PathBuf>,
    root: Option<PathBuf>,
    clipboard: String,
    selection: String,
    line: String,
    word: String,
    line_number: usize,
    lang: &'static Language,
}

impl Variables {
    pub fn new(doc: &Document, view: &View, root: Option<&Path>, clipboard: &str) -> Self {
        let primary = view.cursors.primary();
        let line = doc.buffer.line_of(primary.head);
        Self {
            path: doc.path.clone(),
            root: root.map(Path::to_path_buf),
            clipboard: clipboard.to_owned(),
            selection: doc.buffer.slice(primary.range()),
            line: doc.buffer.line_text(line),
            word: doc
                .buffer
                .slice(editing::word_at(&doc.buffer, primary.head)),
            line_number: line,
            lang: doc.lang,
        }
    }

    /// The value of a variable, empty if there is nothing to put in, `None` if it is unknown.
    pub fn get(&self, name: &str) -> Option<String> {
        let path = self.path.as_deref();
        let text = |part: Option<&std::ffi::OsStr>| {
            part.map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let folder = path.and_then(Path::parent);
        let block = self.lang.block_comment;
        let value = match name {
            "TM_SELECTED_TEXT" => self.selection.clone(),
            "TM_CURRENT_LINE" => self.line.clone(),
            "TM_CURRENT_WORD" => self.word.clone(),
            "TM_LINE_INDEX" => self.line_number.to_string(),
            "TM_LINE_NUMBER" => (self.line_number + 1).to_string(),
            "TM_FILENAME" => text(path.and_then(Path::file_name)),
            "TM_FILENAME_BASE" => text(path.and_then(Path::file_stem)),
            "TM_DIRECTORY" => folder.map(|p| p.display().to_string()).unwrap_or_default(),
            "TM_DIRECTORY_BASE" => text(folder.and_then(Path::file_name)),
            "TM_FILEPATH" => path.map(|p| p.display().to_string()).unwrap_or_default(),
            "RELATIVE_FILEPATH" => {
                let relative = path
                    .zip(self.root.as_deref())
                    .and_then(|(p, r)| p.strip_prefix(r).ok());
                relative
                    .or(path)
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            }
            "WORKSPACE_NAME" => text(self.root.as_deref().and_then(Path::file_name)),
            "WORKSPACE_FOLDER" => self
                .root
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            "CLIPBOARD" => self.clipboard.clone(),
            "CURSOR_INDEX" => "0".to_owned(),
            "CURSOR_NUMBER" => "1".to_owned(),
            "RANDOM" => format!("{:06}", random() % 1_000_000),
            "RANDOM_HEX" => format!("{:06x}", random() % 0x100_0000),
            "UUID" => uuid(random(), random()),
            "LINE_COMMENT" => self.lang.line_comment.unwrap_or_default().to_owned(),
            "BLOCK_COMMENT_START" => block.map_or("", |b| b.0).to_owned(),
            "BLOCK_COMMENT_END" => block.map_or("", |b| b.1).to_owned(),
            _ => return time(name),
        };
        Some(value)
    }
}

fn random() -> u64 {
    // Every state is seeded by the system, which is plenty for placeholders.
    RandomState::new().build_hasher().finish()
}

fn uuid(a: u64, b: u64) -> String {
    let version = (a & 0xffff_ffff_ffff_0fff) | 0x4000;
    let variant = (b >> 2) | (0b10 << 62);
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        version >> 32,
        (version >> 16) & 0xffff,
        version & 0xffff,
        variant >> 48,
        variant & 0xffff_ffff_ffff
    )
}

/// The `CURRENT_…` variables.
fn time(name: &str) -> Option<String> {
    let format = match name.strip_prefix("CURRENT_")? {
        "YEAR" => "%Y",
        "YEAR_SHORT" => "%y",
        "MONTH" => "%m",
        "MONTH_NAME" => "%B",
        "MONTH_NAME_SHORT" => "%b",
        "DATE" => "%d",
        "DAY_NAME" => "%A",
        "DAY_NAME_SHORT" => "%a",
        "HOUR" => "%H",
        "MINUTE" => "%M",
        "SECOND" => "%S",
        "SECONDS_UNIX" => "%s",
        "TIMEZONE_OFFSET" => "%:z",
        _ => return None,
    };
    Some(jiff::ZonedDateTime::now().strftime(format).to_string())
}

/// Inserts a snippet at every cursor.
pub fn insert(doc: &mut Document, view: &mut View, body: &str, variables: &Variables) {
    let unit = doc.indent.unit();
    let value = |name: &str| variables.get(name);
    view.suggest = None;
    view.snippet = snippet::insert(
        &mut doc.buffer,
        &mut view.cursors,
        body,
        Replace::default(),
        &unit,
        &value,
    );
}

/// Chars at the end of `line` that begin the prefix of a snippet. Prefixes such as "#inc" or
/// "<div" reach further back than the word at the cursor.
fn overlap(line: &str, word: usize, prefix: &str) -> usize {
    if prefix.chars().all(is_word) {
        return word;
    }
    let longest = prefix.chars().count().min(line.chars().count());
    let begins = |n: &usize| {
        let tail = line.chars().skip(line.chars().count() - n);
        tail.flat_map(char::to_lowercase)
            .eq(prefix.chars().take(*n).flat_map(char::to_lowercase))
    };
    (word..=longest).rev().find(begins).unwrap_or(word)
}

fn snippet_items(snippets: &[Snippet], line: &str, word: usize, lang: &str) -> Vec<Item> {
    let mut items = Vec::new();
    for snippet in snippets {
        for prefix in &snippet.prefixes {
            let replace = Replace {
                before: overlap(line, word, prefix),
                after: 0,
            };
            let source = Source::Snippet(snippet.body.clone());
            let mut item = Item::new(prefix, Kind::Snippet, replace, source);
            item.detail.clone_from(&snippet.name);
            let about = if snippet.description.is_empty() {
                &snippet.name
            } else {
                &snippet.description
            };
            item.docs = Some(format!(
                "{about}\n\n```{lang}\n{}\n```",
                preview(&snippet.body)
            ));
            items.push(item);
        }
    }
    items
}

/// The text a snippet inserts, with its variables by name.
fn preview(body: &str) -> String {
    let around = snippet::Surroundings {
        indent: "",
        unit: "    ",
        variable: &|_| None,
    };
    snippet::expand(body, &around).text
}

/// Whether the cursor is in a comment or string, where suggestions would only disturb.
fn in_prose(doc: &Document, line: usize, column: usize, theme: &Theme) -> bool {
    let mut at = 0;
    for span in doc.highlighter.spans(line) {
        at += span.len as usize;
        if at + 1 >= column {
            return span.color.is_some_and(|c| theme.tokens.is_prose(c));
        }
    }
    false
}

/// The part of the cursor's line before it, and the length of the word at its end.
fn before_cursor(buffer: &Buffer, head: usize) -> (String, usize) {
    let line = buffer.line_start(buffer.line_of(head));
    // Nobody types into a word that is longer than this.
    let text = buffer.slice(line.max(head.saturating_sub(200))..head);
    let word = text.chars().rev().take_while(|c| is_word(*c)).count();
    (text, word)
}

/// Whether the word at the end of `line` comes after something like "value." or "Type::".
fn follows_access(line: &str, word: usize) -> bool {
    let end = line
        .char_indices()
        .nth_back(word.saturating_sub(1))
        .map_or(line.len(), |(i, _)| i);
    let before = &line[..if word == 0 { line.len() } else { end }];
    // Two dots are a range.
    (before.ends_with('.') && !before.ends_with(".."))
        || before.ends_with("::")
        || before.ends_with("->")
}

impl App {
    /// Snippets for a language; none until their files have been read in the background.
    pub(super) fn snippets_for(&mut self, language: &'static str) -> Rc<[Snippet]> {
        if let Some(known) = self.snippets.by_language.get(language) {
            return known.clone().unwrap_or_else(|| Rc::from([]));
        }
        self.snippets.by_language.insert(language, None);
        let mut folders = vec![self.paths.snippets.clone()];
        folders.extend(self.root.as_ref().map(|r| r.join(".vscode")));
        let from_extensions = self.extension_snippets(language);
        self.spawn(move || {
            let (all, problems) = read_all(language, &folders, &from_extensions);
            Some(Message::Snippets(language, all, problems))
        });
        Rc::from([])
    }

    /// Opens the suggestion popup at the cursor of the active editor.
    pub(super) fn open_suggestions(&mut self, why: Trigger) {
        let Some(lang) = self.active_doc().map(|d| d.lang) else {
            return;
        };
        let snippets = self.snippets_for(lang.id);
        let theme = Rc::clone(&self.theme);
        let id = self.new_id();
        let served = self.active_doc().map(|d| d.id);
        let served = served.is_some_and(|d| !self.languages.able(d, |c| c.completion).is_empty());
        let Some((doc, view)) = self.active_editor() else {
            return;
        };
        let head = view.cursors.primary().head;
        let (line, word) = before_cursor(&doc.buffer, head);
        let first = line
            .chars()
            .nth_back(word.saturating_sub(1))
            .filter(|_| word > 0);
        if why == Trigger::Typing {
            let row = doc.buffer.line_of(head);
            let column = head - doc.buffer.line_start(row);
            let quiet = matches!(lang.id, "plaintext" | "markdown" | "csv" | "diff" | "log");
            if quiet
                || first.is_none_or(|c| c.is_ascii_digit())
                || in_prose(doc, row, column, &theme)
            {
                return;
            }
        }
        let start = head - word;
        let mut suggest = Suggest::new(id, &doc.buffer, start, head, why != Trigger::Typing);
        // Only a language server knows the members of something.
        let is_member = served && follows_access(&line, word);
        if !is_member && !matches!(why, Trigger::Char(_)) {
            let mut items = snippet_items(&snippets, &line, word, lang.id);
            let replace = Replace {
                before: word,
                after: 0,
            };
            let keywords = lang::keywords(lang.id);
            let plain = |label: &str, kind, source| Item::new(label, kind, replace, source);
            items.extend(keywords.map(|k| plain(k, Kind::Keyword, Source::Keyword)));
            let known: Vec<&str> = lang::keywords(lang.id).collect();
            let words = words::nearby(doc.buffer.rope(), start..head, first);
            let words = words.iter().filter(|w| !known.contains(&w.as_str()));
            items.extend(words.map(|w| plain(w, Kind::Text, Source::Word)));
            suggest.add(None, items, &doc.buffer, head);
        }
        view.suggest = Some(suggest);
        let asked = self.request_completions(id, head, why);
        let Some((_, view)) = self.active_editor() else {
            return;
        };
        let Some(suggest) = &mut view.suggest else {
            return;
        };
        if asked {
            suggest.wait();
        } else if suggest.is_empty() {
            view.suggest = None;
        }
        self.ctx.request_repaint();
    }

    /// Shows the values that the current stop of a snippet offers.
    pub(super) fn open_choices(&mut self) {
        let id = self.new_id();
        let Some((doc, view)) = self.active_editor() else {
            return;
        };
        let Some(session) = &view.snippet else { return };
        let selected = view.cursors.primary();
        let items: Vec<Item> = session
            .choices()
            .iter()
            .enumerate()
            .map(|(i, choice)| {
                let mut item = Item::new(choice, Kind::Value, Replace::default(), Source::Choice);
                // The order in the snippet means something; the popup is not filtered by it.
                item.sort = Some(format!("{i:04}"));
                item
            })
            .collect();
        if items.is_empty() {
            return;
        }
        let at = selected.end();
        let mut suggest = Suggest::new(id, &doc.buffer, at, at, true);
        suggest.add(None, items, &doc.buffer, at);
        view.suggest = Some(suggest);
    }

    /// Lets the user pick a snippet for the active language.
    pub(super) fn pick_snippet(&mut self) {
        let Some(lang) = self.active_doc().map(|d| d.lang) else {
            return;
        };
        let snippets = self.snippets_for(lang.id);
        if snippets.is_empty() {
            self.note(format!("There are no snippets for {} yet.", lang.name));
            return;
        }
        self.quick = Some(Quick::snippets(&snippets));
    }

    pub(super) fn insert_snippet(&mut self, body: &Arc<str>) {
        let root = self.root.clone();
        let clipboard = self.clipboard.text.clone();
        let Some((doc, view)) = self.active_editor() else {
            return;
        };
        let variables = Variables::new(doc, view, root.as_deref(), &clipboard);
        insert(doc, view, body, &variables);
        view.reveal(super::document::Reveal::Minimal);
        self.open_choices();
        self.focus_editor();
    }

    /// Lets the user pick which snippet file to edit.
    pub(super) fn configure_snippets(&mut self) {
        let folder = self.paths.snippets.clone();
        let mut entries: Vec<(String, String, Action)> = Vec::new();
        let edit = |path: PathBuf, language| Action::EditSnippets { path, language };
        let mut existing = snippet_files(&folder);
        let project = self.root.as_ref().map(|r| r.join(".vscode"));
        existing.extend(project.iter().flat_map(|p| snippet_files(p)).filter(|p| {
            // Other JSON files in there are settings of VS Code.
            p.extension().is_some_and(|e| e == "code-snippets")
        }));
        for path in &existing {
            entries.push((
                files::file_name(path),
                "existing".to_owned(),
                edit(path.clone(), None),
            ));
        }
        let global = folder.join("global.code-snippets");
        if !existing.contains(&global) {
            let label = "New Global Snippets file...".to_owned();
            entries.push((label, "for all languages".to_owned(), edit(global, None)));
        }
        if let Some(project) = project {
            let path = project.join("project.code-snippets");
            if !existing.contains(&path) {
                let label = "New Snippets file for this folder...".to_owned();
                entries.push((label, "for all languages".to_owned(), edit(path, None)));
            }
        }
        let current = self.active_doc().map(|d| d.lang.id);
        let mut languages: Vec<&Language> = lang::LANGUAGES.iter().collect();
        languages.sort_by_key(|l| (Some(l.id) != current, l.name.to_lowercase()));
        for language in languages {
            let path = folder.join(format!("{}.json", language.id));
            if !existing.contains(&path) {
                let detail = format!("({})", language.id);
                entries.push((
                    language.name.to_owned(),
                    detail,
                    edit(path, Some(language.id)),
                ));
            }
        }
        self.quick = Some(Quick::snippet_files(entries));
    }

    /// Opens a snippet file, with an explained example if it is new.
    pub(super) fn edit_snippets(&mut self, path: &Path, language: Option<&'static str>) {
        let template = || template(language);
        if !path.exists()
            && let Err(e) = write_with_parents(path, &template())
        {
            return self.error(format!("{e:#}"));
        }
        self.open_path(path, false);
        if let Some((doc, view)) = self.active_editor() {
            // Behind the comments, where the first snippet goes.
            let text = doc.buffer.rope().to_string();
            if text == template() {
                let at = text.rfind("\n}").map_or(0, |i| text[..i].chars().count());
                view.cursors.set(Selection::caret(at));
            }
        }
    }
}

impl App {
    fn extension_snippets(&self, language: &str) -> Vec<PathBuf> {
        self.extensions.snippet_files(language)
    }

    /// Folder of the installed extension that brings a language server.
    pub(super) fn server_extension(&self, spec: &crate::lsp::servers::Spec) -> Option<PathBuf> {
        let installed = |id: &str| self.extensions.store().get(id).filter(|e| e.enabled);
        spec.extensions
            .iter()
            .find_map(|id| installed(id))
            .map(|e| e.dir.clone())
    }
}

fn template(language: Option<&str>) -> String {
    let scope = "\n\t//\t\t\"scope\": \"javascript,typescript\",";
    let (for_what, scope) = match language {
        Some(id) => (lang::by_id(id).name, ""),
        None => ("all languages, or for those named in \"scope\"", scope),
    };
    format!(
        "{{
\t// Your snippets for {for_what}. Type the prefix in an editor to get the body.
\t// $1, $2 are the places that Tab goes to, $0 is where the cursor ends up, and
\t// ${{1:name}} is a place with a default. ${{1|one,two|}} offers a choice. Variables such as
\t// $TM_FILENAME, $CURRENT_YEAR, $CLIPBOARD and $TM_SELECTED_TEXT are filled in.
\t//
\t//\t\"Print to console\": {{{scope}
\t//\t\t\"prefix\": \"log\",
\t//\t\t\"body\": [
\t//\t\t\t\"console.log('$1');\",
\t//\t\t\t\"$2\"
\t//\t\t],
\t//\t\t\"description\": \"Log output to console\"
\t//\t}}
}}
"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_are_told_from_other_words() {
        for (line, word) in [("os.pa", 2), ("é.", 0), ("a::B", 1), ("p->", 0)] {
            assert!(follows_access(line, word), "{line}");
        }
        for (line, word) in [("pa", 2), ("0..n", 1), ("", 0), ("a. b", 1)] {
            assert!(!follows_access(line, word), "{line}");
        }
    }

    #[test]
    fn bundled_snippets_and_templates_are_valid() {
        for (language, text) in BUNDLED {
            assert_eq!(lang::by_id(language).id, *language);
            let all = snippet::parse_file(text, Some(language)).unwrap();
            assert!(all.len() > 3, "{language}");
            for one in &all {
                assert!(
                    !one.prefixes.is_empty() && !one.description.is_empty(),
                    "{}",
                    one.name
                );
                assert!(
                    !preview(&one.body).contains("${"),
                    "{}: {}",
                    one.name,
                    preview(&one.body)
                );
            }
        }
        for language in [None, Some("python")] {
            assert!(
                snippet::parse_file(&template(language), language)
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn own_snippets_win_over_bundled_ones() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        write(
            "python.json",
            r#"{"mine": {"prefix": "for", "body": "mine"}}"#,
        );
        write(
            "a.code-snippets",
            r#"{"x": {"prefix": "x", "body": "x", "scope": "rust"}, "y": {"prefix": "y", "body": "y"}}"#,
        );
        write("b.code-snippets", "{ broken");
        let (all, problems) = read_all("python", &[dir.path().to_path_buf()], &[]);
        let with = |prefix: &str| {
            all.iter()
                .filter(|s| s.prefixes.iter().any(|p| p == prefix))
                .count()
        };
        assert_eq!((with("for"), with("x"), with("y")), (1, 0, 1));
        assert!(all.len() > 5);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn prefixes_with_symbols_reach_behind_the_word() {
        assert_eq!(overlap("  #in", 2, "#include"), 3);
        assert_eq!(overlap("  in", 2, "#include"), 2);
        assert_eq!(overlap("x.fo", 2, "for"), 2);
        assert_eq!(overlap("é#", 0, "#if"), 1);
        assert_eq!(overlap("", 0, "#if"), 0);
    }

    #[test]
    fn times_and_ids_look_right() {
        assert_eq!(time("CURRENT_YEAR").unwrap().len(), 4);
        assert!(
            time("CURRENT_SECONDS_UNIX")
                .unwrap()
                .parse::<u64>()
                .unwrap()
                > 1_700_000_000
        );
        assert_eq!(time("CURRENT_NONSENSE"), None);
        assert_eq!(
            uuid(u64::MAX, u64::MAX),
            "ffffffff-ffff-4fff-bfff-ffffffffffff"
        );
    }
}
