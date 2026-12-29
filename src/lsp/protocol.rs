//! The parts of the Language Server Protocol that Delta uses, as plain data.
//!
//! Servers are read leniently: an entry that makes no sense is skipped, the rest of its list stays.

use std::ops::Range;
use std::path::{Path, PathBuf};

use ropey::Rope;
use serde_json::Value;

/// Longer completion lists are cut, which makes them incomplete.
const MAX_COMPLETIONS: usize = 5000;
/// Limit for all other lists.
const MAX_RESULTS: usize = 20_000;
/// More problems in one file help nobody.
const MAX_DIAGNOSTICS: usize = 1_000;
/// Longest text beside a completion, in chars.
const MAX_DETAIL: usize = 200;

// ----- positions --------------------------------------------------------------------------------

/// A place in a text. `character` counts the units of the server's [`Encoding`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    pub start: Position,
    pub end: Position,
}

/// What a server counts within a line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    #[default]
    Utf16,
    Utf32,
}

impl Encoding {
    /// Units before the char at `offset`, counted from the start of the text. The rope keeps these
    /// sums, so even a file that is one huge line is fast.
    fn units(self, rope: &Rope, offset: usize) -> usize {
        match self {
            Self::Utf8 => rope.char_to_byte(offset),
            Self::Utf16 => rope.char_to_utf16_cu(offset),
            Self::Utf32 => offset,
        }
    }

    pub fn position(self, rope: &Rope, offset: usize) -> Position {
        let offset = offset.min(rope.len_chars());
        let line = rope.char_to_line(offset);
        let character = self.units(rope, offset) - self.units(rope, rope.line_to_char(line));
        Position {
            line: u32::try_from(line).unwrap_or(u32::MAX),
            character: u32::try_from(character).unwrap_or(u32::MAX),
        }
    }

    /// The char at a position. Positions behind the end of a line or of the text move there.
    pub fn offset(self, rope: &Rope, position: Position) -> usize {
        let line = position.line as usize;
        if line >= rope.len_lines() {
            return rope.len_chars();
        }
        let start = rope.line_to_char(line);
        let next = rope.line_to_char(line + 1);
        let end = if next > start && rope.char(next - 1) == '\n' {
            next - 1
        } else {
            next
        };
        let units = self.units(rope, start) + position.character as usize;
        let offset = match self {
            Self::Utf8 => rope.byte_to_char(units.min(rope.len_bytes())),
            Self::Utf16 => rope.utf16_cu_to_char(units.min(rope.len_utf16_cu())),
            Self::Utf32 => units,
        };
        offset.min(end)
    }

    pub fn range(self, rope: &Rope, span: Span) -> Range<usize> {
        let (a, b) = (self.offset(rope, span.start), self.offset(rope, span.end));
        a.min(b)..a.max(b)
    }

    pub(super) fn span(self, rope: &Rope, range: &Range<usize>) -> Span {
        Span {
            start: self.position(rope, range.start),
            end: self.position(rope, range.end),
        }
    }
}

// ----- data -------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub span: Span,
    pub text: String,
}

/// One step of an edit that spans files. The steps are meant to be done in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// The edits are sorted, do not overlap, and all refer to the text before the first of them.
    Edit {
        path: PathBuf,
        /// The version of the text that the edits are for, if the server says so.
        version: Option<u64>,
        edits: Vec<TextEdit>,
    },
    Create {
        path: PathBuf,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    Delete {
        path: PathBuf,
    },
}

/// What a completion or symbol is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    #[default]
    Text,
    Method,
    Function,
    Constructor,
    Field,
    Variable,
    Class,
    Interface,
    Module,
    Property,
    Unit,
    Value,
    Enum,
    Keyword,
    Snippet,
    Color,
    File,
    Reference,
    Folder,
    EnumMember,
    Constant,
    Struct,
    Event,
    Operator,
    TypeParameter,
    // The rest exists for symbols only.
    Namespace,
    Package,
    String,
    Number,
    Boolean,
    Array,
    Object,
    Key,
    Null,
}

impl Kind {
    /// In the order of the protocol, which counts from one.
    const COMPLETIONS: [Self; 25] = [
        Self::Text,
        Self::Method,
        Self::Function,
        Self::Constructor,
        Self::Field,
        Self::Variable,
        Self::Class,
        Self::Interface,
        Self::Module,
        Self::Property,
        Self::Unit,
        Self::Value,
        Self::Enum,
        Self::Keyword,
        Self::Snippet,
        Self::Color,
        Self::File,
        Self::Reference,
        Self::Folder,
        Self::EnumMember,
        Self::Constant,
        Self::Struct,
        Self::Event,
        Self::Operator,
        Self::TypeParameter,
    ];
    const SYMBOLS: [Self; 26] = [
        Self::File,
        Self::Module,
        Self::Namespace,
        Self::Package,
        Self::Class,
        Self::Method,
        Self::Property,
        Self::Field,
        Self::Constructor,
        Self::Enum,
        Self::Interface,
        Self::Function,
        Self::Variable,
        Self::Constant,
        Self::String,
        Self::Number,
        Self::Boolean,
        Self::Array,
        Self::Object,
        Self::Key,
        Self::Null,
        Self::EnumMember,
        Self::Struct,
        Self::Event,
        Self::Operator,
        Self::TypeParameter,
    ];

    fn read(item: &Value, kinds: &[Self]) -> Self {
        let number = item.get("kind").and_then(Value::as_u64).unwrap_or(0);
        let index = usize::try_from(number).unwrap_or(0).checked_sub(1);
        index
            .and_then(|i| kinds.get(i))
            .copied()
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompletionItem {
    pub label: String,
    /// Type, signature or origin, in one short line.
    pub detail: String,
    pub kind: Kind,
    /// What to sort and filter by; the label if missing.
    pub sort: Option<String>,
    pub filter: Option<String>,
    pub text: String,
    /// `text` is a snippet with tab stops.
    pub snippet: bool,
    /// What `text` replaces; the word before the cursor if missing.
    pub span: Option<Span>,
    /// Further edits elsewhere in the file, such as an import. Sorted.
    pub additional: Vec<TextEdit>,
    /// Markdown.
    pub documentation: Option<String>,
    pub deprecated: bool,
    pub preselect: bool,
    /// To run once the item is inserted.
    pub command: Option<Value>,
    /// Present if the server has more to say when it is asked to resolve this.
    pub raw: Option<Box<Value>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Completions {
    pub items: Vec<CompletionItem>,
    /// More typing can bring up items that are not in the list, so ask again.
    pub incomplete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hover {
    pub markdown: String,
    pub span: Option<Span>,
}

/// The signature that fits a call best.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub label: String,
    /// The current parameter, as chars of the label.
    pub parameter: Option<Range<usize>>,
    /// Markdown, of the current parameter and of the function.
    pub documentation: Option<String>,
    /// Which of the `count` overloads this is, from zero.
    pub index: usize,
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub path: PathBuf,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    /// The class, module or the like around it; may be empty.
    pub container: String,
    pub kind: Kind,
    /// Missing if it is in the file that was asked about.
    pub path: Option<PathBuf>,
    /// Where its name is.
    pub span: Span,
    pub depth: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    pub span: Span,
    pub severity: Severity,
    pub message: String,
    pub source: String,
    pub code: String,
    /// Code without effect, which is shown faded.
    pub unnecessary: bool,
    pub deprecated: bool,
    /// For the server, when it is asked for code actions.
    pub raw: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CodeAction {
    pub title: String,
    /// Such as `quickfix` or `refactor.extract`; may be empty.
    pub kind: String,
    pub preferred: bool,
    pub edit: Option<Vec<Change>>,
    /// To run after the edit.
    pub command: Option<Value>,
    /// Present if the edit is missing until the server is asked to resolve this.
    pub raw: Option<Box<Value>>,
}

// ----- paths ------------------------------------------------------------------------------------

/// The `file://` address of an absolute path, written like VS Code does.
pub fn uri(path: &Path) -> String {
    let bytes = path.as_os_str().as_encoded_bytes();
    if cfg!(windows) {
        from_windows(bytes)
    } else {
        address(bytes)
    }
}

/// `C:\dir\file` is `/c:/dir/file` in an address, and `\\server\share` begins with the server.
fn from_windows(path: &[u8]) -> String {
    let slash = |b: &u8| if *b == b'\\' { b'/' } else { *b };
    let path: Vec<u8> = path.iter().map(slash).collect();
    match path.as_slice() {
        [b'/', b'/', share @ ..] => address(share),
        [drive, b':', rest @ ..] => {
            address(&[&[b'/', drive.to_ascii_lowercase(), b':'], rest].concat())
        }
        _ => address(&path),
    }
}

fn address(path: &[u8]) -> String {
    let mut out = String::from("file://");
    for &byte in path {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The file behind an address, or `None` if it is not on this computer.
pub fn path(uri: &str) -> Option<PathBuf> {
    let path = decode(uri)?;
    if cfg!(windows) {
        Some(to_windows(&path).into())
    } else {
        // Other computers have no place among the files.
        path.starts_with('/').then(|| path.into())
    }
}

/// The opposite of [`from_windows`]. Servers write the drive in either case.
fn to_windows(path: &str) -> String {
    let plain = path.replace('/', "\\");
    match plain.as_bytes() {
        [b'\\', drive, b':', ..] if drive.is_ascii_alphabetic() => {
            format!("{}{}", char::from(drive.to_ascii_uppercase()), &plain[2..])
        }
        [b'\\', ..] => plain,
        _ => format!("\\\\{plain}"),
    }
}

fn decode(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let rest = rest.split(['?', '#']).next()?;
    let mut bytes = Vec::with_capacity(rest.len());
    let mut tail = rest.as_bytes();
    while let [first, after @ ..] = tail {
        let digit = |i: usize| after.get(i).and_then(|&b| char::from(b).to_digit(16));
        match (first, digit(0), digit(1)) {
            (b'%', Some(high), Some(low)) => {
                bytes.push((high * 16 + low) as u8);
                tail = &after[2..];
            }
            _ => {
                bytes.push(*first);
                tail = after;
            }
        }
    }
    String::from_utf8(bytes).ok()
}

// ----- reading ----------------------------------------------------------------------------------

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn owned(value: &Value, key: &str) -> String {
    string(value, key).unwrap_or_default().to_owned()
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn has_tag(value: &Value, tag: u64) -> bool {
    let tags = value.get("tags").and_then(Value::as_array);
    tags.is_some_and(|tags| tags.iter().any(|t| t.as_u64() == Some(tag)))
}

fn list(value: Option<Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    }
}

/// Buffers have plain newlines only.
fn plain_newlines(text: &str) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n")
    } else {
        text.to_owned()
    }
}

fn position(value: &Value) -> Option<Position> {
    // Casting clamps the odd values that some servers use for "the end" or "unknown".
    let number = |key| Some(value.get(key)?.as_f64()? as u32);
    Some(Position {
        line: number("line")?,
        character: number("character")?,
    })
}

fn span(value: &Value) -> Option<Span> {
    Some(Span {
        start: position(value.get("start")?)?,
        end: position(value.get("end")?)?,
    })
}

fn span_at(value: &Value, key: &str) -> Option<Span> {
    span(value.get(key)?)
}

fn path_at(value: &Value, key: &str) -> Option<PathBuf> {
    path(string(value, key)?)
}

pub(super) fn text_edits(value: &Value) -> Vec<TextEdit> {
    let edit = |edit: &Value| {
        Some(TextEdit {
            span: span_at(edit, "range")?,
            text: plain_newlines(string(edit, "newText")?),
        })
    };
    let all = value.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut edits: Vec<TextEdit> = all.iter().filter_map(edit).collect();
    // Keeps the order of insertions at the same place, which matters.
    edits.sort_by_key(|e| e.span);
    edits
}

/// Reads a `WorkspaceEdit`.
pub(super) fn changes(value: &Value) -> Vec<Change> {
    let edit = |path, version, edits: Option<&Value>| Change::Edit {
        path,
        version,
        edits: edits.map(text_edits).unwrap_or_default(),
    };
    if let Some(steps) = value.get("documentChanges").and_then(Value::as_array) {
        let step = |step: &Value| match string(step, "kind") {
            None => {
                let document = step.get("textDocument")?;
                let version = document.get("version").and_then(Value::as_u64);
                Some(edit(path_at(document, "uri")?, version, step.get("edits")))
            }
            Some("create") => Some(Change::Create {
                path: path_at(step, "uri")?,
            }),
            Some("rename") => Some(Change::Rename {
                from: path_at(step, "oldUri")?,
                to: path_at(step, "newUri")?,
            }),
            Some("delete") => Some(Change::Delete {
                path: path_at(step, "uri")?,
            }),
            Some(_) => None,
        };
        return steps.iter().filter_map(step).collect();
    }
    let files = value.get("changes").and_then(Value::as_object);
    let files = files.into_iter().flatten();
    files
        .filter_map(|(uri, edits)| Some(edit(path(uri)?, None, Some(edits))))
        .collect()
}

/// Code in a fence that is longer than any in the code.
fn fenced(language: &str, code: &str) -> String {
    let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{}\n{fence}", code.trim_end())
}

/// Markdown that shows plain text as it is.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    for (i, line) in text.trim_end().lines().enumerate() {
        if i > 0 {
            out.push_str("  \n");
        }
        let body = line.trim_start();
        // Ordinary spaces would vanish, or turn the line into a code block.
        out.extend(std::iter::repeat_n('\u{a0}', line.len() - body.len()));
        for c in body.chars() {
            if c.is_ascii_punctuation() {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out
}

/// Reads the contents of a hover: a string or marked-up text, or several.
fn markdown(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => {
            let parts: Vec<String> = parts
                .iter()
                .map(markdown)
                .filter(|p| !p.is_empty())
                .collect();
            parts.join("\n\n")
        }
        _ => {
            let text = string(value, "value").unwrap_or_default();
            match (string(value, "language"), string(value, "kind")) {
                (Some(language), _) => fenced(language, text),
                (None, Some("plaintext")) => escaped(text),
                _ => text.to_owned(),
            }
        }
    }
}

/// Reads documentation, where a string on its own is plain text.
fn documentation(value: &Value) -> Option<String> {
    let text = match value.get("documentation")? {
        Value::String(text) => escaped(text),
        other => markdown(other),
    };
    (!text.trim().is_empty()).then_some(text)
}

pub(super) fn hover(value: &Value) -> Option<Hover> {
    let markdown = markdown(value.get("contents")?);
    (!markdown.trim().is_empty()).then(|| Hover {
        markdown,
        span: span_at(value, "range"),
    })
}

pub(super) fn signature(value: &Value) -> Option<Signature> {
    let all = value.get("signatures")?.as_array()?;
    let index = value
        .get("activeSignature")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let index = usize::try_from(index)
        .unwrap_or(0)
        .min(all.len().checked_sub(1)?);
    let active = &all[index];
    let label = string(active, "label")?.to_owned();

    let parameters = active.get("parameters").and_then(Value::as_array);
    let parameters = parameters.map(Vec::as_slice).unwrap_or_default();
    // Missing means the first one, while null says that there is none.
    let current = match active
        .get("activeParameter")
        .or_else(|| value.get("activeParameter"))
    {
        Some(current) => current.as_u64().and_then(|n| usize::try_from(n).ok()),
        None => Some(0),
    };
    let current = current.filter(|&n| n < parameters.len());
    let docs = [current.map(|n| &parameters[n]), Some(active)];
    let docs: Vec<String> = docs
        .into_iter()
        .flatten()
        .filter_map(documentation)
        .collect();
    Some(Signature {
        parameter: current.and_then(|n| parameter(&label, &parameters[..=n])),
        documentation: (!docs.is_empty()).then(|| docs.join("\n\n")),
        label,
        index,
        count: all.len(),
    })
}

/// Finds the last of `parameters` in the label of its signature.
fn parameter(label: &str, parameters: &[Value]) -> Option<Range<usize>> {
    let chars = |bytes: usize| label[..bytes].chars().count();
    // Names can occur more than once, so they are looked up one after the other.
    let mut from = label.find('(').map_or(0, |i| i + 1);
    let mut found = None;
    for parameter in parameters {
        found = match parameter.get("label")? {
            Value::Array(ends) => {
                let units = |i: usize| usize::try_from(ends.get(i)?.as_u64()?).ok();
                let (start, end) = (units(0)?, units(1)?);
                Some(utf16_to_chars(label, start)..utf16_to_chars(label, end.max(start)))
            }
            Value::String(name) => {
                let at = from + label.get(from..)?.find(name.as_str())?;
                from = at + name.len();
                Some(chars(at)..chars(from))
            }
            _ => None,
        };
    }
    found.filter(|range| !range.is_empty())
}

fn utf16_to_chars(text: &str, units: usize) -> usize {
    let mut seen = 0;
    let before = |c: &char| {
        seen += c.len_utf16();
        seen <= units
    };
    text.chars().take_while(before).count()
}

/// Reads one or more places, given as `Location` or `LocationLink`.
pub(super) fn locations(value: Value) -> Vec<Location> {
    let items = match value {
        Value::Array(items) => items,
        one => vec![one],
    };
    let read = |item: &Value| {
        let link = path_at(item, "targetUri");
        Some(Location {
            span: match link {
                Some(_) => {
                    span_at(item, "targetSelectionRange").or_else(|| span_at(item, "targetRange"))
                }
                None => span_at(item, "range"),
            }?,
            path: link.or_else(|| path_at(item, "uri"))?,
        })
    };
    let mut out: Vec<Location> = items.iter().filter_map(read).take(MAX_RESULTS).collect();
    out.dedup();
    out
}

/// Reads the symbols of a file or a workspace; trees become lists.
pub(super) fn symbols(value: &Value) -> Vec<Symbol> {
    let mut out = Vec::new();
    collect_symbols(value, "", 0, &mut out);
    out
}

fn collect_symbols(items: &Value, container: &str, depth: usize, out: &mut Vec<Symbol>) {
    for item in items.as_array().into_iter().flatten() {
        if out.len() >= MAX_RESULTS {
            return;
        }
        let location = item.get("location");
        let span = span_at(item, "selectionRange")
            .or_else(|| span_at(item, "range"))
            .or_else(|| span_at(location?, "range"));
        let (Some(name), Some(span)) = (string(item, "name"), span) else {
            continue;
        };
        out.push(Symbol {
            name: name.to_owned(),
            container: string(item, "containerName")
                .unwrap_or(container)
                .to_owned(),
            kind: Kind::read(item, &Kind::SYMBOLS),
            path: location.and_then(|l| path_at(l, "uri")),
            span,
            depth,
        });
        if let Some(children) = item.get("children") {
            collect_symbols(children, name, depth + 1, out);
        }
    }
}

pub(super) fn severity(number: Option<u64>) -> Severity {
    match number {
        Some(2) => Severity::Warning,
        Some(3) => Severity::Info,
        Some(4) => Severity::Hint,
        _ => Severity::Error,
    }
}

pub(super) fn diagnostics(value: Option<Value>) -> Vec<Diagnostic> {
    let read = |raw: Value| {
        let message = raw.get("message")?;
        Some(Diagnostic {
            span: span_at(&raw, "range")?,
            severity: severity(raw.get("severity").and_then(Value::as_u64)),
            message: message
                .as_str()
                .or_else(|| string(message, "value"))?
                .trim()
                .to_owned(),
            source: owned(&raw, "source"),
            code: match raw.get("code") {
                Some(Value::String(code)) => code.clone(),
                Some(Value::Number(code)) => code.to_string(),
                _ => String::new(),
            },
            unnecessary: has_tag(&raw, 1),
            deprecated: has_tag(&raw, 2),
            raw,
        })
    };
    let mut found: Vec<Diagnostic> = list(value)
        .into_iter()
        .filter_map(read)
        .take(MAX_RESULTS)
        .collect();
    // Already here, on the thread of the server: only getting rid of thousands of them would hold
    // up the window. The most important ones stay.
    if found.len() > MAX_DIAGNOSTICS {
        found.sort_by_key(|d| d.severity);
        found.truncate(MAX_DIAGNOSTICS);
    }
    found
}

/// Reads code actions; `resolve` says whether the server fills in missing edits later.
pub(super) fn code_actions(value: Value, resolve: bool) -> Vec<CodeAction> {
    list(Some(value))
        .into_iter()
        .filter_map(|v| code_action(v, resolve))
        .collect()
}

pub(super) fn code_action(value: Value, resolve: bool) -> Option<CodeAction> {
    let mut action = CodeAction {
        title: string(&value, "title")?.to_owned(),
        kind: owned(&value, "kind"),
        preferred: flag(&value, "isPreferred"),
        edit: None,
        command: None,
        raw: None,
    };
    if value.get("disabled").is_some_and(|d| !d.is_null()) {
        return None;
    }
    match value.get("command") {
        // Not an action with a command, but a command on its own.
        Some(Value::String(_)) => action.command = Some(value),
        command => {
            action.command = command.filter(|c| c.is_object()).cloned();
            action.edit = value.get("edit").filter(|e| e.is_object()).map(changes);
            action.raw = (resolve && action.edit.is_none()).then(|| Box::new(value));
        }
    }
    Some(action)
}

/// Reads a completion list. `word` is what has been typed so far; `resolve` says whether the server
/// can add details to an item later.
pub(super) fn completions(value: Value, word: &str, resolve: bool) -> Completions {
    let (mut items, mut incomplete, mut defaults) = (Vec::new(), false, Value::Null);
    match value {
        Value::Array(all) => items = all,
        Value::Object(mut all) => {
            incomplete = all
                .get("isIncomplete")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            defaults = all.remove("itemDefaults").unwrap_or_default();
            items = list(all.remove("items"));
        }
        _ => {}
    }
    if items.len() > MAX_COMPLETIONS {
        // The next list is cut the same way, so keep what the typed word can still lead to.
        items.retain(|item| {
            let text = string(item, "filterText").or_else(|| string(item, "label"));
            text.is_some_and(|text| can_match(word, text))
        });
        incomplete |= items.len() > MAX_COMPLETIONS;
        let order = |item: &Value| {
            let key = string(item, "sortText").or_else(|| string(item, "label"));
            key.unwrap_or_default().to_owned()
        };
        items.sort_by_cached_key(order);
        items.truncate(MAX_COMPLETIONS);
    }
    let read = |mut item| {
        apply_defaults(&mut item, &defaults);
        completion(item, resolve)
    };
    Completions {
        items: items.into_iter().filter_map(read).collect(),
        incomplete,
    }
}

/// Whether the chars of `word` occur in `text` in the same order.
fn can_match(word: &str, text: &str) -> bool {
    let mut chars = text.chars().flat_map(char::to_lowercase);
    word.chars()
        .flat_map(char::to_lowercase)
        .all(|w| chars.any(|c| c == w))
}

/// Fills in what the list says once for all of its items.
fn apply_defaults(item: &mut Value, defaults: &Value) {
    let (Some(item), Some(defaults)) = (item.as_object_mut(), defaults.as_object()) else {
        return;
    };
    for key in [
        "data",
        "insertTextFormat",
        "insertTextMode",
        "commitCharacters",
    ] {
        if let Some(value) = defaults.get(key).filter(|_| !item.contains_key(key)) {
            item.insert(key.to_owned(), value.clone());
        }
    }
    let Some(range) = defaults
        .get("editRange")
        .filter(|_| !item.contains_key("textEdit"))
    else {
        return;
    };
    let text = item.get("textEditText").or_else(|| item.get("label"));
    let mut edit = serde_json::json!({ "newText": text });
    if let Some(insert) = range.get("insert") {
        edit["insert"] = insert.clone();
        edit["replace"] = range.get("replace").unwrap_or(insert).clone();
    } else {
        edit["range"] = range.clone();
    }
    item.insert("textEdit".to_owned(), edit);
}

pub(super) fn completion(item: Value, resolve: bool) -> Option<CompletionItem> {
    let label = string(&item, "label")?;
    let edit = item.get("textEdit").filter(|e| e.is_object());
    let text = edit
        .and_then(|e| string(e, "newText"))
        .or_else(|| string(&item, "insertText"))
        .unwrap_or(label);
    Some(CompletionItem {
        // clangd leaves room for a mark in front.
        label: label.trim_start().to_owned(),
        detail: detail(&item),
        kind: Kind::read(&item, &Kind::COMPLETIONS),
        sort: string(&item, "sortText").map(str::to_owned),
        filter: string(&item, "filterText").map(str::to_owned),
        text: plain_newlines(text),
        snippet: item.get("insertTextFormat").and_then(Value::as_u64) == Some(2),
        span: edit.and_then(|e| span_at(e, "insert").or_else(|| span_at(e, "range"))),
        additional: item
            .get("additionalTextEdits")
            .map(text_edits)
            .unwrap_or_default(),
        documentation: documentation(&item),
        deprecated: flag(&item, "deprecated") || has_tag(&item, 1),
        preselect: flag(&item, "preselect"),
        command: item.get("command").filter(|c| c.is_object()).cloned(),
        raw: resolve.then(|| Box::new(item)),
    })
}

/// Joins the up to three places where servers put types and origins.
fn detail(item: &Value) -> String {
    let labels = item.get("labelDetails").unwrap_or(&Value::Null);
    let parts = [
        string(labels, "detail"),
        string(labels, "description"),
        string(item, "detail"),
    ];
    let mut out = String::new();
    for part in parts.into_iter().flatten() {
        let part = part.split_whitespace().collect::<Vec<_>>().join(" ");
        // Many servers say the same thing twice.
        if out.contains(&part) {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&part);
    }
    if let Some((end, _)) = out.char_indices().nth(MAX_DETAIL) {
        out.truncate(end);
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn at(line: u32, character: u32) -> Position {
        Position { line, character }
    }

    fn range(a: (u32, u32), b: (u32, u32)) -> Value {
        json!({
            "start": {"line": a.0, "character": a.1},
            "end": {"line": b.0, "character": b.1},
        })
    }

    #[test]
    fn positions_count_the_units_of_the_encoding() {
        let rope = Rope::from_str("aé😀b\n\nx");
        for (encoding, units) in [
            (Encoding::Utf8, [0, 1, 3, 7, 8]),
            (Encoding::Utf16, [0, 1, 2, 4, 5]),
            (Encoding::Utf32, [0, 1, 2, 3, 4]),
        ] {
            for (offset, character) in units.into_iter().enumerate() {
                assert_eq!(
                    encoding.position(&rope, offset),
                    at(0, character),
                    "{encoding:?}"
                );
                assert_eq!(
                    encoding.offset(&rope, at(0, character)),
                    offset,
                    "{encoding:?}"
                );
            }
            assert_eq!(encoding.position(&rope, 5), at(1, 0));
            assert_eq!(encoding.position(&rope, 6), at(2, 0));
            assert_eq!(encoding.position(&rope, 99), at(2, 1));
        }
    }

    #[test]
    fn odd_positions_are_clamped() {
        let rope = Rope::from_str("aé😀b\ncd\n");
        for encoding in [Encoding::Utf8, Encoding::Utf16, Encoding::Utf32] {
            assert_eq!(encoding.offset(&rope, at(0, u32::MAX)), 4);
            assert_eq!(encoding.offset(&rope, at(1, 9)), 7);
            assert_eq!(encoding.offset(&rope, at(2, 0)), 8);
            assert_eq!(encoding.offset(&rope, at(7, 3)), 8);
            assert_eq!(encoding.offset(&Rope::new(), at(0, 1)), 0);
        }
        // In the middle of a char: the char itself.
        assert_eq!(Encoding::Utf16.offset(&rope, at(0, 3)), 2);
        assert_eq!(Encoding::Utf8.offset(&rope, at(0, 5)), 2);
        let reversed = Span {
            start: at(1, 1),
            end: at(0, 1),
        };
        assert_eq!(Encoding::Utf16.range(&rope, reversed), 1..6);
    }

    #[test]
    fn addresses_of_windows() {
        for (path, address) in [
            (r"C:\a b\c.rs", "file:///c%3A/a%20b/c.rs"),
            (r"D:\", "file:///d%3A/"),
            (r"\\server\share\é", "file://server/share/%C3%A9"),
        ] {
            assert_eq!(from_windows(path.as_bytes()), address);
            assert_eq!(to_windows(&decode(address).unwrap()), path);
        }
        for address in [
            "file:///C:/a/b.rs",
            "file:///c:/a/b.rs",
            "file:///c%3a/a/b.rs",
        ] {
            assert_eq!(to_windows(&decode(address).unwrap()), r"C:\a\b.rs");
        }
    }

    #[test]
    fn paths_round_trip_through_addresses() {
        for name in ["/a/b.rs", "/with space/é#1?.py", "/100%/x:y@z+[1].ts"] {
            let address = uri(Path::new(name));
            assert!(
                address.is_ascii() && !address.contains([' ', '#', '?', ':', '['])
                    || address.starts_with("file:")
            );
            assert_eq!(path(&address), Some(PathBuf::from(name)), "{address}");
        }
        assert_eq!(uri(Path::new("/a b/ü:c")), "file:///a%20b/%C3%BC%3Ac");
        assert_eq!(path("file://localhost/a"), Some("/a".into()));
        assert_eq!(path("file:///a%2"), Some("/a%2".into()));
        assert_eq!(path("file:///a#L10"), Some("/a".into()));
        let share = cfg!(windows).then(|| r"\\server\share".into());
        assert_eq!(path("file://server/share"), share);
        assert_eq!(path("untitled:1"), None);
        assert_eq!(path("file:///%FF"), None);
    }

    #[test]
    fn completion_lists_with_defaults() {
        let list = json!({
            "isIncomplete": true,
            "itemDefaults": {
                "editRange": {"insert": range((0, 0), (0, 2)), "replace": range((0, 0), (0, 5))},
                "insertTextFormat": 2,
                "data": 7,
            },
            "items": [
                {"label": "one", "textEditText": "one($1)", "kind": 3, "tags": [1]},
                {"label": "two", "insertTextFormat": 1, "data": 8, "sortText": "0", "preselect": true},
                {"kind": 3},
                "nonsense",
            ],
        });
        let Completions { items, incomplete } = completions(list, "", true);
        assert!(incomplete);
        assert_eq!(items.len(), 2);
        let [one, two] = &items[..] else { panic!() };
        assert_eq!(
            (one.text.as_str(), one.snippet, one.kind),
            ("one($1)", true, Kind::Function)
        );
        assert_eq!(
            one.span,
            Some(Span {
                start: at(0, 0),
                end: at(0, 2)
            })
        );
        assert!(one.deprecated && !two.deprecated && two.preselect);
        assert_eq!(one.raw.as_ref().unwrap()["data"], 7);
        assert_eq!(
            (two.text.as_str(), two.snippet, two.sort.as_deref()),
            ("two", false, Some("0"))
        );
        assert_eq!(two.raw.as_ref().unwrap()["data"], 8);
        assert_eq!(completions(Value::Null, "", true), Completions::default());
    }

    #[test]
    fn completion_texts_and_details() {
        let read = |item| completion(item, false).unwrap();
        let item = read(json!({
            "label": "read",
            "labelDetails": {"detail": "(path)", "description": "io::Result<\n  String>"},
            "detail": "io::Result<\n  String>",
            "insertText": "read\r\n",
            "documentation": "Reads *all*.\n  Really",
            "additionalTextEdits": [
                {"range": range((3, 0), (3, 0)), "newText": "b"},
                {"range": range((1, 0), (1, 0)), "newText": "a"},
                {"range": 5, "newText": "x"},
            ],
        }));
        assert_eq!(item.detail, "(path) io::Result< String>");
        assert_eq!(item.text, "read\n");
        assert_eq!(
            item.documentation.as_deref(),
            Some("Reads \\*all\\*\\.  \n\u{a0}\u{a0}Really")
        );
        assert_eq!(
            item.additional
                .iter()
                .map(|e| e.text.as_str())
                .collect::<String>(),
            "ab"
        );
        assert_eq!((item.kind, item.raw), (Kind::Text, None));
        assert_eq!(read(json!({"label": " size"})).label, "size");
        let long = read(json!({"label": "x", "detail": "é".repeat(500)}));
        assert_eq!(long.detail.chars().count(), MAX_DETAIL + 1);
    }

    #[test]
    fn huge_completion_lists_keep_what_matches() {
        let mut items: Vec<Value> = (0..20_000)
            .map(|i| json!({"label": format!("item{i}")}))
            .collect();
        items.push(json!({"label": "zebra", "sortText": "zz"}));
        let cut = completions(Value::Array(items.clone()), "it", false);
        assert_eq!((cut.items.len(), cut.incomplete), (MAX_COMPLETIONS, true));
        let one = completions(Value::Array(items), "ZbR", false);
        assert_eq!((one.items.len(), one.incomplete), (1, false));
    }

    #[test]
    fn hovers_become_markdown() {
        let read = |contents: Value| hover(&json!({ "contents": contents })).map(|h| h.markdown);
        assert_eq!(read(json!("*a*")).unwrap(), "*a*");
        assert_eq!(
            read(json!({"kind": "markdown", "value": "*a*"})).unwrap(),
            "*a*"
        );
        assert_eq!(
            read(json!({"kind": "plaintext", "value": "*a*"})).unwrap(),
            "\\*a\\*"
        );
        let parts = json!([{"language": "rust", "value": "fn a()"}, "", "Text"]);
        assert_eq!(read(parts).unwrap(), "```rust\nfn a()\n```\n\nText");
        let code = json!({"language": "md", "value": "````\nx"});
        assert_eq!(read(code).unwrap(), "`````md\n````\nx\n`````");
        assert_eq!(read(json!(" ")), None);
        assert_eq!(hover(&Value::Null), None);
    }

    #[test]
    fn signatures_find_their_parameter() {
        let help = json!({
            "signatures": [
                {"label": "f()"},
                {
                    "label": "é😀(a, a: a)",
                    "documentation": {"kind": "markdown", "value": "All"},
                    "parameters": [{"label": "a"}, {"label": "a: a", "documentation": "One"}],
                },
            ],
            "activeSignature": 1,
            "activeParameter": 1,
        });
        let read = signature(&help).unwrap();
        assert_eq!(
            (read.index, read.count, read.parameter),
            (1, 2, Some(6..10))
        );
        assert_eq!(read.documentation.as_deref(), Some("One\n\nAll"));
        let offsets = |active: Value| {
            let signatures = json!([{"label": "é😀(a)", "parameters": [{"label": [4, 5]}], "activeParameter": active}]);
            signature(&json!({ "signatures": signatures }))
                .unwrap()
                .parameter
        };
        assert_eq!(offsets(json!(0)), Some(3..4));
        assert_eq!(offsets(json!(3)), None);
        assert_eq!(offsets(Value::Null), None);
        assert_eq!(signature(&json!({"signatures": []})), None);
    }

    #[test]
    fn places_and_links() {
        let link = json!({
            "targetUri": "file:///a.rs",
            "targetRange": range((1, 0), (9, 0)),
            "targetSelectionRange": range((2, 3), (2, 5)),
        });
        let plain = json!({"uri": "file:///b.rs", "range": range((4, 0), (4, 1))});
        let found = locations(
            json!([link, plain, plain, {"uri": "jar:x", "range": range((0, 0), (0, 0))}]),
        );
        let found: Vec<_> = found
            .iter()
            .map(|l| (l.path.as_path(), l.span.start))
            .collect();
        let expected = [("/a.rs", at(2, 3)), ("/b.rs", at(4, 0))];
        assert_eq!(found, expected.map(|(path, at)| (Path::new(path), at)));
        assert_eq!(locations(plain).len(), 1);
        assert!(locations(Value::Null).is_empty());
    }

    #[test]
    fn symbols_from_trees_and_lists() {
        let tree = json!([{
            "name": "A", "kind": 5, "range": range((0, 0), (9, 0)), "selectionRange": range((0, 6), (0, 7)),
            "children": [{"name": "go", "kind": 6, "range": range((1, 0), (2, 0)), "children": null}],
        }]);
        let found = symbols(&tree);
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[0].kind, found[0].span.start, found[0].depth),
            (Kind::Class, at(0, 6), 0)
        );
        assert_eq!(
            (found[1].kind, found[1].container.as_str(), found[1].depth),
            (Kind::Method, "A", 1)
        );
        let list = json!([{
            "name": "x", "kind": 20, "containerName": "y",
            "location": {"uri": "file:///a.json", "range": range((3, 1), (3, 2))},
        }]);
        let found = symbols(&list);
        assert_eq!(
            (found[0].kind, found[0].container.as_str()),
            (Kind::Key, "y")
        );
        assert_eq!(found[0].path.as_deref(), Some(Path::new("/a.json")));
    }

    #[test]
    fn diagnostics_are_lenient() {
        let found = diagnostics(Some(json!([
            {"range": range((0, 0), (0, 1)), "message": " a ", "severity": 2, "code": 12, "source": "x", "tags": [1, 2]},
            {"range": {"start": {"line": -1, "character": 1e99}, "end": {"line": 0, "character": 0}},
             "message": {"kind": "markdown", "value": "b"}, "code": "E1"},
            {"message": "without a place"},
            null,
        ])));
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[0].message.as_str(), found[0].code.as_str()),
            ("a", "12")
        );
        assert_eq!(found[0].severity, Severity::Warning);
        assert!(found[0].unnecessary && found[0].deprecated);
        assert_eq!(
            (found[1].severity, found[1].code.as_str()),
            (Severity::Error, "E1")
        );
        assert_eq!(found[1].span.start, at(0, u32::MAX));
        assert!(diagnostics(None).is_empty());
    }

    #[test]
    fn edits_across_files() {
        let edits = json!([{"range": range((1, 0), (1, 1)), "newText": "y"}, {"range": range((0, 0), (0, 0)), "newText": "x"}]);
        let steps = changes(&json!({
            "documentChanges": [
                {"kind": "create", "uri": "file:///new"},
                {"textDocument": {"uri": "file:///new", "version": null}, "edits": edits},
                {"kind": "rename", "oldUri": "file:///new", "newUri": "file:///old"},
                {"kind": "delete", "uri": "file:///old"},
                {"kind": "explode"},
            ],
            "changes": {"file:///ignored": edits},
        }));
        assert_eq!(steps.len(), 4);
        assert_eq!(
            steps[0],
            Change::Create {
                path: "/new".into()
            }
        );
        let Change::Edit { path, edits, .. } = &steps[1] else {
            panic!()
        };
        assert_eq!(
            (path.as_path(), edits[0].text.as_str()),
            (Path::new("/new"), "x")
        );
        assert_eq!(
            steps[2],
            Change::Rename {
                from: "/new".into(),
                to: "/old".into()
            }
        );
        assert_eq!(
            steps[3],
            Change::Delete {
                path: "/old".into()
            }
        );
        let old = changes(&json!({"changes": {"file:///a": [], "http://b": []}}));
        assert_eq!(
            old,
            [Change::Edit {
                path: "/a".into(),
                version: None,
                edits: vec![]
            }]
        );
    }

    #[test]
    fn code_actions_and_plain_commands() {
        let actions = code_actions(
            json!([
                {"title": "Fix", "kind": "quickfix", "isPreferred": true, "edit": {"changes": {}}, "data": 1},
                {"title": "Later", "data": 2},
                {"title": "Run", "command": "x.run", "arguments": [1]},
                {"title": "Never", "disabled": {"reason": "no"}},
                {"no": "title"},
            ]),
            true,
        );
        let titles: Vec<_> = actions.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(titles, ["Fix", "Later", "Run"]);
        assert!(actions[0].preferred && actions[0].edit.is_some() && actions[0].raw.is_none());
        assert!(actions[1].edit.is_none() && actions[1].raw.is_some());
        assert_eq!(actions[2].command.as_ref().unwrap()["command"], "x.run");
        assert!(actions[2].raw.is_none());
    }
}
