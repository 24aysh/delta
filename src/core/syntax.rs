//! Incremental syntax highlighting on top of syntect.
//!
//! The parser state is remembered for every few lines, so an edit only re-parses until the state
//! converges with what was there before.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use syntect::highlighting::{
    Color, FontStyle, HighlightIterator, HighlightState, Highlighter as Styler, ScopeSelectors,
    StyleModifier, Theme, ThemeItem, ThemeSettings,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

use super::buffer::Buffer;
use super::lang::Language;

const CHECKPOINT_EVERY: usize = 8;
/// Longer lines are shown without colors, as they would stall the parser.
const MAX_LINE: usize = 4_000;

pub type Rgb = [u8; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// Length in chars.
    pub len: u32,
    /// `None` means the editor's default foreground.
    pub color: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

/// Token colors for one color theme.
#[derive(Debug)]
pub struct TokenTheme {
    theme: Theme,
    foreground: Color,
    brackets: [Rgb; 3],
    /// Colors that mean "inside text", where brackets are not code.
    prose: Vec<Color>,
    names: NameColors,
}

/// Colors for names that a grammar leaves without a scope.
#[derive(Clone, Copy, Debug)]
struct NameColors {
    variable: Rgb,
    type_name: Rgb,
    constant: Rgb,
    keyword: Rgb,
}

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl NameColors {
    /// Color for the name at the start of `text`, going by the usual naming conventions.
    fn guess(&self, text: &str) -> Option<Rgb> {
        let end = text.find(|c| !is_name(c)).unwrap_or(text.len());
        let (name, after) = text.split_at(end);
        let first = name.chars().next()?;
        if first.is_numeric() {
            return None;
        }
        let shouting = name.len() > 1 && !name.contains(char::is_lowercase);
        Some(
            if after.starts_with("::") || (first.is_uppercase() && !shouting) {
                self.type_name
            } else if shouting && first.is_uppercase() {
                self.constant
            } else {
                self.variable
            },
        )
    }
}

impl TokenTheme {
    /// Builds from `(scope selector, settings)` rules in VS Code's `tokenColors` format.
    pub fn new(rules: &[(String, TokenStyle)], foreground: Rgb, brackets: [Rgb; 3]) -> Self {
        let foreground = to_color(foreground);
        let scopes: Vec<ThemeItem> = rules
            .iter()
            .filter_map(|(selector, style)| {
                Some(ThemeItem {
                    scope: selector.parse::<ScopeSelectors>().ok()?,
                    style: StyleModifier {
                        foreground: style.color.map(to_color),
                        background: None,
                        font_style: style.font_style.as_deref().map(parse_font_style),
                    },
                })
            })
            .collect();
        let theme = Theme {
            settings: ThemeSettings {
                foreground: Some(foreground),
                ..Default::default()
            },
            scopes,
            ..Default::default()
        };
        let styler = Styler::new(&theme);
        let prose = ["comment", "string", "string.regexp"]
            .iter()
            .filter_map(|scope| scope.parse::<ScopeStack>().ok())
            .map(|stack| styler.style_for_stack(stack.as_slice()).foreground)
            .collect();
        let color = |scope| color_of(&styler, scope, foreground);
        let names = NameColors {
            variable: color("variable.other.readwrite"),
            type_name: color("entity.name.type"),
            constant: color("variable.other.constant"),
            keyword: color("storage.type"),
        };
        Self {
            theme,
            foreground,
            brackets,
            prose,
            names,
        }
    }

    /// Color of text in a single scope.
    pub fn color_of(&self, scope: &str) -> Rgb {
        color_of(&Styler::new(&self.theme), scope, self.foreground)
    }

    /// Whether `color` is what comments and strings look like.
    pub fn is_prose(&self, color: Rgb) -> bool {
        self.prose.contains(&to_color(color))
    }
}

#[derive(Clone, Debug, Default)]
pub struct TokenStyle {
    pub color: Option<Rgb>,
    pub font_style: Option<String>,
}

fn color_of(styler: &Styler<'_>, scope: &str, default: Color) -> Rgb {
    let color = scope.parse::<ScopeStack>().map_or(default, |stack| {
        styler.style_for_stack(stack.as_slice()).foreground
    });
    [color.r, color.g, color.b]
}

fn to_color([r, g, b]: Rgb) -> Color {
    Color { r, g, b, a: 255 }
}

fn parse_font_style(s: &str) -> FontStyle {
    s.split_whitespace()
        .fold(FontStyle::empty(), |acc, word| match word {
            "bold" => acc | FontStyle::BOLD,
            "italic" => acc | FontStyle::ITALIC,
            "underline" => acc | FontStyle::UNDERLINE,
            _ => acc,
        })
}

/// All bundled grammars. The first call takes a moment, so warm it up from a background thread.
pub fn grammars() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(two_face::syntax::extra_newlines)
}

fn grammar_for(lang: &Language) -> &'static SyntaxReference {
    let set = grammars();
    let alias = match lang.id {
        "jsonc" => Some("json"),
        "dotenv" => Some("sh"),
        "javascriptreact" => Some("js"),
        _ => None,
    };
    alias
        .into_iter()
        .chain(lang.extensions.iter().copied())
        .chain([lang.id, lang.name])
        .find_map(|token| set.find_syntax_by_token(token))
        .unwrap_or_else(|| set.find_syntax_plain_text())
}

#[derive(Clone, PartialEq, Eq)]
struct State {
    parse: ParseState,
    style: HighlightState,
    depth: i32,
}

/// Languages whose Sublime grammars, unlike VS Code's, do not scope plain names.
const UNSCOPED_NAMES: &[&str] = &[
    "c", "cpp", "csharp", "dart", "go", "java", "kotlin", "python", "rust", "scala", "swift", "zig",
];

/// Highlighting for one buffer.
pub struct Highlighter {
    /// Color names by how they are written.
    guess_names: bool,
    grammar: Option<&'static SyntaxReference>,
    lines: Vec<Box<[Span]>>,
    /// State before a line, for some lines.
    states: Vec<Option<Box<State>>>,
    /// First line whose spans are out of date.
    dirty_from: usize,
    /// Convergence is only trusted after this line.
    dirty_until: usize,
    /// Lines before this one were parsed at least once with contiguous states.
    frontier: usize,
    seen: u64,
    generation: u64,
}

impl Highlighter {
    pub fn new(lang: &Language, buffer: &Buffer) -> Self {
        let plain = lang.id == "plaintext";
        let mut this = Self {
            guess_names: UNSCOPED_NAMES.contains(&lang.id),
            grammar: (!plain).then(|| grammar_for(lang)),
            lines: Vec::new(),
            states: Vec::new(),
            dirty_from: 0,
            dirty_until: 0,
            frontier: 0,
            seen: buffer.version(),
            generation: 0,
        };
        this.reset(buffer);
        this
    }

    /// Forgets everything, for example after a theme change.
    pub fn reset(&mut self, buffer: &Buffer) {
        let n = buffer.len_lines();
        self.lines = vec![Box::default(); n];
        self.states = vec![None; n];
        self.dirty_from = 0;
        self.dirty_until = 0;
        self.frontier = 0;
        self.seen = buffer.version();
        self.generation += 1;
    }

    pub fn spans(&self, line: usize) -> &[Span] {
        self.lines.get(line).map_or(&[], |l| l)
    }

    /// Changes whenever any span may have changed.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn sync(&mut self, buffer: &Buffer) {
        if self.seen == buffer.version() {
            return;
        }
        let Some(deltas) = buffer.deltas_since(self.seen) else {
            self.reset(buffer);
            return;
        };
        for delta in deltas {
            let first = delta.line;
            let removed_end = first + 1 + delta.lines_removed;
            if removed_end > self.lines.len() {
                self.reset(buffer);
                return;
            }
            let extra = delta.lines_inserted;
            // Keep the first line's old colors until it is parsed again, to avoid flicker.
            self.lines.splice(
                first + 1..removed_end,
                std::iter::repeat_with(Box::default).take(extra),
            );
            self.states.splice(
                first + 1..removed_end,
                std::iter::repeat_with(|| None).take(extra),
            );
            let shift = |line: usize| {
                if line > first + delta.lines_removed {
                    line - delta.lines_removed + extra
                } else {
                    line.min(first)
                }
            };
            self.dirty_until = shift(self.dirty_until).max(first + extra);
            self.frontier = shift(self.frontier);
            self.dirty_from = self.dirty_from.min(first);
        }
        self.seen = buffer.version();
        self.generation += 1;
        if self.lines.len() != buffer.len_lines() {
            self.reset(buffer);
        }
    }

    /// Parses until `until` is up to date or the time budget runs out.
    /// Returns true when there is more to do before `until`.
    pub fn advance(
        &mut self,
        buffer: &Buffer,
        theme: &TokenTheme,
        until: usize,
        budget: Duration,
    ) -> bool {
        self.sync(buffer);
        let Some(grammar) = self.grammar else {
            return false;
        };
        let until = until.min(self.lines.len());
        if self.dirty_from >= until {
            return false;
        }
        let started = Instant::now();
        let set = grammars();
        let styler = Styler::new(&theme.theme);

        let mut line = self.dirty_from;
        while line > 0 && self.states.get(line).is_none_or(Option::is_none) {
            line -= 1;
        }
        let mut state = match self.states.get(line).and_then(Option::as_deref) {
            Some(state) => state.clone(),
            None => {
                line = 0;
                State {
                    parse: ParseState::new(grammar),
                    style: HighlightState::new(&styler, ScopeStack::new()),
                    depth: 0,
                }
            }
        };
        self.generation += 1;
        let mut text = String::new();
        while line < until {
            if line > self.dirty_until
                && line < self.frontier
                && line > self.dirty_from
                && self.states[line].as_deref() == Some(&state)
            {
                // Same state as before the edit: everything up to the frontier is still right.
                self.dirty_from = self.frontier;
                self.dirty_until = 0;
                return self.dirty_from < until;
            }
            if line.is_multiple_of(CHECKPOINT_EVERY) || self.states[line].is_some() {
                self.states[line] = Some(Box::new(state.clone()));
            }
            text.clear();
            text.extend(buffer.rope().line(line).chunks());
            self.lines[line] = parse_line(&text, &mut state, set, &styler, theme, self.guess_names);
            line += 1;
            self.dirty_from = self.dirty_from.max(line);
            if started.elapsed() > budget {
                break;
            }
        }
        self.frontier = self.frontier.max(line);
        if self.dirty_from > self.dirty_until && self.dirty_from >= self.frontier {
            self.dirty_until = 0;
        }
        self.dirty_from < until
    }
}

/// Whether a line would stall the parser. For some grammars, the time grows with the third power of
/// the length if there are hundreds of blanks, for example. So the start of a long line is tried
/// first, and then always twice as much of it.
fn is_slow(text: &str, state: &ParseState, set: &SyntaxSet) -> bool {
    const HARMLESS: usize = 125;
    // Usually a tenth of a millisecond is enough.
    const PATIENCE: Duration = Duration::from_millis(8);
    let takes_long = |part: &str| {
        let started = Instant::now();
        // Errors come up again when the line is parsed.
        drop(state.clone().parse_line(part, set));
        started.elapsed() > PATIENCE
    };
    let lengths = std::iter::successors(Some(HARMLESS), |length| Some(2 * length));
    lengths
        .take_while(|length| 2 * length < text.len())
        .any(|length| {
            let part = &text[..text.floor_char_boundary(length)];
            // The first time, the expressions of the grammar are compiled as well.
            takes_long(part) && takes_long(part)
        })
}

fn parse_line(
    text: &str,
    state: &mut State,
    set: &SyntaxSet,
    styler: &Styler<'_>,
    theme: &TokenTheme,
    guess_names: bool,
) -> Box<[Span]> {
    if text.len() > MAX_LINE || is_slow(text, &state.parse, set) {
        return Box::default();
    }
    let Ok(ops) = state.parse.parse_line(text, set) else {
        return Box::default();
    };
    let mut spans: Vec<Span> = Vec::new();
    let mut push = |span: Span| match spans.last_mut() {
        Some(last)
            if (last.color, last.bold, last.italic, last.underline)
                == (span.color, span.bold, span.italic, span.underline) =>
        {
            last.len += span.len;
        }
        _ => spans.push(span),
    };
    let mut depth = state.depth;
    let mut offset = 0;
    for (style, piece) in HighlightIterator::new(&mut state.style, &ops, text, styler) {
        let color = style.foreground;
        let base = Span {
            len: 1,
            color: (color != theme.foreground).then_some([color.r, color.g, color.b]),
            bold: style.font_style.contains(FontStyle::BOLD),
            italic: style.font_style.contains(FontStyle::ITALIC),
            underline: style.font_style.contains(FontStyle::UNDERLINE),
        };
        let code = !theme.prose.contains(&color);
        // Rust's grammar has the same scope for `let` and for `usize`.
        let declares = guess_names && matches!(piece, "let" | "const" | "static");
        let unscoped = guess_names && base.color.is_none();
        let mut name = None;
        for (at, c) in piece.char_indices().filter(|(_, c)| *c != '\n') {
            let color = match c {
                '(' | '[' | '{' if code => {
                    depth += 1;
                    Some(theme.brackets[(depth - 1).rem_euclid(3) as usize])
                }
                ')' | ']' | '}' if code => {
                    depth = (depth - 1).max(0);
                    Some(theme.brackets[depth.rem_euclid(3) as usize])
                }
                _ if declares => Some(theme.names.keyword),
                c if unscoped && is_name(c) => {
                    *name.get_or_insert_with(|| theme.names.guess(&text[offset + at..]))
                }
                _ => {
                    name = None;
                    base.color
                }
            };
            push(Span { color, ..base });
        }
        offset += piece.len();
    }
    state.depth = depth;
    spans.into_boxed_slice()
}

/// Scope names on every char of `text`, for tuning themes and for tests.
pub fn scopes_of(lang: &Language, text: &str) -> Vec<(String, String)> {
    let set = grammars();
    let mut parse = ParseState::new(grammar_for(lang));
    let mut stack = ScopeStack::new();
    let mut out = Vec::new();
    for line in syntect::util::LinesWithEndings::from(text) {
        let Ok(ops) = parse.parse_line(line, set) else {
            continue;
        };
        for (piece, op) in syntect::easy::ScopeRegionIterator::new(&ops, line) {
            if stack.apply(op).is_err() || piece.trim().is_empty() {
                continue;
            }
            let names: Vec<String> = stack.as_slice().iter().map(ToString::to_string).collect();
            out.push((piece.to_owned(), names.join(" ")));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::buffer::{Edit, EditKind};
    use super::super::lang;
    use super::*;

    fn theme() -> TokenTheme {
        let rule = |scope: &str, color: Rgb| {
            let style = TokenStyle {
                color: Some(color),
                font_style: None,
            };
            (scope.to_owned(), style)
        };
        TokenTheme::new(
            &[
                rule("comment", [1, 1, 1]),
                rule("string", [2, 2, 2]),
                rule("keyword, storage", [3, 3, 3]),
            ],
            [200, 200, 200],
            [[10, 0, 0], [20, 0, 0], [30, 0, 0]],
        )
    }

    #[test]
    fn unscoped_names_are_guessed() {
        let mut theme = theme();
        theme.names = NameColors {
            variable: [4, 4, 4],
            type_name: [5, 5, 5],
            constant: [6, 6, 6],
            keyword: [7, 7, 7],
        };
        let colors = |id: &str, text: &str| -> Vec<(String, Option<Rgb>)> {
            let buffer = Buffer::from_text(text);
            let mut h = Highlighter::new(lang::by_id(id), &buffer);
            while h.advance(&buffer, &theme, 1, Duration::from_secs(5)) {}
            let mut chars = text.chars();
            h.spans(0)
                .iter()
                .map(|s| (chars.by_ref().take(s.len as usize).collect(), s.color))
                .collect()
        };
        let rust = colors("rust", "let count = std::MAX_X + HashMap::new2(x1, 12);");
        let color_of = |name: &str| rust.iter().find(|(s, _)| s == name).map(|(_, c)| *c);
        assert_eq!(color_of("let"), Some(Some([7, 7, 7])));
        assert_eq!(color_of("count"), Some(Some([4, 4, 4])));
        assert_eq!(color_of("std"), Some(Some([5, 5, 5])));
        assert_eq!(color_of("HashMap"), Some(Some([5, 5, 5])));
        assert_eq!(color_of("x1"), Some(Some([4, 4, 4])));
        let markdown = colors("markdown", "Some text");
        assert_eq!(markdown, [("Some text".to_owned(), None)]);
    }

    fn all_spans(h: &Highlighter, n: usize) -> Vec<Vec<Span>> {
        (0..n).map(|l| h.spans(l).to_vec()).collect()
    }

    const FOREVER: Duration = Duration::from_secs(60);

    #[test]
    fn every_grammar_resolves() {
        for lang in lang::LANGUAGES.iter().skip(1) {
            let grammar = grammar_for(lang);
            if grammar.name == "Plain Text" {
                assert!(
                    matches!(lang.id, "csv" | "fsharp" | "ignore"),
                    "{} has no grammar",
                    lang.id
                );
            }
        }
    }

    #[test]
    fn colors_keywords_and_brackets() {
        let buffer = Buffer::from_text("fn a() { b(\"(\") } // {\n");
        let mut h = Highlighter::new(lang::by_id("rust"), &buffer);
        assert!(!h.advance(&buffer, &theme(), 10, FOREVER));
        let spans = h.spans(0);
        assert_eq!(spans[0].color, Some([3, 3, 3]));
        let brackets = spans
            .iter()
            .filter(|s| s.color.is_some_and(|c| c[0] >= 10 && c[1] == 0))
            .map(|s| s.len)
            .sum::<u32>();
        assert_eq!(
            brackets, 6,
            "brackets in strings and comments are not colored"
        );
        assert_eq!(
            spans.iter().map(|s| s.len).sum::<u32>() as usize,
            buffer.line_len(0)
        );
    }

    #[test]
    fn incremental_result_equals_full_parse() {
        let mut text = String::new();
        for i in 0..200 {
            text.push_str(&format!("fn f{i}() {{ let s = \"x\"; }} // c\n"));
        }
        let mut buffer = Buffer::from_text(&text);
        let theme = theme();
        let mut h = Highlighter::new(lang::by_id("rust"), &buffer);
        h.advance(&buffer, &theme, usize::MAX, FOREVER);

        // Opening a block comment changes everything below; closing it changes it back.
        let edits = [
            Edit::new(
                buffer.line_start(50)..buffer.line_start(50),
                "/*\nnew line\n",
            ),
            Edit::new(buffer.line_start(80)..buffer.line_start(82), ""),
            Edit::new(
                buffer.line_start(120)..buffer.line_start(120),
                "*/ let x = 1;",
            ),
        ];
        for edit in edits {
            buffer.apply(&[edit], &[], &[], EditKind::Other);
            h.advance(&buffer, &theme, usize::MAX, FOREVER);
            let mut fresh = Highlighter::new(lang::by_id("rust"), &buffer);
            fresh.advance(&buffer, &theme, usize::MAX, FOREVER);
            let n = buffer.len_lines();
            assert_eq!(all_spans(&h, n), all_spans(&fresh, n));
        }
        buffer.undo();
        h.advance(&buffer, &theme, usize::MAX, FOREVER);
        let mut fresh = Highlighter::new(lang::by_id("rust"), &buffer);
        fresh.advance(&buffer, &theme, usize::MAX, FOREVER);
        let n = buffer.len_lines();
        assert_eq!(all_spans(&h, n), all_spans(&fresh, n));
    }

    #[test]
    fn budget_leaves_work_for_later_and_resumes() {
        let text = "let a = \"b\";\n".repeat(500);
        let buffer = Buffer::from_text(&text);
        let theme = theme();
        let mut h = Highlighter::new(lang::by_id("rust"), &buffer);
        assert!(h.advance(&buffer, &theme, 500, Duration::ZERO));
        while h.advance(&buffer, &theme, 500, Duration::from_micros(200)) {}
        assert!(!h.spans(499).is_empty());
    }

    #[test]
    fn odd_lines_do_not_stall() {
        let odd = [
            ("ini", format!("{}x", " ".repeat(3_500))),
            ("csharp", format!("a{}x", " ".repeat(3_500))),
            ("scss", format!("a {}", "a:".repeat(1_700))),
            ("less", "a(".repeat(1_700)),
        ];
        for (id, line) in odd {
            let buffer = Buffer::from_text(&line);
            let lang = lang::by_id(id);
            let mut highlighter = Highlighter::new(lang, &buffer);
            let started = Instant::now();
            highlighter.advance(&buffer, &theme(), 1, Duration::from_secs(1));
            assert!(started.elapsed() < Duration::from_secs(1), "{id}");
        }
        // Long lines that are not odd keep their colors.
        let line = "let a = \"text\"; ".repeat(200);
        let buffer = Buffer::from_text(&line);
        let mut highlighter = Highlighter::new(lang::by_id("rust"), &buffer);
        highlighter.advance(&buffer, &theme(), 1, Duration::from_secs(1));
        assert!(highlighter.spans(0).len() > 400);
    }
}
