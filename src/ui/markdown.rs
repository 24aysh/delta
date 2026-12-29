//! Markdown as VS Code shows it: in hovers, beside suggestions, on extension pages and as a preview.
//!
//! A document is a flat list of blocks (paragraphs, headings, table rows, pieces of code). What they
//! are inside of, such as quotes and list items, is a tree of nests next to it. Lines are broken here
//! and not by egui: adding up the widths of characters takes about a millisecond for a long page, so
//! every height is exact from the start and only the blocks in view are shaped and kept.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use egui::emath::GuiRounding as _;
use egui::epaint::text::{ByteIndex, FontsView};
use egui::text::{LayoutJob, LayoutSection, TextFormat, TextWrapping};
use egui::{
    Color32, Context, CursorIcon, Galley, Id, Painter, Pos2, Rangef, Rect, Sense, Stroke, Ui, Vec2,
    WidgetType, pos2, vec2,
};
use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd,
    TextMergeStream,
};

use super::theme::Theme;
use super::{codicon, draw, fonts};
use crate::core::buffer::Buffer;
use crate::core::lang::{self, Language};
use crate::core::syntax::Highlighter;

/// Longer input is cut.
const MAX_INPUT: usize = 2_000_000;
/// What is nested deeper than this is shown at this depth.
const MAX_DEPTH: usize = 64;
/// HTML elements open at the same time; more are ignored.
const MAX_OPEN: usize = 512;
/// A longer paragraph is split, so that a wall of text does not have to be shaped at once.
const LONG: usize = 6_000;
/// Lines of code in one block, for the same reason.
const CODE_LINES: usize = 32;
/// Characters in a line of code; the rest is cut, because a line is shaped as a whole.
const LONG_LINE: usize = 2_000;
/// Time per frame for syntax colors. The rest follows in the next frames.
const COLOR_BUDGET: Duration = Duration::from_millis(4);

/// Where links and colors come from and how big the text is.
#[derive(Clone, Copy)]
pub struct Look<'a> {
    pub theme: &'a Theme,
    /// Body text, for example 13 in hovers and 14 on pages.
    pub size: f32,
    pub code_size: f32,
    /// Spacing and rules of a page instead of those of a hover.
    pub page: bool,
}

// ----- the document -----------------------------------------------------------------------------

// Looks of a piece of text. They can be combined.
const BOLD: u16 = 1;
const ITALIC: u16 = 1 << 1;
const STRIKE: u16 = 1 << 2;
const CODE: u16 = 1 << 3;
const KEY: u16 = 1 << 4;
const DIM: u16 = 1 << 5;
const SMALL: u16 = 1 << 6;
const RAISED: u16 = 1 << 7;
const LOWERED: u16 = 1 << 8;

/// Text of one look, from the end of the previous span.
struct Span {
    end: u32,
    /// Index in `links` plus one, 0 for none.
    link: u16,
    flags: u16,
}

/// Text that is laid out as one, as ranges of `text` and `spans`.
struct Passage {
    text: Range<u32>,
    spans: Range<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Paragraph,
    /// Text that stands directly in a list item.
    Tight,
    Heading(u8),
    Summary,
    Alert(BlockQuoteKind),
    Cell,
}

enum Body {
    Text(Role, Passage),
    /// Some lines of a code block and the number of the first one.
    Code(Range<u32>, u32),
    Row {
        cells: Range<u32>,
        head: bool,
    },
    Rule,
}

struct Block {
    body: Body,
    nest: u32,
    center: bool,
    /// Continues the block before it without a gap.
    glued: bool,
}

enum Marker {
    Bullet(u8),
    Number(u32),
    Check(bool),
    /// Number of a footnote.
    Note(u32),
}

enum NestKind {
    Root,
    Quote(Option<BlockQuoteKind>),
    List {
        /// Number of the next item when they are numbered.
        next: Option<u32>,
        level: u8,
    },
    Item(Marker),
    Center,
    Details {
        open: bool,
        titled: bool,
    },
    Code {
        language: &'static Language,
        text: Range<u32>,
        lines: u32,
    },
    Table {
        aligns: Box<[Alignment]>,
        /// Index of its first column width.
        first: u32,
        columns: u32,
    },
}

/// Something that contains blocks. Its parent always comes before it.
struct Nest {
    parent: u32,
    kind: NestKind,
}

pub struct Markdown {
    /// Tells its links apart from those of others in the same `Ui`.
    id: u64,
    text: String,
    spans: Vec<Span>,
    links: Vec<Box<str>>,
    blocks: Vec<Block>,
    nests: Vec<Nest>,
    cells: Vec<Passage>,
    /// Places that the text names itself, with the block they are at.
    names: Vec<(Box<str>, u32)>,
    /// Code blocks and tables that were scrolled sideways.
    scrolled: Vec<(u32, f32)>,
    layout: Option<Layout>,
}

/// A text that a worker thread has read. A [`Markdown`] has to stay on its thread, because of what
/// colors its code.
pub struct Parsed {
    id: u64,
    text: String,
    spans: Vec<Span>,
    links: Vec<Box<str>>,
    blocks: Vec<Block>,
    nests: Vec<Nest>,
    cells: Vec<Passage>,
    names: Vec<(Box<str>, u32)>,
}

impl Parsed {
    pub fn new(text: &str) -> Self {
        let read = Markdown::parse(text);
        Self {
            id: read.id,
            text: read.text,
            spans: read.spans,
            links: read.links,
            blocks: read.blocks,
            nests: read.nests,
            cells: read.cells,
            names: read.names,
        }
    }
}

impl From<Parsed> for Markdown {
    fn from(read: Parsed) -> Self {
        Self {
            id: read.id,
            text: read.text,
            spans: read.spans,
            links: read.links,
            blocks: read.blocks,
            nests: read.nests,
            cells: read.cells,
            names: read.names,
            scrolled: Vec::new(),
            layout: None,
        }
    }
}

fn index(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn usize_range(range: &Range<u32>) -> Range<usize> {
    range.start as usize..range.end as usize
}

impl Markdown {
    pub fn parse(text: &str) -> Self {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let text = &text[..text.floor_char_boundary(MAX_INPUT)];
        let options = Options::ENABLE_TABLES
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_GFM;
        let mut builder = Builder::new();
        for event in TextMergeStream::new(Parser::new_ext(without_front_matter(text), options)) {
            builder.event(event);
        }
        builder.finish()
    }

    /// All of its text, without what is between the blocks.
    #[cfg(test)]
    pub fn plain(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Size it needs when wrapped at `width`: the width is that of the widest line, at most `width`.
    pub fn measure(&mut self, ui: &Ui, width: f32, look: &Look<'_>) -> Vec2 {
        let layout = self.current_layout(ui, width, look);
        let size = layout.size;
        self.layout = Some(layout);
        size
    }

    /// Distance from the top to the heading or named place `id`, with or without a leading `#`.
    /// Known once it has been measured or shown.
    pub fn anchor(&self, id: &str) -> Option<f32> {
        let layout = self.layout.as_ref()?;
        let id = percent_decode(id.strip_prefix('#').unwrap_or(id));
        let id = id.strip_prefix("user-content-").unwrap_or(&id);
        // Emoji leave this behind on GitHub, but it is not kept in the text here.
        let id = id.replace('\u{fe0f}', "").to_lowercase();
        if id.is_empty() || id == "top" {
            return Some(0.0);
        }
        let named = self
            .names
            .iter()
            .find(|(name, _)| name.to_lowercase() == id);
        let block = match named {
            Some((_, block)) => *block as usize,
            None => self.heading(&id)?,
        };
        Some(layout.spots.get(block).map_or(layout.size.y, |spot| spot.y))
    }

    /// The heading with this slug. Repeated headings are told apart by a number, like on GitHub.
    fn heading(&self, id: &str) -> Option<usize> {
        let mut seen: HashMap<String, u32> = HashMap::new();
        self.blocks.iter().position(|block| {
            let Body::Text(Role::Heading(_), passage) = &block.body else {
                return false;
            };
            let slug = slug(&self.text[usize_range(&passage.text)]);
            let count = seen.entry(slug.clone()).or_insert(0);
            *count += 1;
            if *count == 1 {
                slug == id
            } else {
                format!("{slug}-{}", *count - 1) == id
            }
        })
    }

    fn parent(&self, nest: u32) -> u32 {
        self.nests[nest as usize].parent
    }
}

/// The part of a Markdown text after a YAML header, which previews do not show.
fn without_front_matter(text: &str) -> &str {
    let body = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"));
    let Some(body) = body.filter(|b| b.lines().next().is_some_and(|l| l.contains(':'))) else {
        return text;
    };
    let mut at = 0;
    for line in body.split_inclusive('\n') {
        at += line.len();
        if matches!(line.trim_end(), "---" | "...") {
            return &body[at..];
        }
    }
    text
}

/// The name that GitHub gives a heading.
fn slug(heading: &str) -> String {
    heading
        .trim()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            '-' | '_' => Some(c),
            c => c.is_alphanumeric().then_some(c),
        })
        .flat_map(char::to_lowercase)
        .collect()
}

pub(super) fn percent_decode(text: &str) -> String {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((first, tail)) = rest.split_first() {
        let hex = tail.get(..2).and_then(|h| std::str::from_utf8(h).ok());
        match hex
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .filter(|_| *first == b'%')
        {
            Some(byte) => {
                out.push(byte);
                rest = &tail[2..];
            }
            None => {
                out.push(*first);
                rest = tail;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ----- parsing ----------------------------------------------------------------------------------

/// Elements that only change the look of the text in them.
const INLINE: &[(&str, u16)] = &[
    ("b", BOLD),
    ("strong", BOLD),
    ("i", ITALIC),
    ("em", ITALIC),
    ("cite", ITALIC),
    ("var", ITALIC),
    ("dfn", ITALIC),
    ("s", STRIKE),
    ("del", STRIKE),
    ("strike", STRIKE),
    ("code", CODE),
    ("tt", CODE),
    ("samp", CODE),
    ("kbd", KEY),
    ("small", SMALL),
    ("sub", SMALL | LOWERED),
    ("sup", SMALL | RAISED),
];

/// Elements that start on a new line.
const BLOCKS: &[&str] = &[
    "div",
    "center",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "nav",
    "aside",
    "figure",
    "figcaption",
    "caption",
    "address",
    "form",
    "fieldset",
    "dl",
    "dt",
    "dd",
];

/// Other elements with a meaning here.
const KNOWN: &[&str] = &[
    "a",
    "br",
    "hr",
    "img",
    "input",
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "pre",
    "ul",
    "ol",
    "li",
    "blockquote",
    "details",
    "summary",
    "table",
    "tr",
    "td",
    "th",
];

/// Elements whose content is not text to read.
const HIDDEN: &[&str] = &[
    "script", "style", "svg", "template", "noscript", "iframe", "video", "audio", "object",
    "canvas", "select", "textarea",
];

/// The lower case name of an element that matters here.
fn known_element(name: &str) -> Option<&'static str> {
    let inline = INLINE.iter().map(|(n, _)| n);
    let mut all = inline.chain(KNOWN).chain(BLOCKS).chain(HIDDEN);
    all.find(|n| n.eq_ignore_ascii_case(name)).copied()
}

/// What to do when an element ends.
enum Undo {
    Nothing,
    Style(u16),
    Link(u16),
    Leaf,
    Nest(u32),
    Pre,
    Cell,
    Row,
    Table(u32),
    /// Where the text starts that is dropped if the end tag comes before the text ends.
    Hidden(usize),
}

struct Open {
    /// Empty for Markdown's own elements, which HTML tags cannot end.
    name: &'static str,
    undo: Undo,
}

/// Text that is being collected.
struct Leaf {
    role: Role,
    center: bool,
    glued: bool,
    text: usize,
    spans: usize,
}

struct Builder {
    out: Markdown,
    nest: u32,
    depth: usize,
    open: Vec<Open>,
    leaf: Option<Leaf>,
    /// How often each look is on.
    counts: [u32; 9],
    link: u16,
    /// Look of a space that is written once more text follows.
    space: Option<(u16, u16)>,
    /// Line breaks that are written once more text follows.
    breaks: u8,
    /// A picture was left out of the current text.
    skipped: bool,
    /// Address and description of the picture that is being read.
    picture: Option<(String, String)>,
    code: Option<(&'static Language, String)>,
    html: String,
    /// First cell of the current table row and whether it is a header.
    row: Option<(usize, bool)>,
    columns: u32,
    /// Tables inside table cells, which are shown as plain text.
    inner_tables: u32,
    /// Numbers of the footnotes in the order in which the text refers to them.
    notes: HashMap<String, u32>,
    /// Nests of the footnotes themselves, which can come before that.
    note_nests: Vec<(u32, String)>,
}

impl Builder {
    fn new() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let root = Nest {
            parent: 0,
            kind: NestKind::Root,
        };
        Self {
            out: Markdown {
                id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
                text: String::new(),
                spans: Vec::new(),
                links: Vec::new(),
                blocks: Vec::new(),
                nests: vec![root],
                cells: Vec::new(),
                names: Vec::new(),
                scrolled: Vec::new(),
                layout: None,
            },
            nest: 0,
            depth: 0,
            open: Vec::new(),
            leaf: None,
            counts: [0; 9],
            link: 0,
            space: None,
            breaks: 0,
            skipped: false,
            picture: None,
            code: None,
            html: String::new(),
            row: None,
            columns: 0,
            inner_tables: 0,
            notes: HashMap::new(),
            note_nests: Vec::new(),
        }
    }

    fn finish(mut self) -> Markdown {
        while let Some(open) = self.open.pop() {
            self.undo(open.undo);
        }
        self.flush();
        for (nest, label) in std::mem::take(&mut self.note_nests) {
            let number = self.note(label);
            self.out.nests[nest as usize].kind = NestKind::Item(Marker::Note(number));
        }
        let mut out = self.out;
        out.text.shrink_to_fit();
        out.spans.shrink_to_fit();
        out.links.shrink_to_fit();
        out.blocks.shrink_to_fit();
        out.nests.shrink_to_fit();
        out.cells.shrink_to_fit();
        out
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.prose(&text),
            Event::Code(text) | Event::InlineMath(text) | Event::DisplayMath(text) => {
                self.styled(CODE, &text);
            }
            Event::Html(text) => self.html.push_str(&text),
            Event::InlineHtml(text) => self.html(&text, false),
            Event::FootnoteReference(label) => {
                let before = self.link_to(&format!("#fn-{label}"));
                let number = self.note(label.to_lowercase());
                self.styled(SMALL | RAISED, &number.to_string());
                self.link = before;
            }
            Event::SoftBreak => self.space(),
            Event::HardBreak => self.line_break(),
            Event::Rule => self.rule(),
            Event::TaskListMarker(done) => self.check(done),
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => self.begin(Role::Paragraph, false),
            Tag::Heading { level, .. } => self.begin(Role::Heading(level as u8), false),
            Tag::BlockQuote(alert) => {
                self.enter("", NestKind::Quote(alert));
                if let Some(kind) = alert {
                    self.begin(Role::Alert(kind), false);
                    self.text(match kind {
                        BlockQuoteKind::Note => "Note",
                        BlockQuoteKind::Tip => "Tip",
                        BlockQuoteKind::Important => "Important",
                        BlockQuoteKind::Warning => "Warning",
                        BlockQuoteKind::Caution => "Caution",
                    });
                    self.end_leaf();
                }
            }
            Tag::CodeBlock(kind) => {
                let fence = match &kind {
                    CodeBlockKind::Fenced(fence) => fence,
                    CodeBlockKind::Indented => "",
                };
                self.code = Some((language(fence), String::new()));
            }
            Tag::HtmlBlock => self.html.clear(),
            Tag::List(first) => self.list("", first.map(index_of)),
            Tag::Item => self.item(""),
            Tag::FootnoteDefinition(label) => {
                self.name(&format!("fn-{label}"));
                let nest = index(self.out.nests.len());
                self.enter("", NestKind::Item(Marker::Note(0)));
                if self.nest == nest {
                    self.note_nests.push((nest, label.to_lowercase()));
                }
            }
            Tag::Table(aligns) => self.table("", aligns),
            Tag::TableHead => self.begin_row("", true),
            Tag::TableRow => self.begin_row("", false),
            Tag::TableCell => self.begin_cell(""),
            Tag::Emphasis => self.count(ITALIC, true),
            Tag::Strong => self.count(BOLD, true),
            Tag::Strikethrough => self.count(STRIKE, true),
            Tag::Link {
                link_type,
                dest_url,
                ..
            } => {
                if link_type == LinkType::Email {
                    self.link_to(&format!("mailto:{dest_url}"));
                } else {
                    self.link_to(&dest_url);
                }
            }
            Tag::Image { dest_url, .. } => {
                self.picture = Some((dest_url.into_string(), String::new()));
            }
            // Not enabled.
            Tag::Superscript
            | Tag::Subscript
            | Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::MetadataBlock(_) => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) if !self.boxed() => self.end_leaf(),
            TagEnd::CodeBlock => self.end_code(),
            TagEnd::HtmlBlock => {
                let html = std::mem::take(&mut self.html);
                self.html(&html, true);
                self.html = html;
            }
            TagEnd::BlockQuote(_)
            | TagEnd::List(_)
            | TagEnd::Item
            | TagEnd::FootnoteDefinition
            | TagEnd::Table
            | TagEnd::TableHead
            | TagEnd::TableRow
            | TagEnd::TableCell => self.close(""),
            TagEnd::Emphasis => self.count(ITALIC, false),
            TagEnd::Strong => self.count(BOLD, false),
            TagEnd::Strikethrough => self.count(STRIKE, false),
            TagEnd::Link => self.link = 0,
            TagEnd::Image => {
                if let Some((address, description)) = self.picture.take() {
                    self.show_picture(&address, &description);
                }
            }
            _ => {}
        }
    }

    // ----- text

    fn count(&mut self, flags: u16, on: bool) {
        for (bit, count) in self.counts.iter_mut().enumerate() {
            if flags & (1 << bit) != 0 {
                *count = if on {
                    *count + 1
                } else {
                    count.saturating_sub(1)
                };
            }
        }
    }

    fn style(&self) -> (u16, u16) {
        let on = self.counts.iter().enumerate().filter(|(_, n)| **n > 0);
        (on.fold(0, |flags, (bit, _)| flags | 1 << bit), self.link)
    }

    /// Makes the following text a link and returns the link before it.
    fn link_to(&mut self, target: &str) -> u16 {
        let before = self.link;
        let target = target.trim();
        self.link = 0;
        if !target.is_empty()
            && let Ok(link) = u16::try_from(self.out.links.len() + 1)
        {
            self.out.links.push(target.into());
            self.link = link;
        }
        before
    }

    fn note(&mut self, label: String) -> u32 {
        let next = index(self.notes.len() + 1);
        *self.notes.entry(label).or_insert(next)
    }

    fn styled(&mut self, flags: u16, text: &str) {
        self.count(flags, true);
        self.text(text);
        self.count(flags, false);
    }

    /// Adds text in which bare addresses become links.
    fn prose(&mut self, text: &str) {
        if self.link == 0
            && self.counts[CODE.trailing_zeros() as usize] == 0
            && self.picture.is_none()
            && self.code.is_none()
        {
            let mut rest = text;
            while let Some(address) = find_address(rest) {
                self.text(&rest[..address.start]);
                let before = self.link_to(&rest[address.clone()]);
                self.text(&rest[address.clone()]);
                self.link = before;
                rest = &rest[address.end..];
            }
            self.text(rest);
        } else {
            self.text(text);
        }
    }

    fn text(&mut self, text: &str) {
        if let Some((_, description)) = &mut self.picture {
            description.push_str(text);
            return;
        }
        if let Some((_, code)) = &mut self.code {
            code.push_str(text);
            return;
        }
        for (i, word) in text.split(|c: char| c.is_ascii_whitespace()).enumerate() {
            if i > 0 {
                self.space();
            }
            if !word.is_empty() {
                self.word(word);
            }
        }
    }

    fn space(&mut self) {
        if let Some((_, description)) = &mut self.picture {
            description.push(' ');
        } else if self.breaks == 0 && self.space.is_none() {
            self.space = Some(self.style());
        }
    }

    fn line_break(&mut self) {
        if let Some((_, code)) = &mut self.code {
            code.push('\n');
        } else {
            self.breaks = (self.breaks + 1).min(if self.skipped { 1 } else { 2 });
        }
    }

    /// Separates what would be blocks elsewhere, inside of a table cell or a title.
    fn new_line(&mut self) {
        self.breaks = self.breaks.max(1);
    }

    fn word(&mut self, word: &str) {
        let start = match &self.leaf {
            Some(leaf) => leaf.text,
            None => {
                let direct = matches!(self.out.nests[self.nest as usize].kind, NestKind::Item(_));
                self.begin(if direct { Role::Tight } else { Role::Paragraph }, false);
                self.out.text.len()
            }
        };
        let style = self.style();
        let used = self.out.text.len() - start;
        if used > 0 && self.breaks > 0 {
            for _ in 0..self.breaks {
                self.write("\n", (0, 0));
            }
        } else if used > 0
            && let Some(space) = self.space
        {
            if used > LONG && !self.boxed() {
                self.split_leaf();
            } else {
                self.write(" ", space);
            }
        }
        self.space = None;
        self.breaks = 0;
        // egui has no glyph for the "show as emoji" mark and would draw a box.
        let odd = |c: char| (c.is_control() && c != '\n') || matches!(c, '\u{fe0e}' | '\u{fe0f}');
        if word.contains(odd) {
            self.write(&word.replace(odd, ""), style);
        } else {
            self.write(word, style);
        }
    }

    fn write(&mut self, text: &str, (flags, link): (u16, u16)) {
        self.out.text.push_str(text);
        let end = index(self.out.text.len());
        let first = self.leaf.as_ref().map_or(0, |leaf| leaf.spans);
        match self.out.spans[first..].last_mut() {
            Some(last) if (last.flags, last.link) == (flags, link) => last.end = end,
            _ => self.out.spans.push(Span { end, link, flags }),
        }
    }

    // ----- blocks

    /// Whether the text belongs to something that cannot contain blocks.
    fn boxed(&self) -> bool {
        self.leaf
            .as_ref()
            .is_some_and(|l| matches!(l.role, Role::Cell | Role::Summary))
    }

    fn begin(&mut self, role: Role, center: bool) {
        self.enter_cell();
        if self.boxed() {
            self.new_line();
            return;
        }
        self.end_leaf();
        self.leaf = Some(Leaf {
            role,
            center,
            glued: false,
            text: self.out.text.len(),
            spans: self.out.spans.len(),
        });
    }

    /// Ends the current text and the elements that cannot go on after it.
    fn end_leaf(&mut self) {
        if self.leaf.is_some() {
            while let Some(open) = self.open.pop_if(|o| {
                matches!(
                    o.undo,
                    Undo::Style(_) | Undo::Link(_) | Undo::Leaf | Undo::Hidden(_)
                )
            }) {
                self.undo(open.undo);
            }
        }
        self.flush();
    }

    fn split_leaf(&mut self) {
        let Some((role, center)) = self.leaf.as_ref().map(|l| (l.role, l.center)) else {
            return;
        };
        self.flush();
        self.leaf = Some(Leaf {
            role,
            center,
            glued: true,
            text: self.out.text.len(),
            spans: self.out.spans.len(),
        });
    }

    /// Turns the collected text into a block, unless there is nothing left of it.
    fn flush(&mut self) {
        let skipped = std::mem::take(&mut self.skipped);
        self.space = None;
        self.breaks = 0;
        let Some(leaf) = self.leaf.take() else { return };
        let text = &self.out.text[leaf.text..];
        // What stood between pictures, such as "|", means nothing without them.
        let nothing = text.trim().is_empty() || (skipped && !text.contains(char::is_alphanumeric));
        if nothing {
            self.out.text.truncate(leaf.text);
            self.out.spans.truncate(leaf.spans);
        }
        let passage = Passage {
            text: index(leaf.text)..index(self.out.text.len()),
            spans: index(leaf.spans)..index(self.out.spans.len()),
        };
        if leaf.role == Role::Cell {
            self.out.cells.push(passage);
        } else if !nothing {
            self.push(Body::Text(leaf.role, passage), leaf.center, leaf.glued);
        }
    }

    fn push(&mut self, body: Body, center: bool, glued: bool) {
        if !matches!(body, Body::Text(Role::Summary, _)) {
            self.title_details();
        } else if let NestKind::Details { titled, .. } =
            &mut self.out.nests[self.nest as usize].kind
        {
            *titled = true;
        }
        self.out.blocks.push(Block {
            body,
            nest: self.nest,
            center,
            glued,
        });
    }

    /// Gives a section without a title the one that browsers use.
    fn title_details(&mut self) {
        let nest = &mut self.out.nests[self.nest as usize];
        if let NestKind::Details { titled, .. } = &mut nest.kind
            && !*titled
        {
            let start = (self.out.text.len(), self.out.spans.len());
            self.out.text.push_str("Details");
            let end = index(self.out.text.len());
            self.out.spans.push(Span {
                end,
                link: 0,
                flags: 0,
            });
            let passage = Passage {
                text: index(start.0)..end,
                spans: index(start.1)..index(self.out.spans.len()),
            };
            self.push(Body::Text(Role::Summary, passage), false, false);
        }
    }

    fn rule(&mut self) {
        self.enter_cell();
        if !self.boxed() {
            self.end_leaf();
            self.push(Body::Rule, false, false);
        }
    }

    /// Remembers that `name` is where the next block will be.
    fn name(&mut self, name: &str) {
        self.out
            .names
            .push((name.into(), index(self.out.blocks.len())));
    }

    fn enter(&mut self, name: &'static str, kind: NestKind) {
        self.enter_cell();
        if self.boxed() {
            self.new_line();
            self.push_open(name, Undo::Nothing);
            return;
        }
        self.end_leaf();
        self.title_details();
        if self.depth >= MAX_DEPTH
            && !matches!(kind, NestKind::Code { .. } | NestKind::Table { .. })
        {
            self.push_open(name, Undo::Nothing);
            return;
        }
        let before = self.nest;
        if self.push_open(name, Undo::Nest(before)) {
            self.nest = index(self.out.nests.len());
            self.depth += 1;
            self.out.nests.push(Nest {
                parent: before,
                kind,
            });
        }
    }

    /// Returns false when too many elements are open. Markdown's own are always counted, because each
    /// of them is closed again.
    fn push_open(&mut self, name: &'static str, undo: Undo) -> bool {
        let fits = name.is_empty() || self.open.len() < MAX_OPEN;
        if fits {
            self.open.push(Open { name, undo });
        }
        fits
    }

    /// Ends the innermost element called `name` and everything in it.
    fn close(&mut self, name: &str) {
        let found = self
            .open
            .iter()
            .rposition(|o| o.name == name || o.name.is_empty());
        let Some(at) = found.filter(|at| self.open[*at].name == name) else {
            return;
        };
        let hidden = match self.open[at].undo {
            Undo::Hidden(start) => Some(start),
            _ => None,
        };
        while self.open.len() > at {
            if let Some(open) = self.open.pop() {
                self.undo(open.undo);
            }
        }
        if let Some(start) = hidden {
            self.drop_text(start);
        }
    }

    /// Ends an element that a new one of its kind ends, unless there is an `outer` one in between.
    fn close_sibling(&mut self, names: &[&'static str], outer: &[&str]) {
        let stops =
            |o: &Open| o.name.is_empty() || names.contains(&o.name) || outer.contains(&o.name);
        if let Some(open) = self.open.iter().rfind(|o| stops(o))
            && names.contains(&open.name)
        {
            self.close(open.name);
        }
    }

    fn undo(&mut self, undo: Undo) {
        match undo {
            Undo::Nothing | Undo::Hidden(_) => {}
            Undo::Style(flags) => self.count(flags, false),
            Undo::Link(before) => self.link = before,
            Undo::Leaf => self.flush(),
            Undo::Nest(before) => {
                self.flush();
                self.nest = before;
                self.depth -= 1;
            }
            Undo::Pre => self.end_code(),
            Undo::Cell => self.flush(),
            Undo::Row => self.end_row(),
            Undo::Table(before) => {
                self.inner_tables = 0;
                if let NestKind::Table { columns, .. } =
                    &mut self.out.nests[self.nest as usize].kind
                {
                    *columns = self.columns;
                }
                self.nest = before;
                self.depth -= 1;
            }
        }
    }

    fn list(&mut self, name: &'static str, next: Option<u32>) {
        let mut level = 0;
        let mut nest = self.nest;
        while nest != 0 {
            let above = &self.out.nests[nest as usize];
            level += u8::from(matches!(above.kind, NestKind::List { .. }));
            nest = above.parent;
        }
        self.enter(name, NestKind::List { next, level });
    }

    fn item(&mut self, name: &'static str) {
        self.enter_cell();
        if self.boxed() {
            self.new_line();
            self.push_open(name, Undo::Nothing);
            self.text("• ");
            return;
        }
        self.end_leaf();
        let marker = match &mut self.out.nests[self.nest as usize].kind {
            NestKind::List {
                next: Some(next), ..
            } => {
                *next = next.saturating_add(1);
                Marker::Number(*next - 1)
            }
            NestKind::List { level, .. } => Marker::Bullet(*level),
            _ => Marker::Bullet(0),
        };
        self.enter(name, NestKind::Item(marker));
    }

    fn check(&mut self, done: bool) {
        if let NestKind::Item(marker) = &mut self.out.nests[self.nest as usize].kind {
            *marker = Marker::Check(done);
        }
    }

    fn end_code(&mut self) {
        let Some((language, code)) = self.code.take() else {
            return;
        };
        let code = code.trim_end().trim_start_matches(['\r', '\n']);
        if code.is_empty() {
            return;
        }
        self.enter_cell();
        if self.boxed() {
            for line in code.lines() {
                self.new_line();
                self.styled(CODE, &line.replace(' ', "\u{a0}"));
            }
            self.new_line();
            return;
        }
        self.end_leaf();
        let start = self.out.text.len();
        let mut pieces = vec![start];
        let mut lines = 0;
        for line in code.lines() {
            if lines > 0 {
                self.out.text.push('\n');
                if lines % CODE_LINES == 0 {
                    pieces.push(self.out.text.len());
                }
            }
            push_code(&mut self.out.text, line);
            lines += 1;
        }
        let end = self.out.text.len();
        let kind = NestKind::Code {
            language,
            text: index(start)..index(end),
            lines: index(lines),
        };
        self.enter("", kind);
        for (i, piece) in pieces.iter().enumerate() {
            // Without the line break between two pieces.
            let to = pieces.get(i + 1).map_or(end, |next| next - 1);
            let body = Body::Code(index(*piece)..index(to), index(i * CODE_LINES));
            self.push(body, false, false);
        }
        self.close("");
    }

    fn table(&mut self, name: &'static str, aligns: Vec<Alignment>) {
        self.enter_cell();
        // No cell can be opened anymore when too many elements are open.
        if self.boxed() || self.in_table() {
            self.new_line();
            self.inner_tables += u32::from(!name.is_empty());
            self.push_open(name, Undo::Nothing);
            return;
        }
        self.end_leaf();
        self.title_details();
        let before = self.nest;
        if self.push_open(name, Undo::Table(before)) {
            self.columns = 0;
            self.nest = index(self.out.nests.len());
            self.depth += 1;
            let kind = NestKind::Table {
                aligns: aligns.into(),
                first: 0,
                columns: 0,
            };
            self.out.nests.push(Nest {
                parent: before,
                kind,
            });
        }
    }

    fn in_table(&self) -> bool {
        matches!(
            self.out.nests[self.nest as usize].kind,
            NestKind::Table { .. }
        )
    }

    /// Tables only consist of rows, so anything else that is directly in one gets its own cell.
    fn enter_cell(&mut self) {
        if self.in_table() && !self.boxed() {
            if self.row.is_none() {
                self.begin_row("tr", false);
            }
            self.begin_cell("td");
        }
    }

    fn begin_row(&mut self, name: &'static str, head: bool) {
        if self.in_table() && self.row.is_none() {
            if self.push_open(name, Undo::Row) {
                self.row = Some((self.out.cells.len(), head));
            }
        } else {
            self.new_line();
            self.push_open(name, Undo::Nothing);
        }
    }

    fn end_row(&mut self) {
        let Some((first, head)) = self.row.take() else {
            return;
        };
        let cells = &self.out.cells[first..];
        self.columns = self.columns.max(index(cells.len()));
        if cells.iter().all(|c| c.text.is_empty()) {
            self.out.cells.truncate(first);
        } else {
            let cells = index(first)..index(self.out.cells.len());
            self.push(Body::Row { cells, head }, false, false);
        }
    }

    fn begin_cell(&mut self, name: &'static str) {
        if !self.in_table() || self.row.is_none() || self.boxed() {
            self.space();
            self.push_open(name, Undo::Nothing);
        } else if self.push_open(name, Undo::Cell) {
            self.leaf = Some(Leaf {
                role: Role::Cell,
                center: false,
                glued: false,
                text: self.out.text.len(),
                spans: self.out.spans.len(),
            });
        }
    }

    fn show_picture(&mut self, address: &str, description: &str) {
        let description = description.trim();
        if self.link != 0 || description.is_empty() || is_badge(address) {
            self.skipped = true;
            self.breaks = self.breaks.min(1);
        } else {
            self.styled(DIM | ITALIC, description);
        }
    }

    // ----- HTML

    /// Reads a whole block of HTML or a single tag in a line of text.
    fn html(&mut self, mut rest: &str, block: bool) {
        while let Some(at) = rest.find('<') {
            self.html_text(&rest[..at]);
            rest = &rest[at..];
            let end = if rest.starts_with("<!--") {
                rest.find("-->").map(|at| at + 3)
            } else if rest.starts_with("<!") || rest.starts_with("<?") {
                rest.find('>').map(|at| at + 1)
            } else {
                let name = rest[1..].strip_prefix('/').unwrap_or(&rest[1..]);
                if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
                    self.html_text("<");
                    rest = &rest[1..];
                    continue;
                }
                tag_end(rest)
            };
            // What is not finished is not shown, as in browsers.
            let Some(end) = end else { return };
            let hidden = self.tag(&rest[1..end - 1]);
            rest = &rest[end..];
            match hidden {
                Some(name) if block => {
                    let Some(at) = find_end(rest, name) else {
                        return;
                    };
                    rest = &rest[at..];
                }
                Some(name) => {
                    self.push_open(name, Undo::Hidden(self.out.text.len()));
                }
                None => {}
            }
        }
        self.html_text(rest);
    }

    fn html_text(&mut self, text: &str) {
        if text.contains('&') {
            self.prose(&decode_entities(text));
        } else if !text.is_empty() {
            self.prose(text);
        }
    }

    /// Drops the text of an element in a line. Only its end tag shows that it is one: documentation
    /// also names elements without meaning them, as in "the <select> element".
    fn drop_text(&mut self, start: usize) {
        let Some(leaf) = &self.leaf else { return };
        let start = start.max(leaf.text);
        if self.out.text[start..].starts_with(' ') {
            self.space = Some(self.style());
        }
        self.out.text.truncate(start);
        let end = index(start);
        let first = leaf.spans;
        while self.out.spans.len() > first {
            let before = match self.out.spans.len() - 1 {
                last if last > first => self.out.spans[last - 1].end,
                _ => index(leaf.text),
            };
            if before < end {
                break;
            }
            self.out.spans.pop();
        }
        if let Some(last) = self.out.spans[first..].last_mut() {
            last.end = end;
        }
    }

    /// Handles what stands between `<` and `>`. Returns the element if what follows is not shown.
    fn tag(&mut self, tag: &str) -> Option<&'static str> {
        let (closing, tag) = match tag.strip_prefix('/') {
            Some(tag) => (true, tag),
            None => (false, tag),
        };
        let single = tag.ends_with('/');
        let tag = tag.trim_end_matches('/');
        let end = tag
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(tag.len());
        let (name, attributes) = tag.split_at(end);
        let name = known_element(name)?;
        if self.code.is_some() {
            self.tag_in_code(name, closing, attributes);
        } else if closing {
            if name == "table" && self.inner_tables > 0 {
                self.inner_tables -= 1;
            }
            self.close(name);
            if BLOCKS.contains(&name) && !self.boxed() {
                self.end_leaf();
            }
        } else if HIDDEN.contains(&name) {
            return (!single).then_some(name);
        } else {
            self.element(name, attributes);
        }
        None
    }

    fn tag_in_code(&mut self, name: &str, closing: bool, attributes: &str) {
        match (name, closing) {
            ("pre", true) => self.close("pre"),
            ("br", _) => self.line_break(),
            ("code", false) => {
                let class = attribute(attributes, "class").unwrap_or_default();
                let fence = class
                    .split_whitespace()
                    .find_map(|c| c.strip_prefix("language-"));
                if let (Some(fence), Some((code, _))) = (fence, &mut self.code) {
                    *code = language(fence);
                }
            }
            _ => {}
        }
    }

    fn element(&mut self, name: &'static str, attributes: &str) {
        if let Some((_, flags)) = INLINE.iter().find(|(n, _)| *n == name) {
            if self.push_open(name, Undo::Style(*flags)) {
                self.count(*flags, true);
            }
            return;
        }
        if let Some(id) = attribute(attributes, "id").filter(|id| !id.is_empty()) {
            self.name(&id);
        }
        let centered = || {
            let style = attribute(attributes, "style")
                .unwrap_or_default()
                .replace(' ', "");
            name == "center"
                || style.contains("text-align:center")
                || attribute(attributes, "align").is_some_and(|a| a.eq_ignore_ascii_case("center"))
        };
        match name {
            "a" => self.link_element(attributes),
            "br" => self.line_break(),
            "hr" => self.rule(),
            "img" => {
                let get = |name| attribute(attributes, name).unwrap_or_default();
                self.show_picture(&get("src"), &get("alt"));
            }
            "input" => {
                if attribute(attributes, "type").is_some_and(|t| t.eq_ignore_ascii_case("checkbox"))
                {
                    self.check(attribute(attributes, "checked").is_some());
                }
            }
            "p" => self.leaf_element(name, Role::Paragraph, centered()),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name.as_bytes()[1] - b'0';
                self.leaf_element(name, Role::Heading(level), centered());
            }
            "summary" => {
                let role = match self.out.nests[self.nest as usize].kind {
                    NestKind::Details { titled: false, .. } => Role::Summary,
                    _ => Role::Paragraph,
                };
                self.leaf_element(name, role, false);
            }
            "pre" => {
                if self.boxed() {
                    self.new_line();
                } else {
                    self.end_leaf();
                }
                if self.push_open(name, Undo::Pre) {
                    let fence = attribute(attributes, "lang").unwrap_or_default();
                    self.code = Some((language(&fence), String::new()));
                }
            }
            "ul" => self.list(name, None),
            "ol" => {
                let start = attribute(attributes, "start").and_then(|s| s.trim().parse().ok());
                self.list(name, Some(start.unwrap_or(1)));
            }
            "li" => {
                self.close_sibling(&["li"], &["ul", "ol"]);
                self.item(name);
            }
            "blockquote" => self.enter(name, NestKind::Quote(None)),
            "details" => {
                let kind = NestKind::Details {
                    open: attribute(attributes, "open").is_some(),
                    titled: false,
                };
                self.enter(name, kind);
            }
            "table" => self.table(name, Vec::new()),
            "tr" if self.inner_tables > 0 => self.new_line(),
            "td" | "th" if self.inner_tables > 0 => self.space(),
            "tr" => {
                self.close_sibling(&["tr"], &["table"]);
                self.begin_row(name, false);
            }
            "td" | "th" => {
                self.close_sibling(&["td", "th"], &["tr", "table"]);
                if name == "th"
                    && let Some((_, head)) = &mut self.row
                {
                    *head = true;
                }
                self.begin_cell(name);
            }
            _ if centered() => self.enter(name, NestKind::Center),
            _ => {
                if self.boxed() {
                    self.new_line();
                } else {
                    self.end_leaf();
                }
                self.push_open(name, Undo::Nothing);
            }
        }
    }

    fn leaf_element(&mut self, name: &'static str, role: Role, center: bool) {
        let boxed = self.boxed();
        self.begin(role, center);
        self.push_open(name, if boxed { Undo::Nothing } else { Undo::Leaf });
    }

    fn link_element(&mut self, attributes: &str) {
        if let Some(name) = attribute(attributes, "name").filter(|n| !n.is_empty()) {
            self.name(&name);
        }
        match attribute(attributes, "href") {
            Some(target) if self.open.len() < MAX_OPEN => {
                let before = self.link_to(&target);
                self.push_open("a", Undo::Link(before));
            }
            _ => {
                self.push_open("a", Undo::Nothing);
            }
        }
    }
}

fn index_of(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Adds a line of code with tabs as spaces. The end of a very long one is left out.
fn push_code(out: &mut String, line: &str) {
    let mut column = 0;
    for c in line.chars() {
        if column >= LONG_LINE {
            out.push('…');
            return;
        }
        if c == '\t' {
            let spaces = 4 - column % 4;
            out.extend(std::iter::repeat_n(' ', spaces));
            column += spaces;
        } else if !c.is_control() {
            out.push(c);
            column += 1;
        }
    }
}

/// The language that the first word after a code fence means.
fn language(fence: &str) -> &'static Language {
    let end = fence.find(|c: char| c.is_whitespace() || matches!(c, ',' | '{' | ':' | ';'));
    let name = fence[..end.unwrap_or(fence.len())]
        .trim_start_matches('.')
        .to_lowercase();
    let id = match name.as_str() {
        "" => "plaintext",
        "console" | "shell" | "terminal" | "shellsession" | "shell-session" | "sh-session" => {
            "shellscript"
        }
        "c++" => "cpp",
        "docker" => "dockerfile",
        "golang" => "go",
        "json5" | "jsonl" | "ndjson" => "jsonc",
        "make" => "makefile",
        "node" => "javascript",
        "objc" | "objectivec" => "objective-c",
        "ps" | "pwsh" => "powershell",
        "py3" | "python3" => "python",
        "viml" | "vimscript" => "vim",
        name => name,
    };
    let named =
        |l: &&Language| l.id == id || l.name.eq_ignore_ascii_case(id) || l.extensions.contains(&id);
    lang::LANGUAGES
        .iter()
        .find(named)
        .unwrap_or(lang::by_id("plaintext"))
}

/// Whether a picture only shows a status, so that its description is not worth reading.
fn is_badge(address: &str) -> bool {
    const SIGNS: &[&str] = &[
        "badge",
        "shields.io",
        "badgen.net",
        "travis-ci.",
        "circleci.com",
        "codecov.io",
        "coveralls.io",
        "david-dm.org",
        "appveyor.com",
        "snyk.io",
        "gitpod.io/button",
        "star-history.com",
        "contrib.rocks",
        "opencollective.com",
        "deepscan.io",
        "codacy.com",
        "visitor",
    ];
    let address = address.to_lowercase();
    SIGNS.iter().any(|sign| address.contains(sign))
}

/// The first web address in running text, without the punctuation after it.
fn find_address(text: &str) -> Option<Range<usize>> {
    const LONGEST: usize = 2_000;
    let mut skip_to = 0;
    text.match_indices("http").find_map(|(start, _)| {
        if start < skip_to {
            return None;
        }
        let tail = &text[start..];
        let scheme = ["https://", "http://"]
            .iter()
            .find(|s| tail.starts_with(**s))?;
        if text[..start].ends_with(char::is_alphanumeric) {
            return None;
        }
        let tail = &tail[..tail.floor_char_boundary(LONGEST)];
        let stop = |c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`');
        let end = match tail.find(stop) {
            Some(end) => end,
            None if start + tail.len() < text.len() => {
                // Too long, and so is whatever begins within it. Looking there again and again
                // would take seconds for a long text without blanks.
                let rest = &text[start + tail.len()..];
                skip_to = rest
                    .find(stop)
                    .map_or(text.len(), |end| start + tail.len() + end);
                return None;
            }
            None => tail.len(),
        };
        let mut url = &tail[..end];
        // A closing parenthesis only belongs to an address that also opens it.
        let mut extra = url
            .matches(')')
            .count()
            .saturating_sub(url.matches('(').count());
        while let Some(last) = url.chars().next_back() {
            match last {
                ')' if extra > 0 => extra -= 1,
                '?' | '!' | '.' | ',' | ':' | ';' | '*' | '_' | '~' | '\'' | '|' => {}
                _ => break,
            }
            url = &url[..url.len() - last.len_utf8()];
        }
        (url.len() > scheme.len()).then(|| start..start + url.len())
    })
}

/// Where the end tag of `name` starts.
fn find_end(html: &str, name: &str) -> Option<usize> {
    let ends = |at: &usize| {
        html.get(at + 2..at + 2 + name.len())
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
    };
    html.match_indices("</").map(|(at, _)| at).find(ends)
}

/// Length of the tag at the start of `html`. A `>` in quotes does not end it.
fn tag_end(html: &str) -> Option<usize> {
    let mut quote = None;
    for (at, byte) in html.bytes().enumerate() {
        match (quote, byte) {
            (None, b'>') => return Some(at + 1),
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(q), _) if q == byte => quote = None,
            _ => {}
        }
    }
    html.find('>').map(|at| at + 1)
}

/// The value of an attribute, empty if it has none.
fn attribute(attributes: &str, name: &str) -> Option<String> {
    let mut rest = attributes;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/' || c == '=');
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '=' | '/'))
            .unwrap_or(rest.len());
        let (key, tail) = rest.split_at(end);
        let mut value = "";
        rest = tail.trim_start();
        if let Some(tail) = rest.strip_prefix('=') {
            let tail = tail.trim_start();
            let quote = tail.chars().next().filter(|c| matches!(c, '"' | '\''));
            (value, rest) = match quote {
                Some(quote) => tail[1..].split_once(quote).unwrap_or((&tail[1..], "")),
                None => tail.split_at(tail.find(char::is_whitespace).unwrap_or(tail.len())),
            };
        }
        if key.eq_ignore_ascii_case(name) {
            return Some(decode_entities(value));
        }
    }
}

/// Resolves `&amp;` and the like in text from HTML.
fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest
            .bytes()
            .take(34)
            .position(|b| b == b';')
            .map(|end| end + 1);
        let decoded = end.and_then(|end| Some((end, decode_entity(&rest[..end])?)));
        match decoded {
            Some((end, decoded)) => {
                out.push_str(&decoded);
                rest = &rest[end..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    let common = match entity {
        "&nbsp;" => "\u{a0}",
        "&amp;" => "&",
        "&lt;" => "<",
        "&gt;" => ">",
        "&quot;" => "\"",
        // The parser has the full list, but only uses it itself.
        _ => {
            return Parser::new(entity).find_map(|event| match event {
                Event::Text(text) if &*text != "&" && &*text != entity => Some(text.into_string()),
                _ => None,
            });
        }
    };
    Some(common.to_owned())
}

// ----- layout -----------------------------------------------------------------------------------

/// Distances that differ between pages and hovers. Margins are above and below; a negative one takes
/// away from the next.
struct Sheet {
    /// Line height relative to the text size.
    line: f32,
    paragraph: (f32, f32),
    item: (f32, f32),
    heading: (f32, f32),
    rule: (f32, f32),
    table: (f32, f32),
    code: (f32, f32),
    list_below: f32,
    /// Between the border of a code block and its text.
    code_padding: Vec2,
    cell_padding: Vec2,
    /// Beside code in a line of text.
    inline_padding: f32,
    list_indent: f32,
    quote_indent: f32,
    quote_bar: f32,
}

// From VS Code's `markdown.css` and `hoverWidget.css`.
const PAGE: Sheet = Sheet {
    line: 22.0 / 14.0,
    paragraph: (0.0, 16.0),
    item: (0.0, 10.0),
    heading: (24.0, 16.0),
    rule: (7.0, 7.0),
    table: (0.0, 10.0),
    code: (0.0, 16.0),
    list_below: 10.0,
    code_padding: vec2(16.0, 14.0),
    cell_padding: vec2(10.0, 5.0),
    inline_padding: 3.0,
    list_indent: 40.0,
    quote_indent: 16.0,
    quote_bar: 5.0,
};
const HOVER: Sheet = Sheet {
    line: 1.5,
    paragraph: (8.0, 8.0),
    item: (0.0, 0.0),
    heading: (8.0, 8.0),
    rule: (8.0, -4.0),
    table: (8.0, 8.0),
    code: (8.0, 8.0),
    list_below: 8.0,
    code_padding: Vec2::ZERO,
    cell_padding: vec2(8.0, 2.0),
    inline_padding: 4.0,
    list_indent: 20.0,
    quote_indent: 12.0,
    quote_bar: 3.0,
};

/// Room for the scrollbar below a table.
const SCROLLBAR: f32 = 10.0;
/// Room for the triangle or the icon before some titles.
const TITLE_INDENT: f32 = 20.0;
/// How far rules in hovers go beyond the text, to reach the border of the box.
const HOVER_PADDING: f32 = 10.0;
/// Height of the capital letters of the text font at size 1.
const CAPITALS: f32 = 0.727;
/// Bold text is about this much wider. The exact widths would need every glyph to be drawn.
const BOLD_WIDTH: f32 = 1.025;

/// What a layout was made for.
#[derive(PartialEq)]
struct Key {
    theme: Arc<str>,
    colors: [Color32; 2],
    size: f32,
    code_size: f32,
    page: bool,
}

/// Where a block is.
#[derive(Clone, Copy)]
struct Spot {
    y: f32,
    height: f32,
}

/// Where a nest is.
#[derive(Clone, Copy, Default)]
struct Place {
    x: f32,
    right: f32,
    top: f32,
    bottom: f32,
    /// Width of the longest line of code or of the whole table, on pages.
    wide: f32,
    /// In a section that is closed.
    hidden: bool,
    /// Nested so deeply that there was no room to indent it.
    flat: bool,
}

impl Place {
    /// Whether the content can be scrolled sideways.
    fn scrolls(&self) -> bool {
        self.wide > self.right - self.x
    }
}

struct Layout {
    key: Key,
    width: f32,
    size: Vec2,
    /// See [`probe`].
    probe: Arc<Galley>,
    widths: Widths,
    spots: Vec<Spot>,
    places: Vec<Place>,
    /// Column widths of all tables.
    columns: Vec<f32>,
    /// Text of the blocks in view.
    lines: BTreeMap<u32, Vec<Line>>,
    painters: Vec<CodePainter>,
}

/// One line of text, relative to its block.
struct Line {
    at: Vec2,
    galley: Arc<Galley>,
    marks: Vec<Mark>,
}

/// Part of a line that is a link or has a background.
struct Mark {
    x: Rangef,
    link: u16,
    flags: u16,
}

/// Finds the colors of a code block while it is in view.
struct CodePainter {
    nest: u32,
    buffer: Buffer,
    highlighter: Highlighter,
}

/// Text in one look.
struct Run {
    range: Range<usize>,
    flags: u16,
    link: u16,
    color: Option<Color32>,
}

/// The font of a passage.
#[derive(Clone, Copy)]
struct Face {
    size: f32,
    line: f32,
    bold: bool,
    code: bool,
    color: Color32,
}

/// How to break lines.
#[derive(Clone, Copy)]
struct Room {
    width: f32,
    /// For code, where every space counts.
    keep_spaces: bool,
    /// Break words that do not fit.
    split_words: bool,
}

/// Lays out one line in both fonts. egui returns the same galley until its fonts or the scale change
/// or it was not asked for a frame, so this tells whether galleys kept from before can still be used.
fn probe(ctx: &Context) -> Arc<Galley> {
    let mut job = LayoutJob {
        wrap: TextWrapping::no_max_width(),
        ..Default::default()
    };
    for font_id in [fonts::ui(16.0), fonts::editor(16.0)] {
        let format = TextFormat {
            font_id,
            ..Default::default()
        };
        job.append("x", 0.0, format);
    }
    fonts::note_text(&job.text);
    ctx.fonts_mut(|f| f.layout_job(job))
}

/// Widths of characters for a font size of 1.
struct Widths {
    ascii: [[f32; 128]; 2],
    /// `None` for symbols that no font has.
    others: HashMap<(bool, char), Option<f32>>,
}

impl Widths {
    fn new(fonts: &mut FontsView<'_>) -> Self {
        let ascii = [fonts::ui(100.0), fonts::editor(100.0)].map(|font| {
            std::array::from_fn(|i| match i as u8 as char {
                c if c.is_ascii_control() => 0.0,
                c => fonts.glyph_width(&font, c) / 100.0,
            })
        });
        Self {
            ascii,
            others: HashMap::new(),
        }
    }

    fn of(&mut self, fonts: &mut FontsView<'_>, code: bool, c: char) -> Option<f32> {
        if let Some(width) = self.ascii[usize::from(code)].get(c as usize) {
            return Some(*width);
        }
        *self.others.entry((code, c)).or_insert_with(|| {
            let font = if code {
                fonts::editor(100.0)
            } else {
                fonts::ui(100.0)
            };
            if fonts.has_glyph(&font, c) {
                Some(fonts.glyph_width(&font, c) / 100.0)
            } else if is_symbol(c) {
                None
            } else {
                // egui draws a box instead.
                Some(
                    fonts
                        .glyph_width(&font, '◻')
                        .max(fonts.glyph_width(&font, '?'))
                        / 100.0,
                )
            }
        })
    }
}

/// Emoji and other pictures, which are better left out than shown as a box.
fn is_symbol(c: char) -> bool {
    matches!(c, '\u{2300}'..='\u{23ff}' | '\u{2600}'..='\u{27bf}' | '\u{2b00}'..='\u{2bff}'
        | '\u{e000}'..='\u{f8ff}' | '\u{1f000}'..='\u{1fbff}' | '\u{e0000}'..='\u{e007f}')
}

/// Whether a line can end between two characters without a space.
fn breaks_between(before: char, last: char, next: char) -> bool {
    let wide = |c: char| matches!(c, '\u{2e80}'..='\u{a4cf}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ff60}' | '\u{20000}'..='\u{3ffff}');
    if last == '-' {
        return before.is_alphanumeric() && next.is_alphanumeric();
    }
    (wide(last) || wide(next))
        && last != ' '
        && !"、。，．・：；？！）］｝」』】》〉ー)]}.,:;!?".contains(next)
        && !"（［｛「『【《〈([{".contains(last)
}

impl Room {
    /// Breaks text into lines and calls `line` with the range and width of each.
    fn wrap(
        self,
        (fonts, widths): (&mut FontsView<'_>, &mut Widths),
        text: &str,
        runs: impl Iterator<Item = Run>,
        (face, look): (Face, &Look<'_>),
        mut line: impl FnMut(Range<usize>, f32),
    ) {
        let padding = look.sheet().inline_padding;
        let mut start = None;
        let mut end = 0;
        let mut x = 0.0;
        // The last place where the line can end: start of the next line, width up to there and the
        // position where the next line starts.
        let mut fit: Option<(usize, f32, f32)> = None;
        let (mut before, mut last) = (' ', ' ');
        for run in runs {
            let from = start.get_or_insert(run.range.start);
            end = run.range.end;
            let code = face.code || run.flags & (CODE | KEY) != 0;
            let bold = !code && (face.bold || run.flags & BOLD != 0);
            let scale = look.text_size(face, run.flags) * if bold { BOLD_WIDTH } else { 1.0 };
            let padding = if run.flags & (CODE | KEY) != 0 {
                padding
            } else {
                0.0
            };
            x += padding;
            for (at, c) in text[run.range.clone()].char_indices() {
                let at = run.range.start + at;
                if c == '\n' {
                    line(*from..at, x);
                    *from = at + 1;
                    (x, fit, last) = (0.0, None, ' ');
                    continue;
                }
                let Some(width) = widths.of(fonts, code, c) else {
                    continue;
                };
                let width = width * scale;
                if c == ' ' {
                    if last == ' ' && !self.keep_spaces {
                        continue;
                    }
                    if last != ' ' {
                        fit = Some((at + 1, x, x + width));
                    } else if let Some(fit) = &mut fit {
                        (fit.0, fit.2) = (at + 1, x + width);
                    }
                    (before, last) = (last, c);
                    x += width;
                    continue;
                }
                if breaks_between(before, last, c) {
                    fit = Some((at, x, x));
                }
                if x + width > self.width && x > 0.0 {
                    if let Some((next, width, position)) = fit.take() {
                        line(*from..next, width);
                        *from = next;
                        x -= position;
                    }
                    if self.split_words && x + width > self.width && x > 0.0 && width > 0.0 {
                        line(*from..at, x);
                        *from = at;
                        x = 0.0;
                    }
                }
                x += width;
                (before, last) = (last, c);
            }
            x += padding;
        }
        line(start.unwrap_or(end)..end, x);
    }
}

impl Look<'_> {
    fn sheet(&self) -> &'static Sheet {
        if self.page { &PAGE } else { &HOVER }
    }

    fn key(&self) -> Key {
        Key {
            theme: Arc::clone(&self.theme.name),
            colors: [self.theme.foreground, self.theme.link],
            size: self.size,
            code_size: self.code_size,
            page: self.page,
        }
    }

    fn foreground(&self) -> Color32 {
        if self.page {
            self.theme.editor_fg
        } else {
            self.theme.foreground
        }
    }

    /// The text color at the opacity for the current kind of theme.
    fn tint(&self, dark: f32, light: f32) -> Color32 {
        self.foreground()
            .gamma_multiply(if self.theme.dark { dark } else { light })
    }

    fn color(&self, run: &Run, face: Face) -> Color32 {
        run.color.unwrap_or(match run.flags {
            _ if run.link != 0 => self.theme.link,
            flags if flags & DIM != 0 => self.quiet(),
            _ => face.color,
        })
    }

    /// The description color of the theme is that of normal text in some.
    fn quiet(&self) -> Color32 {
        self.tint(0.7, 0.7)
    }

    fn body(&self) -> Face {
        Face {
            size: self.size,
            line: (self.size * self.sheet().line).round(),
            bold: false,
            code: false,
            color: self.foreground(),
        }
    }

    fn code_face(&self) -> Face {
        Face {
            size: self.code_size,
            line: (self.code_size * 1.357).round(),
            bold: false,
            code: true,
            color: self.foreground(),
        }
    }

    fn face(&self, role: Role) -> Face {
        let level = match role {
            Role::Heading(level) => level,
            Role::Alert(kind) => {
                return Face {
                    bold: true,
                    color: self.alert_color(kind),
                    ..self.body()
                };
            }
            _ => return self.body(),
        };
        let scale = [2.0, 1.5, 1.25, 1.0, 0.875, 0.85][usize::from(level.clamp(1, 6)) - 1];
        let size = (self.size * scale).round();
        Face {
            size,
            line: (size * 1.25).round(),
            bold: true,
            code: false,
            color: self.foreground(),
        }
    }

    fn text_size(&self, face: Face, flags: u16) -> f32 {
        let mut size = face.size;
        if flags & (CODE | KEY) != 0 && !face.code {
            size *= self.code_size / self.size.max(1.0);
        }
        if flags & SMALL != 0 {
            size *= 0.8;
        }
        size
    }

    /// Space below the text of a heading, where big ones have a line on pages.
    fn underline_space(&self, role: Role) -> f32 {
        match role {
            Role::Heading(1 | 2) if self.page => (self.face(role).size * 0.3).round() + 1.0,
            _ => 0.0,
        }
    }

    fn alert_color(&self, kind: BlockQuoteKind) -> Color32 {
        match kind {
            BlockQuoteKind::Note => self.theme.info,
            BlockQuoteKind::Tip => self.theme.git_untracked,
            BlockQuoteKind::Important if self.theme.dark => Color32::from_rgb(0xA3, 0x71, 0xF7),
            BlockQuoteKind::Important => Color32::from_rgb(0x82, 0x50, 0xDF),
            BlockQuoteKind::Warning => self.theme.warning,
            BlockQuoteKind::Caution => self.theme.error,
        }
    }
}

fn title_indent(role: Role) -> f32 {
    if matches!(role, Role::Summary | Role::Alert(_)) {
        TITLE_INDENT
    } else {
        0.0
    }
}

/// Goes through all blocks from top to bottom to find out where they are.
struct Arranger<'a, 'f> {
    doc: &'a Markdown,
    look: &'a Look<'a>,
    fonts: &'a mut FontsView<'f>,
    widths: Widths,
    width: f32,
    y: f32,
    /// Space below the last block, which the space above the next one can take the place of.
    margin: f32,
    widest: f32,
    spots: Vec<Spot>,
    places: Vec<Place>,
    columns: Vec<f32>,
}

impl Arranger<'_, '_> {
    fn arrange(&mut self) {
        self.places[0].right = self.width;
        let mut nest = 0;
        let mut entered = Vec::new();
        for (i, block) in self.doc.blocks.iter().enumerate() {
            // Parents have lower numbers, so the higher one of two is never the common one.
            let mut common = (nest, block.nest);
            entered.clear();
            while common.0 != common.1 {
                if common.0 > common.1 {
                    self.leave(common.0);
                    common.0 = self.doc.parent(common.0);
                } else {
                    entered.push(common.1);
                    common.1 = self.doc.parent(common.1);
                }
            }
            for n in entered.iter().rev() {
                self.enter(*n, i);
            }
            nest = block.nest;
            if self.doc.is_hidden(&self.places, block) {
                self.spots.push(Spot {
                    y: self.y,
                    height: 0.0,
                });
                continue;
            }
            let (mut above, below) = self.margins(block, !entered.is_empty());
            if i > 0 && matches!(self.doc.blocks[i - 1].body, Body::Text(Role::Alert(_), _)) {
                above = 0.0;
            }
            self.space(if block.glued { None } else { Some(above) });
            for n in &entered {
                let place = &mut self.places[*n as usize];
                if place.top.is_nan() {
                    place.top = self.y;
                }
            }
            let height = self.height(block);
            self.spots.push(Spot { y: self.y, height });
            self.y += height;
            self.margin = below;
        }
        while nest != 0 {
            self.leave(nest);
            nest = self.doc.parent(nest);
        }
    }

    /// Leaves the bigger one of the two margins free. Nothing is above the first block.
    fn space(&mut self, above: Option<f32>) {
        if let Some(above) = above
            && self.y > 0.0
        {
            self.y += if self.margin < 0.0 {
                (self.margin + above).max(0.0)
            } else {
                self.margin.max(above)
            };
        }
        self.margin = 0.0;
    }

    fn margins(&self, block: &Block, first: bool) -> (f32, f32) {
        let sheet = self.look.sheet();
        let in_item = matches!(self.doc.nests[block.nest as usize].kind, NestKind::Item(_));
        match &block.body {
            Body::Text(Role::Heading(_), _) => sheet.heading,
            Body::Text(Role::Tight | Role::Summary, _) => (0.0, 0.0),
            Body::Text(Role::Alert(_), _) => (0.0, 4.0),
            Body::Text(..) if in_item && first => sheet.item,
            Body::Text(..) if in_item => (sheet.paragraph.0, sheet.item.1),
            Body::Text(..) => sheet.paragraph,
            Body::Rule => sheet.rule,
            // The space is around the whole table or code block.
            Body::Row { .. } | Body::Code(..) => (0.0, 0.0),
        }
    }

    /// Indent of a list with numbers up to `n`; long ones need more.
    fn marker_room(&self, n: u32) -> f32 {
        let digits = n.max(1).ilog10() + 1;
        let room = (digits as f32 + 1.0) * self.look.size * 0.62 + 6.0;
        room.max(self.look.sheet().list_indent)
    }

    fn enter(&mut self, nest: u32, block: usize) {
        let sheet = self.look.sheet();
        let doc = self.doc;
        let Nest { parent, kind } = &doc.nests[nest as usize];
        let outer = self.places[*parent as usize];
        let mut place = Place {
            top: f32::NAN,
            wide: 0.0,
            hidden: outer.hidden
                || matches!(
                    doc.nests[*parent as usize].kind,
                    NestKind::Details { open: false, .. }
                ),
            ..outer
        };
        if place.hidden {
            self.places[nest as usize] = place;
            return;
        }
        let indent = match kind {
            NestKind::Quote(_) => sheet.quote_indent,
            NestKind::List { next, .. } => self.marker_room(next.unwrap_or(1)),
            NestKind::Item(Marker::Note(n)) => self.marker_room(*n),
            _ => 0.0,
        };
        place.flat = indent > 0.0 && outer.right - outer.x - indent < self.width * 0.4;
        if !place.flat {
            place.x += indent;
        }
        match kind {
            NestKind::Quote(_) => {
                self.space(Some(sheet.paragraph.0));
                place.top = self.y;
            }
            NestKind::Code { text, .. } => {
                self.space(Some(sheet.code.0));
                place.top = self.y;
                place.x += sheet.code_padding.x;
                place.right -= sheet.code_padding.x;
                self.y += sheet.code_padding.y;
                if self.look.page {
                    place.wide = self.code_width(&doc.text[usize_range(text)]);
                }
            }
            NestKind::Table { columns, .. } => {
                self.space(Some(sheet.table.0));
                let room = place.right - place.x;
                let wide = self.table_columns(nest, block, *columns as usize, room);
                if self.look.page {
                    place.wide = wide;
                }
            }
            NestKind::List { .. }
                if matches!(doc.nests[*parent as usize].kind, NestKind::Item(_)) =>
            {
                // A list in an item follows its text directly.
                self.margin = self.margin.min(sheet.item.1);
            }
            _ => {}
        }
        self.places[nest as usize] = place;
    }

    fn leave(&mut self, nest: u32) {
        let sheet = self.look.sheet();
        let place = &mut self.places[nest as usize];
        if place.hidden {
            return;
        }
        let below = match self.doc.nests[nest as usize].kind {
            NestKind::Quote(_) => {
                self.margin = 0.0;
                sheet.paragraph.1
            }
            NestKind::Code { .. } => {
                self.y += sheet.code_padding.y;
                sheet.code.1
            }
            NestKind::Table { .. } => {
                if place.scrolls() {
                    self.y += SCROLLBAR;
                }
                sheet.table.1
            }
            NestKind::List { level: 0, .. } => sheet.list_below,
            NestKind::Details { .. } => 8.0,
            _ => 0.0,
        };
        place.bottom = self.y;
        self.margin = self.margin.max(below);
    }

    fn height(&mut self, block: &Block) -> f32 {
        let place = self.places[block.nest as usize];
        let room = place.right - place.x;
        match &block.body {
            Body::Text(role, passage) => {
                let face = self.look.face(*role);
                let indent = title_indent(*role);
                let (lines, width) = self.wrap(passage, face, room - indent);
                self.widen(place, width + indent);
                lines * face.line + self.look.underline_space(*role)
            }
            Body::Code(text, _) => {
                let face = self.look.code_face();
                let code = &self.doc.text[usize_range(text)];
                if self.look.page {
                    self.widen(place, place.wide);
                    return code.split('\n').count() as f32 * face.line;
                }
                let mut lines = 0.0;
                let mut widest = 0.0_f32;
                Room::code(room).wrap(
                    (self.fonts, &mut self.widths),
                    &self.doc.text,
                    std::iter::once(Run::plain(usize_range(text))),
                    (face, self.look),
                    |_, width| {
                        lines += 1.0;
                        widest = widest.max(width);
                    },
                );
                self.widen(place, widest);
                lines * face.line
            }
            Body::Row { cells, head } => {
                let padding = self.look.sheet().cell_padding;
                let first = self.first_column(block.nest);
                let mut lines = 1.0_f32;
                for (i, cell) in self.doc.cells[usize_range(cells)].iter().enumerate() {
                    let width = self.columns.get(first + i).copied().unwrap_or(1.0);
                    let (count, _) = self.wrap(cell, self.look.cell_face(*head), width);
                    lines = lines.max(count);
                }
                lines * self.look.body().line + padding.y * 2.0 + 1.0
            }
            Body::Rule => 1.0,
        }
    }

    /// Number of lines and width of the widest one.
    fn wrap(&mut self, passage: &Passage, face: Face, width: f32) -> (f32, f32) {
        self.wrap_in(passage, face, Room::text(width))
    }

    fn wrap_in(&mut self, passage: &Passage, face: Face, room: Room) -> (f32, f32) {
        let mut lines = 0.0;
        let mut widest = 0.0_f32;
        room.wrap(
            (self.fonts, &mut self.widths),
            &self.doc.text,
            self.doc.runs(passage, 0),
            (face, self.look),
            |_, width| {
                lines += 1.0;
                widest = widest.max(width);
            },
        );
        (lines, widest)
    }

    fn widen(&mut self, place: Place, width: f32) {
        self.widest = self.widest.max(place.x + width + self.width - place.right);
    }

    fn code_width(&mut self, code: &str) -> f32 {
        let widths = code.split('\n').map(|line| {
            line.chars()
                .filter_map(|c| self.widths.of(self.fonts, true, c))
                .sum::<f32>()
        });
        widths.fold(0.0, f32::max) * self.look.code_size
    }

    fn first_column(&self, nest: u32) -> usize {
        match self.doc.nests[nest as usize].kind {
            NestKind::Table { first, .. } => first as usize,
            _ => 0,
        }
    }

    /// Shares the room between the columns, by what their cells need, and returns the width of all.
    fn table_columns(&mut self, nest: u32, block: usize, count: usize, room: f32) -> f32 {
        let doc = self.doc;
        let first = self.first_column(nest);
        let room = (room - count as f32 * self.look.sheet().cell_padding.x * 2.0).max(count as f32);
        let rows = doc.blocks[block..].iter().take_while(|b| b.nest == nest);
        let cells = rows.flat_map(|b| {
            let (cells, head) = match &b.body {
                Body::Row { cells, head } => (usize_range(cells), *head),
                _ => (0..0, false),
            };
            doc.cells[cells]
                .iter()
                .enumerate()
                .map(move |(i, cell)| (i, cell, head))
        });
        let widths = |this: &mut Self, room: Room| {
            let mut widths = vec![0.0_f32; count];
            for (i, cell, head) in cells.clone() {
                let (_, width) = this.wrap_in(cell, this.look.cell_face(head), room);
                if let Some(widest) = widths.get_mut(i) {
                    *widest = widest.max(width.ceil());
                }
            }
            widths
        };
        let mut wanted = widths(self, Room::text(f32::INFINITY));
        if wanted.iter().sum::<f32>() > room {
            // Every column gets its longest word; what is left goes to those that want more.
            let words = widths(
                self,
                Room {
                    split_words: false,
                    ..Room::text(0.0)
                },
            );
            let needed = words.iter().sum::<f32>();
            if needed >= room {
                // Pages can scroll the table instead of breaking words.
                wanted = if self.look.page {
                    words
                } else {
                    shrink(&words, room)
                };
            } else {
                let share = (room - needed) / (wanted.iter().sum::<f32>() - needed);
                for (wanted, word) in wanted.iter_mut().zip(&words) {
                    *wanted = (word + (*wanted - word) * share).floor();
                }
            }
        }
        self.columns[first..first + count].copy_from_slice(&wanted);
        let padding = count as f32 * self.look.sheet().cell_padding.x * 2.0;
        let parent = self.places[doc.parent(nest) as usize];
        let width = wanted.iter().sum::<f32>() + padding;
        self.widen(parent, width);
        width
    }
}

/// Cuts the widest columns down to the same width, so that narrow ones keep their words whole.
fn shrink(widths: &[f32], mut room: f32) -> Vec<f32> {
    let mut sorted = widths.to_vec();
    sorted.sort_by(f32::total_cmp);
    let mut limit = 0.0;
    for (i, width) in sorted.iter().enumerate() {
        limit = room / (sorted.len() - i) as f32;
        if *width > limit {
            break;
        }
        room -= width;
    }
    widths.iter().map(|w| w.min(limit).floor()).collect()
}

impl Look<'_> {
    fn cell_face(&self, head: bool) -> Face {
        Face {
            bold: head,
            ..self.body()
        }
    }
}

impl Room {
    fn text(width: f32) -> Self {
        Self {
            width,
            keep_spaces: false,
            split_words: true,
        }
    }

    fn code(width: f32) -> Self {
        Self {
            keep_spaces: true,
            ..Self::text(width)
        }
    }
}

impl Run {
    fn plain(range: Range<usize>) -> Self {
        Self {
            range,
            flags: 0,
            link: 0,
            color: None,
        }
    }
}

impl Markdown {
    /// The looks in a passage, from the one that contains the byte `from`.
    fn runs(&self, passage: &Passage, from: usize) -> impl Iterator<Item = Run> {
        let spans = &self.spans[usize_range(&passage.spans)];
        let first = spans.partition_point(|s| s.end as usize <= from);
        let mut start = match first {
            0 => passage.text.start,
            n => spans[n - 1].end,
        };
        spans[first..].iter().map(move |span| Run {
            range: std::mem::replace(&mut start, span.end) as usize..span.end as usize,
            flags: span.flags,
            link: span.link,
            color: None,
        })
    }

    /// Whether a block is in a closed section. The title of a section always shows.
    fn is_hidden(&self, places: &[Place], block: &Block) -> bool {
        let closed = matches!(
            self.nests[block.nest as usize].kind,
            NestKind::Details { open: false, .. }
        );
        places[block.nest as usize].hidden
            || (closed && !matches!(block.body, Body::Text(Role::Summary, _)))
    }

    /// Takes the layout out, renewed if it does not fit anymore.
    fn current_layout(&mut self, ui: &Ui, width: f32, look: &Look<'_>) -> Layout {
        let width = if width.is_finite() {
            width.clamp(1.0, 100_000.0)
        } else {
            100_000.0
        };
        let probe = probe(ui.ctx());
        if let Some(layout) = self.layout.take()
            && Arc::ptr_eq(&layout.probe, &probe)
            && layout.key == look.key()
            // Nothing moves in a box that was made as wide as its longest line.
            && (layout.width == width || (!look.page && layout.size.x == width))
        {
            return layout;
        }
        let mut columns = 0;
        for nest in &mut self.nests {
            if let NestKind::Table {
                first,
                columns: count,
                ..
            } = &mut nest.kind
            {
                *first = columns;
                columns += *count;
            }
        }
        ui.ctx().fonts_mut(|fonts| {
            let mut arranger = Arranger {
                widths: Widths::new(fonts),
                doc: self,
                look,
                fonts,
                width,
                y: 0.0,
                margin: 0.0,
                widest: 0.0,
                spots: Vec::with_capacity(self.blocks.len()),
                places: vec![Place::default(); self.nests.len()],
                columns: vec![0.0; columns as usize],
            };
            arranger.arrange();
            Layout {
                key: look.key(),
                width,
                size: vec2(arranger.widest.ceil().min(width), arranger.y),
                probe,
                widths: arranger.widths,
                spots: arranger.spots,
                places: arranger.places,
                columns: arranger.columns,
                lines: BTreeMap::new(),
                painters: Vec::new(),
            }
        })
    }
}

// ----- painting ---------------------------------------------------------------------------------

/// Shapes single lines.
struct Shaper<'a, 'f> {
    text: &'a str,
    look: &'a Look<'a>,
    fonts: &'a mut FontsView<'f>,
    widths: &'a mut Widths,
    metrics: Metrics,
}

/// Puts all text of a line on one baseline.
#[derive(Clone, Copy)]
struct Metrics {
    /// Height above the baseline of both fonts at size 1, and the full height of the first.
    ascents: [f32; 2],
    height: f32,
}

impl Metrics {
    fn new(probe: &Galley) -> Self {
        let glyph = |i: usize| probe.rows.first().and_then(|row| row.glyphs.get(i));
        Self {
            ascents: [0, 1].map(|i| glyph(i).map_or(1.0, |g| g.font_ascent / 16.0)),
            height: glyph(0).map_or(1.2, |g| g.font_height / 16.0),
        }
    }

    fn baseline(self, face: Face) -> f32 {
        face.line / 2.0 + (self.ascents[0] - self.height / 2.0) * face.size
    }

    /// Middle of the capital letters in a line, where egui puts them on the pixels of the screen.
    fn middle(self, face: Face, scale: f32) -> f32 {
        let round = |y: f32| (y * scale).round() / scale;
        let baseline = round(round(face.line) - face.line + self.baseline(face));
        baseline - face.size * CAPITALS / 2.0
    }

    fn format(self, look: &Look<'_>, run: &Run, face: Face) -> TextFormat {
        let code = face.code || run.flags & (CODE | KEY) != 0;
        let size = look.text_size(face, run.flags);
        let raise = match run.flags & (RAISED | LOWERED) {
            RAISED => face.size * 0.35,
            LOWERED => face.size * -0.2,
            _ => 0.0,
        };
        let ascent = self.ascents[usize::from(code)] * size;
        let color = look.color(run, face);
        let bold = face.bold || run.flags & BOLD != 0;
        TextFormat {
            font_id: if code {
                fonts::editor(size)
            } else {
                fonts::ui(size)
            },
            color,
            // Text sticks to the bottom of its line height, so this puts all fonts on one baseline.
            line_height: Some(face.line - (self.baseline(face) - raise - ascent)),
            coords: draw::weight(if bold { 600.0 } else { 400.0 }),
            italics: run.flags & ITALIC != 0,
            strikethrough: match run.flags & STRIKE {
                0 => Stroke::NONE,
                _ => Stroke::new(1.0, color),
            },
            ..Default::default()
        }
    }
}

impl<'a, 'f> Shaper<'a, 'f> {
    fn new(
        text: &'a str,
        look: &'a Look<'a>,
        fonts: &'a mut FontsView<'f>,
        widths: &'a mut Widths,
        probe: &Galley,
    ) -> Self {
        Self {
            text,
            look,
            fonts,
            widths,
            metrics: Metrics::new(probe),
        }
    }

    fn line(
        &mut self,
        range: Range<usize>,
        runs: impl Iterator<Item = Run>,
        face: Face,
        keep_spaces: bool,
    ) -> Line {
        let text = &self.text[range.clone()];
        let end = range.start
            + if keep_spaces {
                text.len()
            } else {
                text.trim_end_matches(' ').len()
            };
        let mut job = LayoutJob {
            wrap: TextWrapping::no_max_width(),
            first_row_min_height: face.line,
            break_on_newline: false,
            ..Default::default()
        };
        let mut marks: Vec<(Range<usize>, u16, u16, f32)> = Vec::new();
        let mut colors: Vec<(Range<usize>, Color32)> = Vec::new();
        let mut shaped = None;
        let (mut chars, mut padding) = (0, 0.0);
        for run in runs {
            if run.range.start >= end {
                break;
            }
            let part = run.range.start.max(range.start)..run.range.end.min(end);
            let filled = run.flags & (CODE | KEY) != 0;
            let own = if filled {
                self.look.sheet().inline_padding
            } else {
                0.0
            };
            if run.range.start >= range.start {
                padding += own;
            }
            let (from, first) = (job.text.len(), chars);
            for c in self.text[part].chars() {
                let doubled =
                    c == ' ' && !keep_spaces && (job.text.is_empty() || job.text.ends_with(' '));
                if doubled || self.widths.of(self.fonts, face.code || filled, c).is_none() {
                    continue;
                }
                job.text.push(c);
                chars += 1;
            }
            if chars == first {
                continue;
            }
            // Shaping costs much more per section than per character, so text that only differs in
            // color stays in one section and is colored afterwards.
            let looks = run.flags & !DIM;
            match job.sections.last_mut() {
                Some(section) if shaped == Some(looks) && !filled && looks & STRIKE == 0 => {
                    section.byte_range.end = ByteIndex(job.text.len());
                }
                _ => job.sections.push(LayoutSection {
                    leading_space: padding,
                    byte_range: ByteIndex(from)..ByteIndex(job.text.len()),
                    format: self.metrics.format(self.look, &run, face),
                }),
            }
            shaped = Some(looks);
            colors.push((first..chars, self.look.color(&run, face)));
            padding = own;
            if filled || run.link != 0 {
                marks.push((first..chars, run.link, run.flags, own));
            }
        }
        let recolor = job.sections.len() < colors.len();
        fonts::note_text(&job.text);
        let mut galley = self.fonts.layout_job(job);
        if recolor {
            color_glyphs(Arc::make_mut(&mut galley), &colors);
        }
        let glyphs = galley.rows.first().map_or(&[][..], |row| &row.glyphs);
        let marks = marks
            .into_iter()
            .filter_map(|(range, link, flags, padding)| {
                let (first, last) = (glyphs.get(range.start)?, glyphs.get(range.end - 1)?);
                let x = Rangef::new(first.pos.x - padding, last.max_x() + padding);
                Some(Mark { x, link, flags })
            });
        Line {
            at: Vec2::ZERO,
            marks: marks.collect(),
            galley,
        }
    }

    /// Adds the lines of a passage in a column at `x`. `align` is 0 for left and 1 for right, within
    /// the width without what is `unused` of it.
    fn passage(
        &mut self,
        doc: &Markdown,
        passage: &Passage,
        face: Face,
        (x, width, align, unused): (f32, f32, f32, f32),
        out: &mut Vec<Line>,
    ) {
        let mut ranges = Vec::new();
        Room::text(width).wrap(
            (self.fonts, self.widths),
            self.text,
            doc.runs(passage, 0),
            (face, self.look),
            |range, _| ranges.push(range),
        );
        for (i, range) in ranges.into_iter().enumerate() {
            let runs = doc.runs(passage, range.start);
            let mut line = self.line(range, runs, face, false);
            let free = width - unused - line.galley.size().x;
            line.at = vec2(x + (free * align).max(0.0).round(), i as f32 * face.line);
            out.push(line);
        }
    }
}

/// Gives ranges of characters in a line their own colors.
fn color_glyphs(galley: &mut Galley, colors: &[(Range<usize>, Color32)]) {
    let Some(row) = galley
        .rows
        .first_mut()
        .map(|row| Arc::make_mut(&mut row.row))
    else {
        return;
    };
    for (range, color) in colors {
        for glyph in row.glyphs.get(range.clone()).unwrap_or_default() {
            let first = glyph.first_vertex as usize;
            // Spaces have no picture.
            if !glyph.uv_rect.is_nothing()
                && let Some(corners) = row.visuals.mesh.vertices.get_mut(first..first + 4)
            {
                for corner in corners {
                    corner.color = *color;
                }
            }
        }
    }
}

/// What one call of `show` paints with.
struct Canvas<'a> {
    ui: &'a Ui,
    look: &'a Look<'a>,
    origin: Pos2,
    width: f32,
    metrics: Metrics,
}

impl Canvas<'_> {
    fn rect(&self, x: Rangef, y: Rangef) -> Rect {
        let rect = Rect::from_x_y_ranges(x, y).translate(self.origin.to_vec2());
        rect.round_to_pixels(self.ui.pixels_per_point())
    }

    fn rule(&self, x: Rangef, y: f32, color: Color32) {
        draw::fill(
            self.ui.painter(),
            self.rect(x, Rangef::new(y, y + 1.0)),
            color,
        );
    }

    fn code_background(&self) -> Color32 {
        self.look.tint(0.07, 0.045)
    }

    /// Paints a line of text whose block is at `at` and returns where its links are.
    fn line(
        &self,
        painter: &Painter,
        at: Vec2,
        line: &Line,
        face: Face,
        links: &mut Vec<(Rect, u16)>,
    ) {
        let theme = self.look.theme;
        let at = at + line.at;
        for mark in &line.marks {
            let x = Rangef::new(at.x + mark.x.min, at.x + mark.x.max);
            if mark.flags & (CODE | KEY) != 0 {
                let margin = ((face.line - face.size * 1.45) / 2.0).max(0.0).round();
                let rect = self.rect(x, Rangef::new(at.y + margin, at.y + face.line - margin));
                if mark.flags & KEY != 0 {
                    painter.rect_filled(rect, 3.0, theme.keybinding_bg);
                    draw::outline(painter, rect, 3.0, theme.keybinding_border);
                } else {
                    painter.rect_filled(rect, 4.0, self.look.tint(0.12, 0.08));
                }
            }
            if mark.link != 0 {
                let mut rect = self.rect(x, Rangef::new(at.y, at.y + face.line));
                let clip = painter.clip_rect();
                rect.min.x = rect.min.x.max(clip.left());
                rect.max.x = rect.max.x.min(clip.right());
                if rect.width() > 0.0 {
                    links.push((rect, mark.link));
                }
            }
        }
        let place = (self.origin + at).round_to_pixels(self.ui.pixels_per_point());
        painter.galley(place, Arc::clone(&line.galley), self.look.foreground());
    }

    /// Paints what belongs to a quote, a list item or a code block as a whole.
    fn nest(&self, kind: &NestKind, place: &Place) {
        let sheet = self.look.sheet();
        let painter = self.ui.painter();
        let y = Rangef::new(place.top, place.bottom);
        match kind {
            NestKind::Quote(alert) if !place.flat => {
                let left = place.x - sheet.quote_indent;
                let bar = Rangef::new(left, left + sheet.quote_bar);
                let color = match alert {
                    Some(kind) => self.look.alert_color(*kind),
                    None => self.look.tint(0.35, 0.2),
                };
                if self.look.page {
                    let rect = self.rect(Rangef::new(left, place.right), y);
                    painter.rect_filled(rect, 2.0, self.code_background());
                }
                painter.rect_filled(self.rect(bar, y), 1.0, color);
            }
            NestKind::Code { .. } if self.look.page => {
                let padding = sheet.code_padding.x;
                let rect = self.rect(Rangef::new(place.x - padding, place.right + padding), y);
                painter.rect_filled(rect, 3.0, self.code_background());
                draw::outline(painter, rect, 3.0, self.look.theme.widget_border);
            }
            NestKind::Item(marker) => self.marker(marker, vec2(place.x, place.top)),
            _ => {}
        }
    }

    fn marker(&self, marker: &Marker, at: Vec2) {
        let painter = self.ui.painter();
        let (size, color) = (self.look.size, self.look.foreground());
        let line = self.look.body().line;
        let middle = self.origin + at + vec2(-size, line / 2.0 + 0.5);
        // Shaped like the text of the item, so that both are on one baseline at every scale.
        let number = |n: &u32, color: Color32| {
            let run = Run {
                color: Some(color),
                ..Run::plain(0..0)
            };
            let mut job = LayoutJob {
                wrap: TextWrapping::no_max_width(),
                first_row_min_height: line,
                ..Default::default()
            };
            let format = self.metrics.format(self.look, &run, self.look.body());
            job.append(&format!("{n}."), 0.0, format);
            fonts::note_text(&job.text);
            let galley = painter.layout_job(job);
            let offset = vec2(-size * 0.5 - galley.size().x, 0.0);
            let place = (self.origin + at + offset).round_to_pixels(painter.pixels_per_point());
            painter.galley(place, galley, color);
        };
        match marker {
            Marker::Bullet(0) => {
                painter.circle_filled(middle, size * 0.19, color);
            }
            Marker::Bullet(1) => {
                painter.circle_stroke(middle, size * 0.19, Stroke::new(1.0, color));
            }
            Marker::Bullet(_) => {
                let square = Rect::from_center_size(middle, Vec2::splat((size * 0.34).round()));
                draw::fill(
                    painter,
                    square.round_to_pixels(painter.pixels_per_point()),
                    color,
                );
            }
            Marker::Number(n) => number(n, color),
            Marker::Note(n) => number(n, self.look.quiet()),
            Marker::Check(done) => {
                let theme = self.look.theme;
                let rect = Rect::from_center_size(middle, Vec2::splat(size));
                let rect = rect.round_to_pixels(painter.pixels_per_point());
                if *done {
                    painter.rect_filled(rect, 3.0, theme.button_bg);
                    draw::icon(
                        painter,
                        rect.center(),
                        codicon::CHECK,
                        size - 1.0,
                        theme.button_fg,
                    );
                } else {
                    draw::outline(painter, rect, 3.0, self.look.tint(0.5, 0.5));
                }
            }
        }
    }
}

const TRIANGLE_DOWN: char = '\u{eb6e}';
const TRIANGLE_RIGHT: char = '\u{eb70}';
const REPORT: char = '\u{eb42}';

fn alert_icon(kind: BlockQuoteKind) -> char {
    match kind {
        BlockQuoteKind::Note => codicon::INFO,
        BlockQuoteKind::Tip => codicon::LIGHTBULB,
        BlockQuoteKind::Important => REPORT,
        BlockQuoteKind::Warning => codicon::WARNING,
        BlockQuoteKind::Caution => codicon::ERROR,
    }
}

impl Markdown {
    /// Paints it with the top left corner at `origin`, only what is inside the clip rect. Returns the
    /// target of a link that was clicked: an address, a path or, for places in this text, `#` and
    /// what [`Self::anchor`] takes.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        origin: Pos2,
        width: f32,
        look: &Look<'_>,
    ) -> Option<String> {
        let mut layout = self.current_layout(ui, width, look);
        let canvas = Canvas {
            ui,
            look,
            origin: origin.round_to_pixels(ui.pixels_per_point()),
            width: if look.page {
                layout.width
            } else {
                layout.size.x
            },
            metrics: Metrics::new(&layout.probe),
        };
        let clip = ui.clip_rect().translate(-canvas.origin.to_vec2());
        // Backgrounds reach a bit further than the blocks they belong to.
        let (top, bottom) = (clip.top() - 24.0, clip.bottom() + 24.0);
        let first = layout.spots.partition_point(|s| s.y + s.height <= top);
        let last = layout.spots.partition_point(|s| s.y < bottom).max(first);
        layout
            .lines
            .retain(|i, _| (first..last).contains(&(*i as usize)));

        let nests = self.nests_of(first..last, &layout.places);
        for nest in &nests {
            let place = &layout.places[*nest as usize];
            if !place.hidden {
                canvas.nest(&self.nests[*nest as usize].kind, place);
            }
        }
        let started = Instant::now();
        let mut links = Vec::new();
        let mut toggled = None;
        let mut unfinished = false;
        let mut tried = false;
        for i in first..last {
            if self.is_hidden(&layout.places, &self.blocks[i]) {
                continue;
            }
            let key = index(i);
            let mut done = true;
            let lines = match layout.lines.remove(&key) {
                Some(lines) => lines,
                None => {
                    let lines;
                    (lines, done) =
                        self.shape(ui.ctx(), &mut layout, i, look, (started, &mut tried));
                    lines
                }
            };
            self.paint(&canvas, &layout, i, &lines, &mut links);
            if self.title(&canvas, &layout, i) {
                toggled = Some(self.blocks[i].nest);
            }
            if done {
                layout.lines.insert(key, lines);
            }
            unfinished |= !done;
        }
        if unfinished {
            ui.ctx().request_repaint();
        }
        // Colors are only looked up again for a long code block that comes into view piece by piece.
        layout.painters.retain(|p| {
            let long = |lines: u32| unfinished || lines as usize > CODE_LINES;
            nests.contains(&p.nest)
                && matches!(self.nests[p.nest as usize].kind, NestKind::Code { lines, .. } if long(lines))
        });
        let clicked = self.links(&canvas, &links);
        let wide: Vec<_> = nests
            .iter()
            .map(|nest| (*nest, &layout.places[*nest as usize]))
            .filter(|(_, p)| !p.hidden && p.scrolls())
            .map(|(nest, p)| {
                let padding = match self.nests[nest as usize].kind {
                    NestKind::Code { .. } => look.sheet().code_padding.x,
                    _ => 0.0,
                };
                let x = Rangef::new(p.x - padding, p.right + padding);
                (
                    nest,
                    p.wide + padding * 2.0,
                    canvas.rect(x, Rangef::new(p.top, p.bottom)),
                )
            })
            .collect();
        for (nest, wide, rect) in wide {
            self.scroll_sideways(ui, look, rect, wide, nest);
        }
        self.layout = Some(layout);
        if let Some(nest) = toggled
            && let NestKind::Details { open, .. } = &mut self.nests[nest as usize].kind
        {
            *open = !*open;
            self.layout = None;
            ui.ctx().request_repaint();
        }
        clicked
    }

    /// Everything that the blocks are in, outer ones first. A closed section can hold thousands of
    /// blocks at the same height, so those are skipped.
    fn nests_of(&self, blocks: Range<usize>, places: &[Place]) -> Vec<u32> {
        let mut nests = Vec::new();
        let mut last = 0;
        for block in &self.blocks[blocks] {
            if block.nest == last || self.is_hidden(places, block) {
                continue;
            }
            last = block.nest;
            let mut nest = last;
            while nest != 0 {
                nests.push(nest);
                nest = self.parent(nest);
            }
        }
        nests.sort_unstable();
        nests.dedup();
        nests
    }

    fn is_centered(&self, block: &Block) -> bool {
        let mut nest = block.nest;
        while nest != 0 {
            match self.nests[nest as usize].kind {
                NestKind::Center => return true,
                NestKind::List { .. } | NestKind::Quote(_) => break,
                _ => nest = self.parent(nest),
            }
        }
        block.center
    }

    /// Lays out the text of a block. Also tells whether it has its final colors.
    fn shape(
        &self,
        ctx: &Context,
        layout: &mut Layout,
        block: usize,
        look: &Look<'_>,
        (started, tried): (Instant, &mut bool),
    ) -> (Vec<Line>, bool) {
        let block = &self.blocks[block];
        let place = layout.places[block.nest as usize];
        let room = place.right - place.x;
        let mut out = Vec::new();
        let mut done = true;
        let mut runs = Vec::new();
        if let Body::Code(text, first) = &block.body {
            (runs, done) = self.code_runs(layout, block.nest, text, *first, look, (started, tried));
        }
        ctx.fonts_mut(|fonts| {
            let probe = Arc::clone(&layout.probe);
            let mut shaper = Shaper::new(&self.text, look, fonts, &mut layout.widths, &probe);
            match &block.body {
                Body::Text(role, passage) => {
                    let indent = title_indent(*role);
                    let align = if self.is_centered(block) { 0.5 } else { 0.0 };
                    // A hover is only as wide as its longest line.
                    let unused = if look.page {
                        0.0
                    } else {
                        layout.width - layout.size.x
                    };
                    let column = (indent, room - indent, align, unused);
                    shaper.passage(self, passage, look.face(*role), column, &mut out);
                }
                Body::Code(..) => {
                    let room = if look.page { f32::INFINITY } else { room };
                    shaper.code(runs, room, &mut out);
                }
                Body::Row { cells, head } => {
                    let NestKind::Table { aligns, first, .. } =
                        &self.nests[block.nest as usize].kind
                    else {
                        return;
                    };
                    let padding = look.sheet().cell_padding;
                    let mut x = padding.x;
                    for (i, cell) in self.cells[usize_range(cells)].iter().enumerate() {
                        let column = layout.columns.get(*first as usize + i);
                        let width = column.copied().unwrap_or(1.0);
                        let align = match aligns.get(i) {
                            Some(Alignment::Center) => 0.5,
                            Some(Alignment::Right) => 1.0,
                            _ => 0.0,
                        };
                        shaper.passage(
                            self,
                            cell,
                            look.cell_face(*head),
                            (x, width, align, 0.0),
                            &mut out,
                        );
                        x += width + padding.x * 2.0;
                    }
                }
                Body::Rule => {}
            }
        });
        (out, done)
    }

    /// Splits lines of code into runs of one color. Also tells whether the colors are known yet.
    fn code_runs(
        &self,
        layout: &mut Layout,
        nest: u32,
        text: &Range<u32>,
        first: u32,
        look: &Look<'_>,
        (started, tried): (Instant, &mut bool),
    ) -> (Vec<Vec<Run>>, bool) {
        let NestKind::Code {
            language,
            text: all,
            ..
        } = &self.nests[nest as usize].kind
        else {
            return (Vec::new(), true);
        };
        let mut lines = Vec::new();
        let mut start = text.start as usize;
        for line in self.text[usize_range(text)].split('\n') {
            lines.push(vec![Run::plain(start..start + line.len())]);
            start += line.len() + 1;
        }
        if language.id == "plaintext" {
            return (lines, true);
        }
        let known = layout.painters.iter().position(|p| p.nest == nest);
        let painter = known.unwrap_or_else(|| {
            let buffer = Buffer::from_text(&self.text[usize_range(all)]);
            let highlighter = Highlighter::new(language, &buffer);
            layout.painters.push(CodePainter {
                nest,
                buffer,
                highlighter,
            });
            layout.painters.len() - 1
        });
        let CodePainter {
            buffer,
            highlighter,
            ..
        } = &mut layout.painters[painter];
        let first = first as usize;
        let budget = COLOR_BUDGET.saturating_sub(started.elapsed());
        // Shaping the text may have used up the time, but some progress is needed in every frame.
        if budget.is_zero() && std::mem::replace(tried, true) {
            return (lines, false);
        }
        *tried = true;
        if highlighter.advance(buffer, &look.theme.tokens, first + lines.len(), budget) {
            return (lines, false);
        }
        for (i, line) in lines.iter_mut().enumerate() {
            let spans = highlighter.spans(first + i);
            let whole = line[0].range.clone();
            let mut start = whole.start;
            let mut colored = Vec::with_capacity(spans.len());
            for span in spans {
                let rest = &self.text[start..whole.end];
                let len = rest
                    .char_indices()
                    .nth(span.len as usize)
                    .map_or(rest.len(), |(at, _)| at);
                let bold = if span.bold { BOLD } else { 0 };
                let italic = if span.italic { ITALIC } else { 0 };
                colored.push(Run {
                    range: start..start + len,
                    flags: bold | italic,
                    link: 0,
                    color: span.color.map(|[r, g, b]| Color32::from_rgb(r, g, b)),
                });
                start += len;
            }
            if start == whole.end && !colored.is_empty() {
                *line = colored;
            }
        }
        (lines, true)
    }

    fn paint(
        &self,
        canvas: &Canvas<'_>,
        layout: &Layout,
        i: usize,
        lines: &[Line],
        links: &mut Vec<(Rect, u16)>,
    ) {
        let look = canvas.look;
        let block = &self.blocks[i];
        let place = &layout.places[block.nest as usize];
        let spot = layout.spots[i];
        let mut at = vec2(place.x, spot.y);
        let mut painter = canvas.ui.painter().clone();
        if place.scrolls() {
            at.x -= self.scroll_of(block.nest);
            let x = canvas.rect(Rangef::new(place.x, place.right), Rangef::new(0.0, 0.0));
            let inside = painter
                .clip_rect()
                .intersect(Rect::everything_right_of(x.left()));
            painter.set_clip_rect(inside.intersect(Rect::everything_left_of(x.right())));
        }
        let painter = &painter;
        match &block.body {
            Body::Text(role, _) => {
                let face = look.face(*role);
                for line in lines {
                    canvas.line(painter, at, line, face, links);
                }
                if look.underline_space(*role) > 0.0 {
                    let x = Rangef::new(place.x, place.right);
                    canvas.rule(x, spot.y + spot.height - 1.0, look.tint(0.2, 0.2));
                }
            }
            Body::Code(..) => {
                let face = look.code_face();
                for line in lines {
                    canvas.line(painter, at, line, face, links);
                }
            }
            Body::Row { head, .. } => {
                let padding = look.sheet().cell_padding;
                for line in lines {
                    canvas.line(painter, at + vec2(0.0, padding.y), line, look.body(), links);
                }
                let NestKind::Table { first, columns, .. } = self.nests[block.nest as usize].kind
                else {
                    return;
                };
                let widths = &layout.columns[first as usize..][..columns as usize];
                let width = widths.iter().map(|w| w + padding.x * 2.0).sum::<f32>();
                let x = Rangef::new(place.x, (place.x + width).min(place.right));
                let next = self.blocks.get(i + 1).is_some_and(|b| b.nest == block.nest);
                if *head || next {
                    let color = if *head {
                        look.tint(0.6, 0.6)
                    } else {
                        look.tint(0.2, 0.2)
                    };
                    canvas.rule(x, spot.y + spot.height - 1.0, color);
                }
            }
            Body::Rule => {
                let x = if look.page {
                    Rangef::new(place.x, place.right)
                } else if block.nest == 0 {
                    Rangef::new(-HOVER_PADDING, canvas.width + HOVER_PADDING)
                } else {
                    Rangef::new(place.x, canvas.width)
                };
                canvas.rule(x, spot.y, look.tint(0.2, 0.2));
            }
        }
    }

    /// Paints what stands before the title of an alert or a section. Returns whether it was clicked.
    fn title(&self, canvas: &Canvas<'_>, layout: &Layout, i: usize) -> bool {
        let block = &self.blocks[i];
        let Body::Text(role, _) = &block.body else {
            return false;
        };
        let place = &layout.places[block.nest as usize];
        let spot = layout.spots[i];
        let look = canvas.look;
        let painter = canvas.ui.painter();
        let scale = painter.pixels_per_point();
        let top = (canvas.origin + vec2(place.x, spot.y)).round_to_pixels(scale);
        // The pictures sit a bit above the middle of the icon font.
        let center = top + vec2(7.0, canvas.metrics.middle(look.body(), scale) + 0.5);
        match role {
            Role::Alert(kind) => {
                draw::icon(
                    painter,
                    center,
                    alert_icon(*kind),
                    16.0,
                    look.alert_color(*kind),
                );
                false
            }
            Role::Summary => {
                let open = matches!(
                    self.nests[block.nest as usize].kind,
                    NestKind::Details { open: true, .. }
                );
                let glyph = if open { TRIANGLE_DOWN } else { TRIANGLE_RIGHT };
                draw::icon(painter, center, glyph, 14.0, look.foreground());
                let x = Rangef::new(place.x, place.right);
                let rect = canvas.rect(x, Rangef::new(spot.y, spot.y + spot.height));
                let id = canvas
                    .ui
                    .id()
                    .with(("markdown-section", self.id, block.nest));
                let response = canvas.ui.interact(rect, id, canvas.look.sense());
                draw::name(&response, WidgetType::CollapsingHeader, "Section");
                response.on_hover_cursor(CursorIcon::PointingHand).clicked()
            }
            _ => false,
        }
    }

    fn scroll_of(&self, nest: u32) -> f32 {
        self.scrolled
            .iter()
            .find(|(n, _)| *n == nest)
            .map_or(0.0, |(_, x)| *x)
    }

    /// Lets long lines of code and wide tables be scrolled.
    fn scroll_sideways(
        &mut self,
        ui: &mut Ui,
        look: &Look<'_>,
        rect: Rect,
        content: f32,
        nest: u32,
    ) {
        let before = self.scroll_of(nest);
        let mut offset = before - draw::wheel(ui, rect.intersect(ui.clip_rect())).x;
        let bar = draw::Scrollbar {
            vertical: false,
            content,
            viewport: rect.width(),
        };
        let track = rect.shrink(1.0).with_min_y(rect.bottom() - 9.0);
        let id = ui.id().with(("markdown-scroll", self.id, nest));
        draw::region(ui, rect, "scroll", |ui| {
            bar.show(ui, id, track, &mut offset, look.theme);
        });
        if offset != before {
            self.scrolled.retain(|(n, _)| *n != nest);
            self.scrolled.push((nest, offset));
            ui.ctx().request_repaint();
        }
    }

    /// Handles the links in view and returns the target of one that was clicked.
    fn links(&self, canvas: &Canvas<'_>, links: &[(Rect, u16)]) -> Option<String> {
        let ui = canvas.ui;
        let mut hovered = 0;
        let mut clicked = None;
        for (i, (rect, link)) in links.iter().enumerate() {
            let target = &self.links[usize::from(*link) - 1];
            // A link can go over several lines.
            let part = links[..i]
                .iter()
                .rev()
                .take_while(|(_, l)| l == link)
                .count();
            let id: Id = ui.id().with(("markdown-link", self.id, link, part));
            let response = ui.interact(*rect, id, canvas.look.sense());
            draw::name(&response, WidgetType::Link, target);
            if response.has_focus() {
                draw::outline(ui.painter(), *rect, 2.0, canvas.look.theme.focus);
            }
            if response.hovered() {
                hovered = *link;
            }
            if response.clicked() {
                clicked = Some(target.to_string());
            }
            let response = response.on_hover_cursor(CursorIcon::PointingHand);
            if response.hovered() {
                response.on_hover_text(shorten(target));
            }
        }
        for (rect, _) in links
            .iter()
            .filter(|(_, link)| *link == hovered && hovered != 0)
        {
            let y = (rect.center().y + canvas.look.size * 0.5).round();
            let line = Rect::from_min_max(pos2(rect.left(), y), pos2(rect.right(), y + 1.0));
            draw::fill(ui.painter(), line, canvas.look.theme.link);
        }
        clicked
    }
}

/// The start of an address that is too long for a tooltip.
fn shorten(target: &str) -> String {
    match target.char_indices().nth(200) {
        Some((at, _)) => format!("{}…", &target[..at]),
        None => target.to_owned(),
    }
}

impl Look<'_> {
    /// Tab moves between the links of a page, but belongs to the editor while a hover is shown.
    fn sense(&self) -> Sense {
        if self.page {
            Sense::click()
        } else {
            Sense::CLICK
        }
    }
}

impl Shaper<'_, '_> {
    /// Adds lines of code, wrapped at `width`.
    fn code(&mut self, lines: Vec<Vec<Run>>, width: f32, out: &mut Vec<Line>) {
        let face = self.look.code_face();
        for runs in lines {
            let (Some(first), Some(last)) = (runs.first(), runs.last()) else {
                continue;
            };
            let whole = first.range.start..last.range.end;
            let mut ranges = Vec::new();
            if width.is_finite() {
                Room::code(width).wrap(
                    (self.fonts, self.widths),
                    self.text,
                    std::iter::once(Run::plain(whole)),
                    (face, self.look),
                    |range, _| ranges.push(range),
                );
            } else {
                ranges.push(whole);
            }
            for range in ranges {
                let start = range.start;
                let runs = runs.iter().filter(|r| r.range.end > start).map(|r| Run {
                    range: r.range.clone(),
                    ..*r
                });
                let mut line = self.line(range, runs, face, true);
                line.at.y = out.len() as f32 * face.line;
                out.push(line);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event as Input, Modifiers, PointerButton, RawInput};

    use super::super::theme::THEMES;
    use super::*;

    struct Screen {
        ctx: Context,
        theme: Theme,
        page: bool,
    }

    impl Screen {
        fn new(page: bool) -> Self {
            let ctx = Context::default();
            ctx.set_fonts(fonts::definitions(&fonts::SystemFonts::default()));
            let theme = Theme::load(&THEMES[0]);
            Self { ctx, theme, page }
        }

        fn look(&self) -> Look<'_> {
            Look {
                theme: &self.theme,
                size: 14.0,
                code_size: 14.0,
                page: self.page,
            }
        }

        fn input(&self) -> RawInput {
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                focused: true,
                ..Default::default()
            }
        }

        /// Shows it at the top left of an 800 x 600 window, scrolled down by `scroll`.
        fn show(
            &self,
            md: &mut Markdown,
            width: f32,
            scroll: f32,
            events: Vec<Input>,
        ) -> (Vec2, Option<String>) {
            let look = self.look();
            let input = RawInput {
                events,
                ..self.input()
            };
            let mut result = (Vec2::ZERO, None);
            let output = self.ctx.run_ui(input, |ui| {
                let size = md.measure(ui, width, &look);
                result = (size, md.show(ui, pos2(0.0, -scroll), width, &look));
            });
            self.ctx.tessellate(output.shapes, output.pixels_per_point);
            result
        }

        fn click(&self, md: &mut Markdown, at: Pos2) -> Option<String> {
            let button = |pressed| Input::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.show(md, 700.0, 0.0, vec![Input::PointerMoved(at)]);
            self.show(md, 700.0, 0.0, vec![button(true)]);
            self.show(md, 700.0, 0.0, vec![button(false)]).1
        }
    }

    /// The text of every block, table cells separated by `|`.
    fn blocks(text: &str) -> Vec<String> {
        let md = Markdown::parse(text);
        let get = |range: &Range<u32>| md.text[usize_range(range)].to_owned();
        md.blocks
            .iter()
            .map(|block| match &block.body {
                Body::Text(_, passage) => get(&passage.text),
                Body::Code(text, _) => get(text),
                Body::Rule => "---".to_owned(),
                Body::Row { cells, .. } => {
                    let cells = md.cells[usize_range(cells)].iter();
                    cells.map(|c| get(&c.text)).collect::<Vec<_>>().join("|")
                }
            })
            .collect()
    }

    /// Text with the looks and links in it, like `[bold:text]`.
    fn looks(text: &str) -> String {
        let md = Markdown::parse(text);
        let mut out = String::new();
        let mut start = 0;
        for span in &md.spans {
            let text = &md.text[start..span.end as usize];
            start = span.end as usize;
            let names = [
                (BOLD, "bold"),
                (ITALIC, "italic"),
                (STRIKE, "strike"),
                (CODE, "code"),
                (KEY, "key"),
                (DIM, "dim"),
                (SMALL, "small"),
                (RAISED, "raised"),
                (LOWERED, "lowered"),
            ];
            let mut tags: Vec<&str> = names
                .iter()
                .filter(|(f, _)| span.flags & f != 0)
                .map(|(_, n)| *n)
                .collect();
            if span.link != 0 {
                tags.push(&md.links[usize::from(span.link) - 1]);
            }
            if tags.is_empty() {
                out.push_str(text);
            } else {
                out.push_str(&format!("[{}:{text}]", tags.join(",")));
            }
        }
        out
    }

    #[test]
    fn inline_text() {
        assert_eq!(
            looks("a **b *c*** ~~d~~ `e  f` \\*g\\* &amp; &copy;\nh"),
            "a [bold:b ][bold,italic:c] [strike:d] [code:e f] *g* & © h"
        );
        assert_eq!(looks("one  \ntwo\\\nthree"), "one\ntwo\nthree");
        assert_eq!(
            looks("[a `b`](c.md) <me@x.org>"),
            "[c.md:a ][code,c.md:b] [mailto:me@x.org:me@x.org]"
        );
        assert_eq!(looks("H<sub>2</sub>"), "H[small,lowered:2]");
    }

    #[test]
    fn bare_addresses_become_links() {
        assert_eq!(
            looks("see https://a.b/c_d_(e), or (http://x.y)."),
            "see [https://a.b/c_d_(e):https://a.b/c_d_(e)], or ([http://x.y:http://x.y])."
        );
        assert_eq!(
            looks("`https://a.b` xhttp://a.b https://"),
            "[code:https://a.b] xhttp://a.b https://"
        );
    }

    #[test]
    fn html_is_not_shown() {
        assert_eq!(
            looks(
                "<b>a</b> <em>b</em> <code>c</code> <kbd>d</kbd> <a href='e.md'>f</a> <span>g</span><!-- h -->"
            ),
            "[bold:a] [italic:b] [code:c] [key:d] [e.md:f] g"
        );
        let html = "<div>\n<style>p { color: red }</style>\n<p>One<br>two</p>\n<script>\nx < y\n</script>\n\
                    <ul><li>three<li>four</ul>\n<img\n  alt=\"a > b\"\n  src=x.png>\n<hr/>\n&lt;tag&gt; &nbsp;&hearts;\n</div>";
        assert_eq!(
            blocks(html),
            ["One\ntwo", "three", "four", "a > b", "---", "<tag> \u{a0}♥"]
        );
        // Not closed in its paragraph, so it ends there.
        assert_eq!(looks("<b>a\n\nb"), "[bold:a]b");
        assert_eq!(blocks("**<b>a**</b> b"), ["a b"]);
        assert_eq!(blocks("a < b && c > d <3"), ["a < b && c > d <3"]);
        assert_eq!(
            blocks("<pre><code class=\"language-js\">let a;\n  b\n</code></pre>"),
            ["let a;\n  b"]
        );
    }

    #[test]
    fn elements_named_in_text_hide_nothing() {
        assert_eq!(
            blocks("The <button> element.\n\nSecond.\n\n```rust\nlet a = 1;\n```\n\n# Heading"),
            ["The element.", "Second.", "let a = 1;", "Heading"]
        );
        assert_eq!(
            blocks("Fills the <select> with <option>s. Returns nothing.\n\n```ts\nf()\n```"),
            ["Fills the with s. Returns nothing.", "f()"]
        );
        assert_eq!(blocks("<svg/> after svg\n\nnext"), ["after svg", "next"]);
        assert_eq!(blocks("|a <video>|b|\n|-|-|\n|c|d|"), ["a|b", "c|d"]);
        assert_eq!(
            looks("a **b** <svg><title>*c*</title> d</svg> `e`<script>f</script>g"),
            "a [bold:b] [code:e]g"
        );
        assert_eq!(blocks("<svg>a</svg>\n\nb"), ["b"]);
        assert_eq!(blocks("x <svg>a</svg>"), ["x"]);
    }

    #[test]
    fn footnotes_are_numbered_by_reference() {
        let text =
            "[^b]: late\n\nx[^Long-Name] y[^b] z[^long-name]\n\n[^long-name]: note\n\n[^c]: unused";
        assert_eq!(
            looks(text),
            "latex[small,raised,#fn-Long-Name:1] y[small,raised,#fn-b:2] z[small,raised,#fn-long-name:1]noteunused"
        );
        let md = Markdown::parse(text);
        let numbers: Vec<u32> = md
            .nests
            .iter()
            .filter_map(|n| match n.kind {
                NestKind::Item(Marker::Note(n)) => Some(n),
                _ => None,
            })
            .collect();
        assert_eq!(numbers, [2, 1, 3]);
    }

    #[test]
    fn html_blocks_around_markdown() {
        let md = Markdown::parse(
            "<div align=\"center\">\n\n# Title\n\n</div>\n\ntext\n\n<h2 align=center>Two</h2>",
        );
        let centered: Vec<bool> = md.blocks.iter().map(|b| md.is_centered(b)).collect();
        assert_eq!(centered, [true, false, true]);
        assert!(matches!(md.blocks[2].body, Body::Text(Role::Heading(2), _)));
    }

    #[test]
    fn html_tables() {
        let html = "<table>\n<tr><th>A<th>B</tr>\n<tr><td>\n\n**c**\n\n- d\n\n</td><td>e</td></tr>\n<tr><td></td></tr></table>\n\nend";
        assert_eq!(blocks(html), ["A|B", "c\n• d|e", "end"]);
        assert_eq!(blocks("| a | b |\n|---|---|\n| c |"), ["a|b", "c|"]);
    }

    #[test]
    fn badges_leave_nothing_behind() {
        let text = "[![Build](https://ci.example/b.svg)](https://x) | [![Docs](y.svg)](y)\n\n\
                    ![](a.png) ![npm](https://img.shields.io/npm/v/x)\n\n# ![Logo](logo.png)\n\n\
                    <p align=center><a href=x><img src=y alt=z></a><br>\n<br></p>\n\n- ![](x.png)\n\nText ![](x.png)\\\nmore";
        assert_eq!(blocks(text), ["Logo", "Text\nmore"]);
        assert_eq!(looks("![A picture](a.png)"), "[italic,dim:A picture]");
        assert!(Markdown::parse("![](a.png)").is_empty());
    }

    #[test]
    fn details() {
        let mut md = Markdown::parse(
            "<details>\n<summary>More</summary>\n\nHidden\n\n- a\n</details>\n\nEnd",
        );
        let screen = Screen::new(true);
        let closed = screen.show(&mut md, 700.0, 0.0, Vec::new()).0;
        assert_eq!(screen.click(&mut md, pos2(20.0, 10.0)), None);
        let open = screen.show(&mut md, 700.0, 0.0, Vec::new()).0;
        assert!(open.y > closed.y + 40.0, "{open} {closed}");
        assert_eq!(blocks("<details>a</details>"), ["Details", "a"]);
        assert_eq!(
            blocks("<details><summary><h2>b</h2></summary>a</details>"),
            ["b", "a"]
        );
        for summary in ["<img src=badge.svg>", "<img src=logo.png>", ""] {
            let text =
                format!("<details><summary>{summary}</summary>\n\nBody\n\n</details>\n\nEnd");
            assert_eq!(blocks(&text), ["Details", "Body", "End"]);
            let mut md = Markdown::parse(&text);
            let closed = screen.show(&mut md, 700.0, 0.0, Vec::new()).0;
            screen.click(&mut md, pos2(20.0, 10.0));
            let open = screen.show(&mut md, 700.0, 0.0, Vec::new()).0;
            assert!(open.y > closed.y + 20.0, "{open} {closed}");
        }
    }

    #[test]
    fn closed_sections_cost_nothing() {
        let text = format!(
            "<details><summary>x</summary>\n\n{}</details>",
            "- a\n\n".repeat(500)
        );
        let mut md = Markdown::parse(&text);
        Screen::new(true).show(&mut md, 700.0, 0.0, Vec::new());
        let places = &md.layout.as_ref().unwrap().places;
        assert_eq!(md.nests_of(0..md.blocks.len(), places), [1]);
    }

    #[test]
    fn code_blocks() {
        let id = |fence: &str| language(fence).id;
        assert_eq!(id("rust,no_run"), "rust");
        assert_eq!(id("rs"), "rust");
        assert_eq!(id("TS"), "typescript");
        assert_eq!(id("tsx"), "typescriptreact");
        assert_eq!(id("console"), "shellscript");
        assert_eq!(id("c++"), "cpp");
        assert_eq!(id("C#"), "csharp");
        assert_eq!(id("jsonc"), "jsonc");
        assert_eq!(id("yml"), "yaml");
        assert_eq!(id("js {1,3}"), "javascript");
        assert_eq!(id("nonsense"), "plaintext");
        assert_eq!(blocks("```\n\ta\n b\tc\n\n```"), ["    a\n b  c"]);
        let long = format!("```rust\n{}```", "let a = 1;\n".repeat(100));
        let md = Markdown::parse(&long);
        assert_eq!(md.blocks.len(), 4);
        assert!(matches!(&md.blocks[3].body, Body::Code(text, 96) if text.len() == 43));
        let cut = &blocks(&format!("```json\n{}\nb\n```", "a".repeat(300_000)))[0];
        assert_eq!(cut.chars().count(), LONG_LINE + 3);
        assert!(cut.ends_with("a…\nb"));
        let md = Markdown::parse("```\nhttps://a.b/1\n```\n\n[real](target)");
        assert_eq!(md.links, ["target".into()]);
    }

    #[test]
    fn front_matter_is_skipped() {
        assert_eq!(blocks("---\ntitle: x\n---\n# A"), ["A"]);
        assert_eq!(blocks("---\n\na: b\n\n---"), ["---", "a: b", "---"]);
        assert_eq!(blocks("\u{feff}# Title\n\ntext"), ["Title", "text"]);
        assert_eq!(blocks("\u{feff}---\ntitle: x\n---\n# A"), ["A"]);
    }

    #[test]
    fn anchors() {
        let text = "# One & Two!\n\ntext\n\n## `foo_bar`-Baz\n\n## Same\n\n## Same\n\n<a name=\"Here\"></a>\n\nx[^n]\n\n[^n]: y";
        let mut md = Markdown::parse(text);
        assert_eq!(md.anchor("#one--two"), None);
        Screen::new(true).show(&mut md, 700.0, 0.0, Vec::new());
        let order = [
            "one--two",
            "#foo_bar-baz",
            "user-content-same",
            "#same-1",
            "#here",
            "#fn-n",
        ];
        let offsets: Vec<f32> = order.iter().map(|id| md.anchor(id).unwrap()).collect();
        assert_eq!(offsets[0], 0.0);
        assert!(offsets.is_sorted_by(|a, b| a < b), "{offsets:?}");
        assert_eq!(md.anchor("#nope"), None);
        assert_eq!(slug("✨ Über uns: 1.0"), "-über-uns-10");
        assert_eq!(percent_decode("a%20b%C3%A9%"), "a bé%");
    }

    #[test]
    fn links_are_returned_when_clicked() {
        for page in [true, false] {
            let screen = Screen::new(page);
            let mut md = Markdown::parse("[first](https://a.b/c) and [second](#two)");
            assert_eq!(
                screen.click(&mut md, pos2(10.0, 10.0)).as_deref(),
                Some("https://a.b/c")
            );
            assert_eq!(
                screen.click(&mut md, pos2(80.0, 10.0)).as_deref(),
                Some("#two")
            );
            assert_eq!(screen.click(&mut md, pos2(300.0, 10.0)), None);
        }
    }

    #[test]
    fn texts_in_one_ui_do_not_share_links() {
        let screen = Screen::new(false);
        let mut texts = ["[one](#a)", "[two](#b)"].map(Markdown::parse);
        let mut click = |at: Pos2| {
            let button = |pressed| Input::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            let look = screen.look();
            let mut hits = Vec::new();
            for event in [Input::PointerMoved(at), button(true), button(false)] {
                let input = RawInput {
                    events: vec![event],
                    ..screen.input()
                };
                let mut output = screen.ctx.run_ui(input, |ui| {
                    for (md, y) in texts.iter_mut().zip([0.0, 100.0]) {
                        hits.extend(md.show(ui, pos2(0.0, y), 500.0, &look));
                    }
                });
                output.shapes.clear();
            }
            hits
        };
        assert_eq!(click(pos2(10.0, 10.0)), ["#a"]);
        assert_eq!(click(pos2(10.0, 110.0)), ["#b"]);
    }

    #[test]
    fn centered_text_is_inside_the_measured_size() {
        let screen = Screen::new(false);
        for text in [
            "<p align=\"center\">Hello</p>",
            "<div align=\"center\">\n\n# Title\n\n</div>",
            "<p align=center>Hello</p>\n\nA line that is longer than the one above",
        ] {
            let mut md = Markdown::parse(text);
            let size = screen.show(&mut md, 500.0, 0.0, Vec::new()).0;
            for line in md.layout.as_ref().unwrap().lines.values().flatten() {
                let right = line.at.x + line.galley.size().x;
                // The width of bold text is an estimate.
                assert!(right <= size.x + 1.0, "{text}: {right} in {size}");
            }
        }
    }

    /// Baselines of the glyphs `c` on the screen, in pixels.
    fn baselines(screen: &Screen, text: &str, scale: f32, c: char) -> Vec<f32> {
        screen.ctx.set_pixels_per_point(scale);
        let mut md = Markdown::parse(text);
        let look = screen.look();
        let mut shapes = Vec::new();
        for _ in 0..2 {
            let output = screen.ctx.run_ui(screen.input(), |ui| {
                md.show(ui, pos2(3.3, 7.7), 500.0, &look);
            });
            shapes = output.shapes;
        }
        let mut found = Vec::new();
        for shape in shapes {
            if let egui::Shape::Text(text) = shape.shape {
                for row in &text.galley.rows {
                    let glyphs = row.glyphs.iter().filter(|g| g.chr == c);
                    found.extend(glyphs.map(|g| (text.pos.y + row.pos.y + g.pos.y) * scale));
                }
            }
        }
        found
    }

    #[test]
    fn numbers_are_on_the_baseline_of_their_items() {
        for page in [true, false] {
            let screen = Screen::new(page);
            for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
                let found = baselines(&screen, "1. 1H\n1. x\n1. x\n", scale, '1');
                assert_eq!(found.len(), 2);
                assert!((found[0] - found[1]).abs() < 0.1, "{scale}: {found:?}");
            }
        }
    }

    #[test]
    fn rules_in_hovers_are_close_to_the_text_below() {
        let mut md = Markdown::parse("a\n\n---\n\nb");
        Screen::new(false).show(&mut md, 500.0, 0.0, Vec::new());
        let spots = &md.layout.as_ref().unwrap().spots;
        assert_eq!(spots[1].y - spots[0].height, 8.0);
        assert_eq!(spots[2].y - spots[1].y - spots[1].height, 4.0);
    }

    #[test]
    fn size_follows_the_content() {
        let screen = Screen::new(false);
        let size = |text: &str, width: f32| {
            screen
                .show(&mut Markdown::parse(text), width, 0.0, Vec::new())
                .0
        };
        let short = size("word", 500.0);
        assert!(short.x > 20.0 && short.x < 50.0, "{short}");
        assert_eq!(short.y, 21.0);
        let text = "many words that need several lines ".repeat(10);
        let long = size(&text, 300.0);
        assert!(long.x <= 300.0 && long.x > 250.0 && long.y > 80.0, "{long}");
        // The box can be made as wide as the longest line without changing anything.
        assert_eq!(size(&text, long.x), long);
        assert_eq!(
            size(&"x".repeat(200), 300.0).y,
            21.0 * (size(&"x".repeat(200), 1e9).x / 300.0).ceil()
        );
        let code = size(&format!("```\n{}\n```", "word ".repeat(100)), 300.0);
        assert!(code.x <= 300.0 && code.y > 19.0 * 10.0, "{code}");
    }

    #[test]
    fn lines_are_as_wide_as_expected() {
        let screen = Screen::new(true);
        let text =
            "Text To Wrap, with **some Bold words**, `inline code` and [links](x), AVATAR Type. "
                .repeat(20);
        let mut md = Markdown::parse(&text);
        screen.show(&mut md, 400.0, 0.0, Vec::new());
        let layout = md.layout.as_ref().unwrap();
        let lines = &layout.lines[&0];
        assert_eq!(lines.len() as f32 * 22.0, layout.spots[0].height);
        for line in lines {
            let width = line.galley.size().x;
            assert!(
                width > 300.0 && width < 404.0 || std::ptr::eq(line, &lines[lines.len() - 1]),
                "{width}"
            );
        }
    }

    #[test]
    fn wide_tables_fit() {
        let screen = Screen::new(true);
        let cell = "some longer text to wrap";
        let mut md = Markdown::parse(&format!("|a|b|\n|-|-|\n|x|{}|\n", cell.repeat(20)));
        let size = screen.show(&mut md, 400.0, 0.0, Vec::new()).0;
        assert!(size.x <= 400.0 && size.y > 22.0 * 10.0, "{size}");
        let columns = &md.layout.as_ref().unwrap().columns;
        assert!(columns[0] < 40.0 && columns[1] > 300.0, "{columns:?}");
        // Words stay whole on pages, where the table can be scrolled, and break in hovers.
        let text =
            "|Setting|Default|Description|\n|-|-|-|\n|`editor.action.fontSize`|number|Controls it|";
        for page in [true, false] {
            let mut md = Markdown::parse(text);
            let screen = Screen::new(page);
            assert!(screen.show(&mut md, 200.0, 0.0, Vec::new()).0.x <= 200.0);
            let layout = md.layout.as_ref().unwrap();
            assert_eq!(layout.places[1].scrolls(), page);
            assert_eq!(layout.lines[&0].len() == 3, page);
            let wheel = Input::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(-60.0, 0.0),
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            };
            screen.show(
                &mut md,
                200.0,
                0.0,
                vec![Input::PointerMoved(pos2(20.0, 20.0))],
            );
            screen.show(&mut md, 200.0, 0.0, vec![wheel]);
            for _ in 0..20 {
                screen.show(&mut md, 200.0, 0.0, Vec::new());
            }
            assert_eq!(md.scroll_of(1) > 30.0, page);
        }
    }

    #[test]
    fn narrow_columns_keep_their_width() {
        assert_eq!(shrink(&[300.0, 50.0, 200.0], 250.0), [100.0, 50.0, 100.0]);
        assert_eq!(shrink(&[10.0, 10.0], 10.0), [5.0, 5.0]);
        assert!(shrink(&[], 10.0).is_empty());
    }

    #[test]
    fn only_what_is_in_view_is_kept() {
        let screen = Screen::new(true);
        let mut md = Markdown::parse(&"Some text\n\n".repeat(1000));
        let size = screen.show(&mut md, 700.0, 0.0, Vec::new()).0;
        let kept = |md: &Markdown| {
            md.layout
                .as_ref()
                .unwrap()
                .lines
                .keys()
                .copied()
                .collect::<Vec<_>>()
        };
        assert!(kept(&md).len() < 20 && kept(&md)[0] == 0);
        screen.show(&mut md, 700.0, size.y - 500.0, Vec::new());
        assert!(kept(&md).len() < 20 && kept(&md).last() == Some(&999));
    }

    #[test]
    fn code_gets_colors() {
        let screen = Screen::new(false);
        let mut md = Markdown::parse("```rust\nfn main() {}\n```");
        for _ in 0..200 {
            screen.show(&mut md, 700.0, 0.0, Vec::new());
        }
        let layout = md.layout.as_ref().unwrap();
        let row = &layout.lines[&0][0].galley.rows[0];
        let color = |i: usize| row.visuals.mesh.vertices[row.glyphs[i].first_vertex as usize].color;
        assert_ne!(color(0), color(3));
        assert!(layout.painters.is_empty());
        let mut md = Markdown::parse("> [!WARNING]\n> text");
        screen.show(&mut md, 700.0, 0.0, Vec::new());
        let row = &md.layout.as_ref().unwrap().lines[&0][0].galley.rows[0];
        let vertex = row.glyphs[0].first_vertex as usize;
        assert_eq!(
            row.visuals.mesh.vertices[vertex].color,
            screen.theme.warning
        );
    }

    #[test]
    fn nasty_input() {
        let nested_list: String = (0..1000)
            .map(|i| format!("{}- x\n", "  ".repeat(i)))
            .collect();
        let wide = format!(
            "|{}\n|{}\n{}",
            "a|".repeat(300),
            "-|".repeat(300),
            "|b|c|\n".repeat(200)
        );
        let inputs = [
            "```rust\nfn unclosed(".to_owned(),
            format!("{}deep", "> ".repeat(1000)),
            format!("{}deep", "- ".repeat(1000)),
            nested_list,
            wide,
            "*".repeat(5000),
            "[".repeat(5000),
            "![".repeat(2000),
            "<div>".repeat(3000) + "x",
            "<b>".repeat(3000) + "x" + &"</i>".repeat(3000),
            "<table><tr><td>".repeat(500) + "x",
            "<details><summary>".repeat(500) + "x",
            "<table><tr>\n\n|a|b|\n|-|-|\n|c|d|\n\n<tr><td>e<td>f<td>g</table>".to_owned(),
            format!(
                "<table>\n<tr><td>1</td><td>2</td><td>3</td></tr>\n{}\n\n|a|\n|-|\n|b|\n\n</table>",
                "<b>".repeat(520)
            ),
            "a <svg>".to_owned() + &"b ".repeat(LONG) + "</svg>",
            "<table>\n\n- a\n\n---\n\n```\nb\n```\n\n<tr><td>c</table>".to_owned(),
            "http://a)))".repeat(20_000),
            "<ul><li>".repeat(1000) + "x",
            "</p></div></td></tr></table></li>x".to_owned(),
            "<a <b \"' <img alt=\"".to_owned(),
            "<div\n<a href=\"x\n\n<!-- <script> <svg>".to_owned(),
            "a\0b\u{1}\u{7f}\u{fe0f}\u{200d}\r\nc".to_owned(),
            "# \n\n- \n\n> \n\n1. \n\n||\n|-|\n\n```\n```".to_owned(),
            "&#0; &#xD800; &#99999999999; &unknown; &;".to_owned(),
            "\u{1f600}\u{1f468}\u{200d}\u{1f469} \u{202e}rtl \u{5d0}\u{301}\u{301} 漢字かな"
                .repeat(100),
            "é".repeat(3000),
            "99999999999999999999. a\n\n999999999. b\n1. c".to_owned(),
        ];
        for (i, input) in inputs.iter().enumerate() {
            let screen = Screen::new(i % 2 == 0);
            let mut md = Markdown::parse(input);
            for width in [500.0, 30.0, 0.0, -5.0, f32::INFINITY, f32::NAN] {
                let size = screen.show(&mut md, width, 0.0, Vec::new()).0;
                assert!(size.is_finite(), "{i}: {size}");
                screen.show(&mut md, width, size.y - 100.0, Vec::new());
            }
        }
        for empty in [
            "",
            " \n\t\n  ",
            "\u{a0}",
            "<!-- x -->",
            "<p></p>",
            "```\n\n```",
        ] {
            assert!(Markdown::parse(empty).is_empty(), "{empty:?}");
        }
        let big = "ä".repeat(MAX_INPUT);
        assert!(Markdown::parse(&big).text.len() <= MAX_INPUT);
    }

    #[test]
    fn odd_documents_do_not_freeze() {
        let odd = [
            "http://".repeat(150_000),
            format!("```ini\n{}\n```", " ".repeat(1_900)),
            format!("```scss\na {}\n```", "a:".repeat(900)),
        ];
        for text in odd {
            let screen = Screen::new(true);
            let started = Instant::now();
            let mut md = Markdown::parse(&text);
            screen.show(&mut md, 700.0, 0.0, Vec::new());
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "{}",
                &text[..20]
            );
        }
        // An address that is too long is no link, and what follows it still is one.
        let long = format!("http://{} http://a.b", "x/http://".repeat(400));
        assert_eq!(find_address(&long), Some(long.len() - 10..long.len()));
    }
}
