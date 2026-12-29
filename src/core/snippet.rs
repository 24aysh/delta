//! Snippets in VS Code's format: reading snippet files, turning a body into text with tab stops,
//! and moving between those stops while the user fills them in.

use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use regex::Regex;
use serde_json::Value;

use super::buffer::{Buffer, Edit, EditKind, Selection};
use super::editing::{Cursors, leading_whitespace};
use super::settings::strip_jsonc;

/// Snippets nested deeper than this are cut off instead of overflowing the stack.
const MAX_DEPTH: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snippet {
    pub name: String,
    /// What to type to get it. Snippets without a prefix can only be picked from the list.
    pub prefixes: Vec<String>,
    pub body: Arc<str>,
    pub description: String,
    /// Language ids it is offered in; empty means all.
    pub scope: Vec<String>,
}

impl Snippet {
    pub fn applies_to(&self, lang: &str) -> bool {
        self.scope.is_empty() || self.scope.iter().any(|s| s == lang)
    }
}

/// Reads a snippet file. `language` limits its snippets to one language, as the name of a
/// `python.json` does; entries of `.code-snippets` files say themselves where they apply.
pub fn parse_file(text: &str, language: Option<&str>) -> Result<Vec<Snippet>> {
    let clean = strip_jsonc(text);
    if clean.trim().is_empty() {
        return Ok(Vec::new());
    }
    let root: serde_json::Map<String, Value> =
        serde_json::from_str(&clean).context("not a valid snippet file")?;
    let lines = |value: &Value| -> Option<String> {
        match value {
            Value::String(s) => Some(s.replace("\r\n", "\n")),
            Value::Array(items) => {
                let items: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
                Some(items.join("\n"))
            }
            _ => None,
        }
    };
    let mut out = Vec::new();
    for (name, entry) in root {
        let Some(body) = entry.get("body").and_then(lines) else {
            continue;
        };
        let prefixes = match entry.get("prefix") {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Array(all)) => all
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        };
        let scope = match (language, entry.get("scope").and_then(Value::as_str)) {
            (Some(language), _) => vec![language.to_owned()],
            (None, Some(scope)) => scope
                .split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect(),
            (None, None) => Vec::new(),
        };
        out.push(Snippet {
            prefixes,
            body: body.into(),
            description: entry.get("description").and_then(lines).unwrap_or_default(),
            scope,
            name,
        });
    }
    Ok(out)
}

pub fn read_file(path: &Path, language: Option<&str>) -> Result<Vec<Snippet>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("could not read {}", path.display()))?;
    parse_file(&text, language).with_context(|| path.display().to_string())
}

// ----- syntax -----------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Text(String),
    Stop {
        index: u32,
        children: Vec<Node>,
        choices: Vec<String>,
        transform: Option<Transform>,
    },
    Variable {
        name: String,
        default: Vec<Node>,
        transform: Option<Transform>,
    },
}

/// `/regex/replacement/flags`, applied to a variable or to another tab stop.
#[derive(Clone, Debug)]
pub struct Transform {
    regex: Regex,
    parts: Vec<Part>,
    all: bool,
}

impl PartialEq for Transform {
    fn eq(&self, other: &Self) -> bool {
        self.regex.as_str() == other.regex.as_str()
            && self.parts == other.parts
            && self.all == other.all
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Part {
    Text(String),
    Group { index: usize, how: How },
}

#[derive(Clone, Debug, PartialEq)]
enum How {
    Plain,
    Upcase,
    Downcase,
    Capitalize,
    PascalCase,
    CamelCase,
    /// Text for when the group matched, and for when it did not.
    Choose(String, String),
    /// The group itself, or this text when it did not match.
    Or(String),
}

impl Transform {
    fn apply(&self, value: &str) -> String {
        let replace = |captures: &regex::Captures<'_>| -> String {
            let mut out = String::new();
            for part in &self.parts {
                match part {
                    Part::Text(text) => out.push_str(text),
                    Part::Group { index, how } => {
                        let group = captures.get(*index).map_or("", |m| m.as_str());
                        match how {
                            How::Plain => out.push_str(group),
                            How::Upcase => out.push_str(&group.to_uppercase()),
                            How::Downcase => out.push_str(&group.to_lowercase()),
                            How::Capitalize => out.push_str(&capitalize(group)),
                            How::PascalCase => out.extend(words(group).map(capitalize)),
                            How::CamelCase => {
                                for (i, word) in words(group).enumerate() {
                                    if i == 0 {
                                        out.push_str(&uncapitalize(word));
                                    } else {
                                        out.push_str(&capitalize(word));
                                    }
                                }
                            }
                            How::Choose(yes, no) => {
                                out.push_str(if group.is_empty() { no } else { yes });
                            }
                            How::Or(no) if group.is_empty() => out.push_str(no),
                            How::Or(_) => out.push_str(group),
                        }
                    }
                }
            }
            out
        };
        if self.all {
            self.regex.replace_all(value, replace).into_owned()
        } else {
            self.regex.replace(value, replace).into_owned()
        }
    }
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    first.unwrap_or_default() + chars.as_str()
}

fn uncapitalize(word: &str) -> String {
    let mut chars = word.chars();
    let first = chars.next().map(|c| c.to_lowercase().to_string());
    first.unwrap_or_default() + chars.as_str()
}

struct Parser<'a> {
    rest: &'a str,
    /// How many bytes may still be read. What is not finished, like `${1:${2:`, is read again as
    /// text, which would take twice as long with every one more of them.
    budget: usize,
}

impl<'a> Parser<'a> {
    fn eat(&mut self, token: &str) -> bool {
        match self.rest.strip_prefix(token) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn next(&mut self) -> Option<char> {
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[c.len_utf8()..];
        self.budget = self.budget.saturating_sub(c.len_utf8());
        Some(c)
    }

    fn take_while(&mut self, f: impl Fn(char) -> bool) -> &'a str {
        let end = self.rest.find(|c| !f(c)).unwrap_or(self.rest.len());
        let (taken, rest) = self.rest.split_at(end);
        self.rest = rest;
        taken
    }

    /// Parses up to the end, or up to a closing brace inside a placeholder.
    fn nodes(&mut self, nested: bool, depth: usize) -> Vec<Node> {
        let mut out = Vec::new();
        let mut text = String::new();
        while let Some(c) = self.rest.chars().next() {
            match c {
                '}' if nested => break,
                '\\' => {
                    self.next();
                    // Only these can be escaped; any other backslash stands for itself.
                    match self.rest.chars().next() {
                        Some(c @ ('$' | '}' | '\\')) => {
                            self.next();
                            text.push(c);
                        }
                        _ => text.push('\\'),
                    }
                }
                '$' if depth < MAX_DEPTH && self.budget > 0 => {
                    let before = self.rest;
                    match self.dollar(depth) {
                        Some(node) => {
                            if !text.is_empty() {
                                out.push(Node::Text(std::mem::take(&mut text)));
                            }
                            out.push(node);
                        }
                        None => {
                            // Not a tab stop or variable after all.
                            self.rest = &before[1..];
                            text.push('$');
                        }
                    }
                }
                c => {
                    self.next();
                    text.push(c);
                }
            }
        }
        if !text.is_empty() {
            out.push(Node::Text(text));
        }
        out
    }

    /// Parses `$1`, `$NAME` or `${...}`.
    fn dollar(&mut self, depth: usize) -> Option<Node> {
        self.next();
        let braces = self.eat("{");
        let digits = self.take_while(|c| c.is_ascii_digit());
        if let Ok(index) = digits.parse::<u32>() {
            let stop = |children, choices, transform| Node::Stop {
                index,
                children,
                choices,
                transform,
            };
            if !braces || self.eat("}") {
                return Some(stop(Vec::new(), Vec::new(), None));
            }
            if self.eat(":") {
                let children = self.nodes(true, depth + 1);
                return self.eat("}").then(|| stop(children, Vec::new(), None));
            }
            if self.eat("|") {
                let choices = self.choices()?;
                let first = choices.first().cloned().unwrap_or_default();
                return Some(stop(vec![Node::Text(first)], choices, None));
            }
            let transform = self.transform()?;
            return Some(stop(Vec::new(), Vec::new(), Some(transform)));
        }
        let name = self
            .take_while(|c| c.is_ascii_alphanumeric() || c == '_')
            .to_owned();
        if name.is_empty() {
            return None;
        }
        let variable = |default, transform| Node::Variable {
            name,
            default,
            transform,
        };
        if !braces || self.eat("}") {
            return Some(variable(Vec::new(), None));
        }
        if self.eat(":") {
            let default = self.nodes(true, depth + 1);
            return self.eat("}").then(|| variable(default, None));
        }
        let transform = self.transform()?;
        Some(variable(Vec::new(), Some(transform)))
    }

    /// Parses the rest of `${1|one,two|}`.
    fn choices(&mut self) -> Option<Vec<String>> {
        let mut out = vec![String::new()];
        loop {
            let c = self.next()?;
            let last = out.last_mut()?;
            match c {
                '\\' => match self.next()? {
                    c @ (',' | '|' | '\\') => last.push(c),
                    c => last.extend(['\\', c]),
                },
                ',' => out.push(String::new()),
                '|' if self.eat("}") => return Some(out),
                c => last.push(c),
            }
        }
    }

    /// Parses `/regex/replacement/flags}`.
    fn transform(&mut self) -> Option<Transform> {
        if !self.eat("/") {
            return None;
        }
        let mut pattern = String::new();
        loop {
            match self.next()? {
                '/' => break,
                '\\' if self.eat("/") => pattern.push('/'),
                '\\' => pattern.extend(['\\', self.next()?]),
                c => pattern.push(c),
            }
        }
        let mut parts = Vec::new();
        let mut text = String::new();
        loop {
            let c = self.next()?;
            match c {
                '/' => break,
                '\\' => match self.next()? {
                    'n' => text.push('\n'),
                    't' => text.push('\t'),
                    c @ ('/' | '\\' | '$' | '}') => text.push(c),
                    c => text.extend(['\\', c]),
                },
                '$' => match self.group() {
                    Some(part) => {
                        if !text.is_empty() {
                            parts.push(Part::Text(std::mem::take(&mut text)));
                        }
                        parts.push(part);
                    }
                    None => text.push('$'),
                },
                c => text.push(c),
            }
        }
        if !text.is_empty() {
            parts.push(Part::Text(text));
        }
        let flags = self.take_while(|c| c != '}');
        if !self.eat("}") {
            return None;
        }
        // Preparing the expression is what takes the time.
        self.budget = self.budget.saturating_sub(1_000);
        let mut builder = regex::RegexBuilder::new(&pattern);
        builder
            .case_insensitive(flags.contains('i'))
            .multi_line(flags.contains('m'))
            .dot_matches_new_line(flags.contains('s'))
            .size_limit(1 << 20);
        Some(Transform {
            // JavaScript allows a few things this engine does not; such transforms do nothing.
            regex: builder.build().or_else(|_| Regex::new("$^")).ok()?,
            parts,
            all: flags.contains('g'),
        })
    }

    /// Parses `$1` or `${1:/upcase}` and its relatives, after the dollar sign.
    fn group(&mut self) -> Option<Part> {
        let before = self.rest;
        let part = self.try_group();
        if part.is_none() {
            self.rest = before;
        }
        part
    }

    fn try_group(&mut self) -> Option<Part> {
        let braces = self.eat("{");
        let index = self.take_while(|c| c.is_ascii_digit()).parse().ok()?;
        if !braces || self.eat("}") {
            return Some(Part::Group {
                index,
                how: How::Plain,
            });
        }
        if !self.eat(":") {
            return None;
        }
        let how = if self.eat("/") {
            let how = match self.take_while(|c| c.is_ascii_alphabetic()) {
                "upcase" => How::Upcase,
                "downcase" => How::Downcase,
                "capitalize" => How::Capitalize,
                "pascalcase" => How::PascalCase,
                "camelcase" => How::CamelCase,
                _ => How::Plain,
            };
            if !self.eat("}") {
                return None;
            }
            how
        } else if self.eat("+") {
            How::Choose(self.until('}')?, String::new())
        } else if self.eat("?") {
            let yes = self.until(':')?;
            How::Choose(yes, self.until('}')?)
        } else {
            self.eat("-");
            How::Or(self.until('}')?)
        };
        Some(Part::Group { index, how })
    }

    fn until(&mut self, end: char) -> Option<String> {
        let mut out = String::new();
        loop {
            match self.next()? {
                c if c == end => return Some(out),
                '\\' => match self.next()? {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    c => out.push(c),
                },
                c => out.push(c),
            }
        }
    }
}

// ----- expansion --------------------------------------------------------------------------------

/// Tab stops with the same number; editing one of them edits all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stop {
    pub ranges: Vec<Range<usize>>,
    pub choices: Vec<String>,
}

/// Text that is computed from a tab stop once the user has filled it in.
#[derive(Clone, Debug, PartialEq)]
struct Derived {
    /// Position in the list of stops.
    stop: usize,
    range: Range<usize>,
    transform: Transform,
}

/// The text of a snippet, with offsets in chars.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Expansion {
    pub text: String,
    /// In the order they are visited. The last one is where the cursor ends up.
    pub stops: Vec<Stop>,
    derived: Vec<Derived>,
}

/// What the text around the snippet contributes.
pub struct Surroundings<'a> {
    /// Indentation of the line that the snippet starts in.
    pub indent: &'a str,
    /// One level of indentation, which tabs in the snippet turn into.
    pub unit: &'a str,
    /// Value of a variable: `None` if there is no such variable.
    pub variable: &'a dyn Fn(&str) -> Option<String>,
}

struct Writer<'a> {
    around: &'a Surroundings<'a>,
    text: String,
    len: usize,
    /// Only whitespace so far on this line.
    leading: bool,
    stops: Vec<(u32, Stop)>,
    derived: Vec<(u32, Range<usize>, Transform)>,
    /// Contents of the stops, for the ones that have no contents of their own.
    defaults: Rc<[(u32, Rc<[Node]>)]>,
    /// How much more may be written: stops that show each other can double the text every time.
    budget: usize,
}

impl Writer<'_> {
    fn push(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                '\r' => {}
                '\n' => {
                    self.text.push('\n');
                    self.text.push_str(self.around.indent);
                    self.len += 1 + self.around.indent.chars().count();
                    self.leading = true;
                }
                '\t' if self.leading => {
                    self.text.push_str(self.around.unit);
                    self.len += self.around.unit.chars().count();
                }
                c => {
                    self.leading &= c == ' ';
                    self.text.push(c);
                    self.len += 1;
                }
            }
        }
    }

    fn stop(&mut self, index: u32) -> &mut Stop {
        let at = match self.stops.iter().position(|(i, _)| *i == index) {
            Some(at) => at,
            None => {
                self.stops.push((index, Stop::default()));
                self.stops.len() - 1
            }
        };
        &mut self.stops[at].1
    }

    /// Plain text of some nodes, as if they were inserted.
    fn plain(&mut self, nodes: &[Node], depth: usize) -> String {
        let mut inner = Writer {
            around: &Surroundings {
                indent: "",
                unit: "\t",
                variable: self.around.variable,
            },
            text: String::new(),
            len: 0,
            leading: false,
            stops: Vec::new(),
            derived: Vec::new(),
            defaults: Rc::clone(&self.defaults),
            budget: self.budget,
        };
        inner.write(nodes, depth + 1);
        self.budget = inner.budget;
        inner.text
    }

    fn default_of(&self, index: u32) -> Rc<[Node]> {
        let found = self.defaults.iter().find(|(i, _)| *i == index);
        found.map_or_else(|| Rc::from([]), |(_, nodes)| Rc::clone(nodes))
    }

    fn write(&mut self, nodes: &[Node], depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for node in nodes {
            let size = match node {
                Node::Text(text) => 1 + text.len(),
                _ => 1,
            };
            let Some(left) = self.budget.checked_sub(size) else {
                return;
            };
            self.budget = left;
            match node {
                Node::Text(text) => self.push(text),
                Node::Stop {
                    index,
                    transform: Some(transform),
                    ..
                } => {
                    let start = self.len;
                    let source = self.default_of(*index);
                    let value = transform.apply(&self.plain(&source, depth));
                    self.push(&value);
                    self.derived
                        .push((*index, start..self.len, transform.clone()));
                }
                Node::Stop {
                    index,
                    children,
                    choices,
                    ..
                } => {
                    let start = self.len;
                    // Reserves the place in the visiting order before nested stops take theirs.
                    self.stop(*index);
                    if children.is_empty() {
                        // Mirrors show what the stop with the default text shows.
                        let source = self.default_of(*index);
                        let value = self.plain(&source, depth);
                        self.push(&value);
                    } else {
                        self.write(children, depth + 1);
                    }
                    let range = start..self.len;
                    let stop = self.stop(*index);
                    stop.ranges.push(range);
                    if !choices.is_empty() {
                        stop.choices.clone_from(choices);
                    }
                }
                Node::Variable {
                    name,
                    default,
                    transform,
                } => match (self.around.variable)(name) {
                    Some(value) if !value.is_empty() || default.is_empty() => {
                        let value = match transform {
                            Some(transform) => transform.apply(&value),
                            None => value,
                        };
                        self.push(&value);
                    }
                    Some(_) => self.write(default, depth + 1),
                    // Not a variable: its default, or its name as something to fill in.
                    None if !default.is_empty() => self.write(default, depth + 1),
                    None => {
                        let start = self.len;
                        self.push(name);
                        // Unnamed stops come after the numbered ones.
                        let index = 1_000_000 + self.stops.len() as u32;
                        let range = start..self.len;
                        self.stop(index).ranges.push(range);
                    }
                },
            }
        }
    }
}

fn collect_defaults(nodes: &[Node], out: &mut Vec<(u32, Rc<[Node]>)>) {
    for node in nodes {
        match node {
            Node::Stop {
                index, children, ..
            } if !children.is_empty() => {
                if !out.iter().any(|(i, _)| i == index) {
                    // A stop inside itself would never end.
                    let children = without_stop(children, *index);
                    out.push((*index, children.into()));
                }
                collect_defaults(children, out);
            }
            Node::Variable { default, .. } => collect_defaults(default, out),
            _ => {}
        }
    }
}

fn without_stop(nodes: &[Node], index: u32) -> Vec<Node> {
    nodes
        .iter()
        .filter(|n| !matches!(n, Node::Stop { index: i, .. } if *i == index))
        .cloned()
        .collect()
}

/// Makes a snippet body that inserts `text` as it is.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '$' | '}' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Turns a snippet body into text.
pub fn expand(body: &str, around: &Surroundings<'_>) -> Expansion {
    let body = body.replace("\r\n", "\n");
    let mut parser = Parser {
        rest: &body,
        budget: 20_000 + 4 * body.len(),
    };
    let nodes = parser.nodes(false, 0);
    let mut defaults = Vec::new();
    collect_defaults(&nodes, &mut defaults);
    let mut writer = Writer {
        around,
        text: String::new(),
        len: 0,
        leading: false,
        stops: Vec::new(),
        derived: Vec::new(),
        defaults: defaults.into(),
        budget: 100_000 + 2 * body.len(),
    };
    writer.write(&nodes, 0);
    let end = writer.len;
    let mut stops = writer.stops;
    if !stops.iter().any(|(index, _)| *index == 0) {
        let stop = Stop {
            ranges: std::iter::once(end..end).collect(),
            choices: Vec::new(),
        };
        stops.push((0, stop));
    }
    // $0 is visited last.
    stops.sort_by_key(|(index, _)| if *index == 0 { u32::MAX } else { *index });
    let derived = writer
        .derived
        .into_iter()
        .filter_map(|(index, range, transform)| {
            let stop = stops.iter().position(|(i, _)| *i == index)?;
            Some(Derived {
                stop,
                range,
                transform,
            })
        })
        .collect();
    Expansion {
        text: writer.text,
        stops: stops.into_iter().map(|(_, stop)| stop).collect(),
        derived,
    }
}

// ----- filling in -------------------------------------------------------------------------------

/// A snippet that was just inserted and whose tab stops are being visited.
#[derive(Clone, Debug)]
pub struct Session {
    stops: Vec<Stop>,
    derived: Vec<Derived>,
    current: usize,
    seen: u64,
}

/// What a snippet replaces around each cursor, in chars.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Replace {
    pub before: usize,
    pub after: usize,
}

/// Inserts a snippet at every cursor and selects its first tab stop.
/// Returns a session if there is more than the final position to visit.
pub fn insert(
    buffer: &mut Buffer,
    cursors: &mut Cursors,
    body: &str,
    replace: Replace,
    unit: &str,
    variable: &dyn Fn(&str) -> Option<String>,
) -> Option<Session> {
    cursors.sync(buffer);
    let before = cursors.all().to_vec();
    let mut edits = Vec::with_capacity(before.len());
    let mut session: Option<Session> = None;
    let mut shift = 0isize;
    let mut floor = 0;
    for sel in &before {
        let start = sel.start().saturating_sub(replace.before).max(floor);
        let end = (sel.end() + replace.after)
            .min(buffer.len_chars())
            .max(start);
        floor = end;
        let line = buffer.line_of(start);
        let column = start - buffer.line_start(line);
        let indent: String = leading_whitespace(buffer, line)
            .chars()
            .take(column)
            .collect();
        let expansion = expand(
            body,
            &Surroundings {
                indent: &indent,
                unit,
                variable,
            },
        );
        let base = start.saturating_add_signed(shift);
        shift += expansion.text.chars().count() as isize - (end - start) as isize;
        let moved = |r: &Range<usize>| r.start + base..r.end + base;
        let mut stops: Vec<Stop> = expansion
            .stops
            .iter()
            .map(|s| Stop {
                ranges: s.ranges.iter().map(moved).collect(),
                choices: s.choices.clone(),
            })
            .collect();
        let mut derived: Vec<Derived> = expansion
            .derived
            .iter()
            .map(|d| Derived {
                range: moved(&d.range),
                ..d.clone()
            })
            .collect();
        match &mut session {
            // Every cursor gets the same snippet, so the stops line up.
            Some(all) => {
                for (all, one) in all.stops.iter_mut().zip(&mut stops) {
                    all.ranges.append(&mut one.ranges);
                }
                all.derived.append(&mut derived);
            }
            None => {
                session = Some(Session {
                    stops,
                    derived,
                    current: 0,
                    seen: 0,
                });
            }
        }
        edits.push(Edit::new(start..end, expansion.text));
    }
    let mut session = session?;
    let after = session.selections();
    buffer.apply(&edits, &before, &after, EditKind::Other);
    session.seen = buffer.version();
    cursors.restore(buffer, after);
    (session.stops.len() > 1).then_some(session)
}

impl Session {
    /// The current stop as selections.
    fn selections(&self) -> Vec<Selection> {
        let stop = &self.stops[self.current];
        stop.ranges
            .iter()
            .map(|r| Selection::new(r.start, r.end))
            .collect()
    }

    /// Alternatives for the current stop.
    pub fn choices(&self) -> &[String] {
        &self.stops[self.current].choices
    }

    /// Ranges of all stops that are still to be visited, for marking them.
    pub fn ranges(&self) -> impl Iterator<Item = (bool, &Range<usize>)> {
        let (last, current) = (self.stops.len() - 1, self.current);
        self.stops
            .iter()
            .enumerate()
            .filter(move |(i, _)| *i != last)
            .flat_map(move |(i, s)| s.ranges.iter().map(move |r| (i == current, r)))
    }

    /// Follows edits. Returns false when the snippet cannot be followed any longer.
    pub fn sync(&mut self, buffer: &Buffer) -> bool {
        if self.seen == buffer.version() {
            return true;
        }
        let Some(deltas) = buffer.deltas_since(self.seen) else {
            return false;
        };
        for delta in deltas {
            let (from, to) = (delta.at, delta.at + delta.removed);
            for (i, stop) in self.stops.iter_mut().enumerate() {
                for range in &mut stop.ranges {
                    // Text typed at the edge of the current stop belongs to it, and pushes every
                    // other stop that starts there along.
                    let active = i == self.current;
                    let touches = from >= range.start && to <= range.end;
                    if active && touches {
                        range.end = range.end - delta.removed + delta.inserted;
                        continue;
                    }
                    let start_moves = range.start > from || (range.start == from && !active);
                    let end_moves = range.end > from || (range.end == from && !active);
                    if start_moves {
                        range.start = follow(range.start, to, delta);
                    }
                    if end_moves {
                        range.end = follow(range.end, to, delta).max(range.start);
                    }
                }
            }
            for derived in &mut self.derived {
                let range = &mut derived.range;
                if range.start >= from {
                    range.start = follow(range.start, to, delta);
                }
                if range.end >= from {
                    range.end = follow(range.end, to, delta).max(range.start);
                }
            }
        }
        self.seen = buffer.version();
        let len = buffer.len_chars();
        self.stops
            .iter()
            .flat_map(|s| &s.ranges)
            .all(|r| r.end <= len)
    }

    /// Whether every cursor is still in the current stop.
    pub fn holds(&self, cursors: &Cursors) -> bool {
        let stop = &self.stops[self.current];
        cursors.all().iter().all(|sel| {
            stop.ranges
                .iter()
                .any(|r| r.start <= sel.start() && sel.end() <= r.end)
        })
    }

    /// Goes to the next or previous stop. Returns false when the last one has been reached.
    pub fn step(&mut self, forward: bool, buffer: &mut Buffer, cursors: &mut Cursors) -> bool {
        if !self.sync(buffer) {
            return false;
        }
        self.apply_transforms(buffer, cursors);
        let last = self.stops.len() - 1;
        self.current = if forward {
            (self.current + 1).min(last)
        } else {
            self.current.saturating_sub(1)
        };
        cursors.restore(buffer, self.selections());
        self.current != last
    }

    /// Recomputes the text that depends on the stop that is being left.
    fn apply_transforms(&mut self, buffer: &mut Buffer, cursors: &mut Cursors) {
        let sources = &self.stops[self.current].ranges;
        let due: Vec<usize> = (0..self.derived.len())
            .filter(|i| self.derived[*i].stop == self.current)
            .collect();
        let mut edits: Vec<(usize, Edit)> = Vec::new();
        for (n, i) in due.iter().enumerate() {
            let derived = &self.derived[*i];
            // With several cursors, each copy of the snippet looks at its own stop.
            let source = sources
                .get(n * sources.len() / due.len())
                .or(sources.first());
            let Some(source) = source else { continue };
            let text = derived.transform.apply(&buffer.slice(source.clone()));
            if buffer.slice(derived.range.clone()) != text {
                edits.push((*i, Edit::new(derived.range.clone(), text)));
            }
        }
        edits.sort_by_key(|(_, e)| e.range.start);
        edits.dedup_by(|(_, b), (_, a)| b.range.start < a.range.end);
        if edits.is_empty() {
            return;
        }
        let plain: Vec<Edit> = edits.iter().map(|(_, e)| e.clone()).collect();
        cursors.apply_edits(buffer, &plain);
        self.sync(buffer);
        // Following the edits cannot tell replaced text from text that was pushed aside.
        let mut shift = 0isize;
        for (i, edit) in edits {
            let start = edit.range.start.saturating_add_signed(shift);
            let len = edit.text.chars().count();
            shift += len as isize - edit.range.len() as isize;
            self.derived[i].range = start..start + len;
        }
    }
}

/// Where a position goes that lies at or behind the start of an edit ending at `to`.
fn follow(pos: usize, to: usize, delta: &super::buffer::Delta) -> usize {
    if pos >= to {
        pos - delta.removed + delta.inserted
    } else {
        delta.at + delta.inserted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expand_with(body: &str, indent: &str) -> Expansion {
        let variable = |name: &str| match name {
            "TM_FILENAME_BASE" => Some("my-component".to_owned()),
            "TM_SELECTED_TEXT" => Some(String::new()),
            _ => None,
        };
        expand(
            body,
            &Surroundings {
                indent,
                unit: "    ",
                variable: &variable,
            },
        )
    }

    fn stops(e: &Expansion) -> Vec<Vec<&str>> {
        let cut = |r: &Range<usize>| {
            let byte = |n: usize| {
                e.text
                    .char_indices()
                    .nth(n)
                    .map_or(e.text.len(), |(i, _)| i)
            };
            &e.text[byte(r.start)..byte(r.end)]
        };
        e.stops
            .iter()
            .map(|s| s.ranges.iter().map(cut).collect())
            .collect()
    }

    #[test]
    fn placeholders_mirror_and_nest() {
        let e = expand_with("for ${1:item} in ${2:list${3:s}} {\n\t$1.$0\n}", "  ");
        assert_eq!(e.text, "for item in lists {\n      item.\n  }");
        assert_eq!(
            stops(&e),
            [vec!["item", "item"], vec!["lists"], vec!["s"], vec![""]]
        );
        // Without $0 the cursor ends up behind the snippet.
        let e = expand_with("a$1b", "");
        assert_eq!((stops(&e).len(), e.stops[1].ranges[0].clone()), (2, 2..2));
    }

    #[test]
    fn escapes_choices_and_odd_dollars() {
        let e = expand_with(r"\$5 \} \\ $ ${ $$ ${1|a\,b,c|} \n", "");
        assert_eq!(e.text, r"$5 } \ $ ${ $$ a,b \n");
        let odd = r"a ${1:b} \} \n $x \\";
        assert_eq!(expand_with(&escape(odd), "").text, odd);
        assert_eq!(e.stops[0].choices, ["a,b", "c"]);
        for broken in [
            "${1",
            "${1:abc",
            "${1|a,b",
            "${VAR/a",
            "${1/(/x/}",
            "${",
            "$",
        ] {
            // Whatever it means, it must not hang or panic.
            assert!(!expand_with(broken, "").stops.is_empty(), "{broken}");
        }
        let deep = format!("{}{}", "${1:".repeat(500), "}".repeat(500));
        assert!(!expand_with(&deep, "").stops.is_empty());
        assert!(!expand_with("${1:$1} ${2:$3} ${3:$2}", "").stops.is_empty());
    }

    #[test]
    fn variables_and_transforms() {
        let e = expand_with("class ${TM_FILENAME_BASE/(.*)/${1:/pascalcase}/} {}", "");
        assert_eq!(e.text, "class MyComponent {}");
        let e = expand_with(
            "${TM_FILENAME_BASE/-/_/g} ${TM_SELECTED_TEXT:none} ${UNKNOWN:x} $NOPE",
            "",
        );
        assert_eq!(e.text, "my_component none x NOPE");
        let e = expand_with("${TM_FILENAME_BASE/(my)|(your)/${1:?yes:no}${2:-!}/}", "");
        assert_eq!(e.text, "yes!-component");
    }

    #[test]
    fn tab_stops_follow_typing() {
        let mut buffer = Buffer::from_text("  uses\nrest");
        let mut cursors = Cursors::default();
        cursors.set(Selection::caret(6));
        // The popular React snippet, whose setter name depends on the first stop.
        let body = "const [${1:state}, set${1/(.*)/${1:/capitalize}/}] = useState($2);$0";
        let replace = Replace {
            before: 4,
            after: 0,
        };
        let none = |_: &str| None;
        let mut session = insert(&mut buffer, &mut cursors, body, replace, "  ", &none).unwrap();
        assert_eq!(
            buffer.line_text(0),
            "  const [state, setState] = useState();"
        );
        assert_eq!(buffer.slice(cursors.primary().range()), "state");
        for c in ["c", "o", "u", "n", "t"] {
            cursors.insert(&mut buffer, c);
            assert!(session.sync(&buffer) && session.holds(&cursors));
        }
        assert!(session.step(true, &mut buffer, &mut cursors));
        assert_eq!(
            buffer.line_text(0),
            "  const [count, setCount] = useState();"
        );
        cursors.insert(&mut buffer, "0");
        assert!(session.sync(&buffer) && session.holds(&cursors));
        assert!(
            session.step(false, &mut buffer, &mut cursors),
            "can go back"
        );
        assert_eq!(buffer.slice(cursors.primary().range()), "count");
        assert!(session.step(true, &mut buffer, &mut cursors));
        assert!(!session.step(true, &mut buffer, &mut cursors), "ends at $0");
        assert_eq!(
            buffer.line_text(0),
            "  const [count, setCount] = useState(0);"
        );
        assert_eq!(cursors.primary().head, buffer.line_end(0));
        cursors.undo(&mut buffer);
    }

    #[test]
    fn mirrors_and_several_cursors_are_edited_together() {
        let mut buffer = Buffer::from_text("\n");
        let mut cursors = Cursors::default();
        cursors.set_all(vec![Selection::caret(0), Selection::caret(1)]);
        let none = |_: &str| None;
        let body = "<$1>$2</$1>";
        let mut session = insert(
            &mut buffer,
            &mut cursors,
            body,
            Replace::default(),
            "\t",
            &none,
        )
        .unwrap();
        assert_eq!(cursors.all().len(), 4);
        cursors.insert(&mut buffer, "b");
        assert!(session.sync(&buffer));
        assert_eq!(buffer.rope().to_string(), "<b></b>\n<b></b>");
        session.step(true, &mut buffer, &mut cursors);
        cursors.insert(&mut buffer, "x");
        assert_eq!(buffer.rope().to_string(), "<b>x</b>\n<b>x</b>");
    }

    #[test]
    fn plain_text_needs_no_session() {
        let mut buffer = Buffer::from_text("");
        let mut cursors = Cursors::default();
        let none = |_: &str| None;
        let session = insert(
            &mut buffer,
            &mut cursors,
            "abc",
            Replace::default(),
            "\t",
            &none,
        );
        assert!(session.is_none());
        assert_eq!(cursors.primary().head, 3);
    }

    #[test]
    fn files_in_vs_code_format() {
        let text = r#"{
            // A comment
            "Print": { "prefix": ["p", "print"], "body": ["print($1)", "$0"], "description": "x" },
            "Shared": { "prefix": "s", "body": "s", "scope": "javascript, typescript", },
            "No prefix": { "body": "n" },
            "Broken": 5,
        }"#;
        let all = parse_file(text, None).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].prefixes, ["p", "print"]);
        assert_eq!(&*all[0].body, "print($1)\n$0");
        assert!(all[1].applies_to("typescript") && !all[1].applies_to("rust"));
        assert!(all[2].applies_to("rust") && all[2].prefixes.is_empty());
        assert_eq!(
            parse_file(text, Some("python")).unwrap()[1].scope,
            ["python"]
        );
        assert!(parse_file("{ nope", None).is_err());
        assert!(parse_file("", None).unwrap().is_empty());
    }

    #[test]
    fn small_snippets_cannot_take_long() {
        let around = Surroundings {
            indent: "",
            unit: "    ",
            variable: &|_| None,
        };
        let start = std::time::Instant::now();
        // Stops that show the next one twice, and stops that never end.
        let doubling: String = (1..40)
            .map(|i| format!("${{{i}:${}${}}}", i + 1, i + 1))
            .collect();
        let transforms = "${1/(a|b)*/x/".repeat(500);
        for body in [
            doubling,
            "${1:".repeat(2_000),
            "${a:$1".repeat(2_000),
            transforms,
        ] {
            assert!(expand(&body, &around).text.len() < 1_000_000);
        }
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }
}
