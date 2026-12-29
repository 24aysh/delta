//! The suggestion popup: what it offers, how that is ranked, and what accepting does.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{
    Align2, Area, Color32, Context, Id, Key, Order, Pos2, Rect, Sense, Ui, WidgetType, pos2, vec2,
};
use ropey::Rope;
use serde_json::Value;

use super::document::{Document, View};
use super::draw::{self, Text};
use super::markdown::{Look, Markdown};
use super::theme::Theme;
use super::{codicon, fonts};
use crate::core::buffer::Buffer;
use crate::core::editing::is_word;
use crate::core::fuzzy::fuzzy;
use crate::core::snippet::{self, Replace};
use crate::lsp::{CompletionItem, Kind};

const ROWS: usize = 12;
const WIDTH: f32 = 430.0;
const DOCS: egui::Vec2 = vec2(400.0, 260.0);
/// How long the popup waits for a language server before it shows what is there.
const PATIENCE: Duration = Duration::from_millis(350);

/// The text that a server was asked about, which the positions in its answer refer to.
#[derive(Debug)]
pub struct Asked {
    pub server: u64,
    pub rope: Rope,
    pub version: u64,
}

/// Where an item comes from, best first.
#[derive(Clone, Debug)]
pub enum Source {
    /// One of the values that a snippet offers for its current stop.
    Choice,
    Server(Rc<Asked>, Box<CompletionItem>),
    Snippet(Arc<str>),
    Keyword,
    Word,
}

impl Source {
    fn order(&self) -> u8 {
        match self {
            Self::Choice => 0,
            Self::Server(..) => 1,
            Self::Snippet(_) => 2,
            Self::Keyword => 3,
            Self::Word => 4,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub label: String,
    /// Shown dimmed behind the label.
    pub detail: String,
    pub kind: Kind,
    /// What is compared with the typed text, when that is not the label.
    pub filter: Option<String>,
    /// Orders items that match equally well.
    pub sort: Option<String>,
    /// What it replaces around the cursor, counted from where the popup opened.
    pub replace: Replace,
    pub source: Source,
    /// Markdown.
    pub docs: Option<String>,
    pub deprecated: bool,
    pub preselect: bool,
}

impl Item {
    pub fn new(label: impl Into<String>, kind: Kind, replace: Replace, source: Source) -> Self {
        Self {
            label: label.into(),
            detail: String::new(),
            kind,
            filter: None,
            sort: None,
            replace,
            source,
            docs: None,
            deprecated: false,
            preselect: false,
        }
    }

    fn matched(&self) -> &str {
        self.filter.as_deref().unwrap_or(&self.label)
    }
}

/// An item of a language server that was just inserted; more may have to be done for it.
pub struct Accepted {
    pub asked: Rc<Asked>,
    pub item: Box<CompletionItem>,
}

pub struct Suggest {
    /// Tells answers to an earlier popup apart.
    pub id: u64,
    items: Vec<Item>,
    /// Items that match what was typed, best first.
    shown: Vec<usize>,
    selected: usize,
    scroll: f32,
    /// The user moved the selection, so new items must not change it.
    moved: bool,
    /// Where the word being completed starts, and how long it was when the popup opened.
    start: usize,
    prefix: usize,
    /// The word as it is now.
    word: String,
    /// The user asked for the popup, so it stays while no letter has been typed.
    pub explicit: bool,
    /// Nothing is shown before this time, unless all servers have answered.
    hold: Option<Instant>,
    /// Servers that have more to offer once more has been typed.
    pub incomplete: Vec<u64>,
    version: u64,
    docs: Option<(usize, Markdown)>,
    docs_scroll: f32,
    /// Item whose missing details have been asked for, and since when it is selected.
    pub resolving: Option<usize>,
    selected_at: Instant,
}

impl Suggest {
    /// A popup for the word between `start` and `head`.
    pub fn new(id: u64, buffer: &Buffer, start: usize, head: usize, explicit: bool) -> Self {
        Self {
            id,
            items: Vec::new(),
            shown: Vec::new(),
            selected: 0,
            scroll: 0.0,
            moved: false,
            start,
            prefix: head - start,
            word: String::new(),
            explicit,
            hold: None,
            incomplete: Vec::new(),
            version: buffer.version(),
            docs: None,
            docs_scroll: 0.0,
            resolving: None,
            selected_at: Instant::now(),
        }
    }

    /// Waits a moment for language servers instead of showing a list that changes right away.
    pub fn wait(&mut self) {
        self.hold = Some(Instant::now() + PATIENCE);
    }

    pub fn stop_waiting(&mut self) {
        self.hold = None;
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Chars that were typed since the popup opened, or a negative number of deleted ones.
    pub fn typed(&self, head: usize) -> isize {
        head as isize - (self.start + self.prefix) as isize
    }

    /// Length of the word before the cursor when the popup opened.
    pub fn prefix(&self) -> usize {
        self.prefix
    }

    pub fn is_visible(&self) -> bool {
        !self.shown.is_empty() && self.hold.is_none_or(|t| t <= Instant::now())
    }

    /// Whether accepting the selected item would leave the text as it is.
    pub fn changes_nothing(&self) -> bool {
        self.current().is_some_and(|item| match &item.source {
            Source::Server(_, inner) => {
                inner.text == self.word && inner.additional.is_empty() && inner.raw.is_none()
            }
            Source::Snippet(_) => false,
            _ => item.label == self.word,
        })
    }

    /// Adds items, or replaces the earlier ones of a server.
    pub fn add(&mut self, server: Option<u64>, items: Vec<Item>, buffer: &Buffer, head: usize) {
        let selected = self
            .current()
            .map(|i| i.label.clone())
            .filter(|_| self.moved);
        if let Some(server) = server {
            self.items.retain(
                |i| !matches!(i.source, Source::Server(ref asked, _) if asked.server == server),
            );
            if !items.is_empty() {
                // The server knows better which words make sense here.
                self.items
                    .retain(|i| !matches!(i.source, Source::Word | Source::Keyword));
            }
        }
        self.items.extend(items);
        self.docs = None;
        self.resolving = None;
        self.filter(buffer, head);
        if let Some(label) = selected
            && let Some(i) = self
                .shown
                .iter()
                .position(|i| self.items[*i].label == label)
        {
            self.selected = i;
            self.moved = true;
        }
    }

    /// Follows typing and deleting. Returns false when the cursor has left the word.
    pub fn follow(&mut self, buffer: &Buffer, head: usize) -> bool {
        if self.version == buffer.version() {
            return head == self.start + self.prefix;
        }
        let Some(deltas) = buffer.deltas_since(self.version) else {
            return false;
        };
        self.start = deltas.fold(self.start, |at, delta| delta.map(at));
        self.version = buffer.version();
        if head < self.start || head - self.start > 200 {
            return false;
        }
        let mut word = buffer.rope().slice(self.start..head).chars().peekable();
        if (word.peek().is_none() && !self.explicit) || !word.all(is_word) {
            return false;
        }
        self.filter(buffer, head);
        !self.shown.is_empty() || self.hold.is_some()
    }

    fn filter(&mut self, buffer: &Buffer, head: usize) {
        self.version = buffer.version();
        self.word = buffer.slice(self.start.min(head)..head);
        let opened = self.start + self.prefix;
        // Nearly all items replace the same text, so what was typed is cut out only once.
        let mut typed: Option<(usize, Typed)> = None;
        let mut hits: Vec<(u32, usize)> = Vec::new();
        for (i, item) in self.items.iter().enumerate() {
            let from = opened.saturating_sub(item.replace.before);
            let typed = match &typed {
                Some((at, typed)) if *at == from => typed,
                _ => {
                    &typed
                        .insert((from, Typed::new(&buffer.slice(from.min(head)..head))))
                        .1
                }
            };
            let useless = matches!(item.source, Source::Word | Source::Keyword)
                && item.label.chars().eq(typed.chars.iter().copied());
            if let Some(rank) = typed.rank(item.matched()).filter(|_| !useless) {
                hits.push((rank, i));
            }
        }
        let key = |i: usize| {
            let item = &self.items[i];
            let sort = item.sort.as_deref().unwrap_or(&item.label);
            (item.source.order(), sort, item.label.as_str())
        };
        hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| key(a.1).cmp(&key(b.1))));
        let best = hits.first().map(|h| h.0);
        self.selected = hits
            .iter()
            .take_while(|h| Some(h.0) == best)
            .position(|h| self.items[h.1].preselect)
            .unwrap_or(0);
        self.shown = hits.into_iter().map(|(_, i)| i).collect();
        self.scroll = 0.0;
        self.moved = false;
        self.selected_at = Instant::now();
    }

    fn current(&self) -> Option<&Item> {
        self.items.get(*self.shown.get(self.selected)?)
    }

    fn select(&mut self, index: usize) {
        if self.selected != index {
            self.selected = index;
            self.docs_scroll = 0.0;
            self.selected_at = Instant::now();
        }
        self.moved = true;
    }

    /// Handles a key. Returns false if the popup has no use for it.
    pub fn key(&mut self, key: Key) -> bool {
        if !self.is_visible() {
            return false;
        }
        let last = self.shown.len() - 1;
        let to = match key {
            Key::ArrowDown => (self.selected + 1) % (last + 1),
            Key::ArrowUp => self.selected.checked_sub(1).unwrap_or(last),
            Key::PageDown => (self.selected + ROWS).min(last),
            Key::PageUp => self.selected.saturating_sub(ROWS),
            _ => return false,
        };
        self.select(to);
        true
    }

    /// The selected item of a server that has more to tell about it, once the selection rests.
    pub fn next_to_resolve(&mut self, ctx: &Context) -> Option<(u64, usize, Box<Value>)> {
        const REST: Duration = Duration::from_millis(60);
        let index = *self
            .shown
            .get(self.selected)
            .filter(|_| self.is_visible())?;
        let Source::Server(server, inner) = &self.items[index].source else {
            return None;
        };
        let raw = inner
            .raw
            .as_ref()
            .filter(|_| self.resolving != Some(index))?;
        if let Some(rest) = REST.checked_sub(self.selected_at.elapsed()) {
            ctx.request_repaint_after(rest);
            return None;
        }
        let request = (server.server, index, raw.clone());
        self.resolving = Some(index);
        Some(request)
    }

    /// Fills in what a server had left out at first.
    pub fn resolved(&mut self, index: usize, full: CompletionItem) {
        let Some(item) = self.items.get_mut(index) else {
            return;
        };
        if !full.detail.is_empty() {
            item.detail = full.detail;
        }
        if full.documentation.is_some() {
            item.docs = full.documentation;
        }
        if let Source::Server(_, inner) = &mut item.source {
            inner.raw = None;
            inner.additional = full.additional;
            inner.command = full.command.or(inner.command.take());
        }
        if self.docs.as_ref().is_some_and(|(i, _)| *i == index) {
            self.docs = None;
        }
    }
}

/// Inserts the selected item at every cursor.
pub fn accept(
    doc: &mut Document,
    view: &mut View,
    variable: &dyn Fn(&str) -> Option<String>,
) -> Option<Accepted> {
    let mut suggest = view.suggest.take()?;
    let index = *suggest.shown.get(suggest.selected)?;
    let item = suggest.items.swap_remove(index);
    let typed = suggest.typed(view.cursors.primary().head);
    let replace = Replace {
        before: item.replace.before.saturating_add_signed(typed),
        after: item.replace.after,
    };
    let (body, choice): (Arc<str>, bool) = match &item.source {
        Source::Snippet(body) => (body.clone(), false),
        Source::Server(_, item) if item.snippet => (item.text.as_str().into(), false),
        Source::Server(_, item) => (snippet::escape(&item.text).into(), false),
        Source::Choice => (snippet::escape(&item.label).into(), true),
        Source::Keyword | Source::Word => (snippet::escape(&item.label).into(), false),
    };
    let unit = doc.indent.unit();
    let session = snippet::insert(
        &mut doc.buffer,
        &mut view.cursors,
        &body,
        replace,
        &unit,
        variable,
    );
    if session.is_some() {
        view.snippet = session;
    }
    if choice && let Some(session) = &mut view.snippet {
        // A choice is final, so the cursor goes on to the next stop.
        if !session.step(true, &mut doc.buffer, &mut view.cursors) {
            view.snippet = None;
        }
    }
    match item.source {
        Source::Server(asked, item) => Some(Accepted { asked, item }),
        _ => None,
    }
}

/// What was typed so far, prepared for many comparisons.
struct Typed {
    chars: Vec<char>,
    lower: Vec<char>,
}

fn lower(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

impl Typed {
    fn new(text: &str) -> Self {
        Self {
            chars: text.chars().collect(),
            lower: text.chars().map(lower).collect(),
        }
    }

    /// How well a name matches: lower is better, `None` if it does not match.
    /// Matches may begin at any part of a name, so "gu" finds "getUser" but "et" does not.
    fn rank(&self, name: &str) -> Option<u32> {
        let Some(first) = self.lower.first() else {
            return Some(0);
        };
        let mut chars = name.chars();
        if self
            .lower
            .iter()
            .all(|c| chars.next().map(lower) == Some(*c))
        {
            let whole = chars.next().is_none();
            let same_case = name.chars().zip(&self.chars).all(|(a, b)| a == *b);
            return Some(match (whole, same_case) {
                (true, true) => 0,
                (true, false) | (false, true) => 1,
                (false, false) => 2,
            });
        }
        let mut before = None;
        let mut rest = name.chars();
        loop {
            let at = rest.clone();
            let c = rest.next()?;
            if lower(c) == *first && starts_part(before, c) {
                // The first part whose rest contains everything is as good as any later one.
                return self.gaps(at).map(|gaps| 3 + gaps);
            }
            before = Some(c);
        }
    }

    /// Number of interruptions when the typed chars are looked up one after the other.
    fn gaps(&self, mut name: std::str::Chars<'_>) -> Option<u32> {
        let mut gaps = 0;
        for wanted in &self.lower {
            let mut skipped = false;
            while name.next().map(lower)? != *wanted {
                skipped = true;
            }
            gaps += u32::from(skipped);
        }
        Some(gaps)
    }
}

/// Whether a new part of a name starts at `c`, as in `snake_case`, `camelCase` or `a.b`.
fn starts_part(before: Option<char>, c: char) -> bool {
    match before {
        None => true,
        Some(b) if !b.is_alphanumeric() => true,
        Some(b) => c.is_uppercase() && !b.is_uppercase(),
    }
}

pub fn symbol(kind: Kind, theme: &Theme) -> (char, Color32) {
    let [orange, blue, purple] = if theme.dark {
        [[0xEE, 0x9D, 0x28], [0x75, 0xBE, 0xFF], [0xB1, 0x80, 0xD7]]
    } else {
        [[0xD6, 0x7E, 0x00], [0x00, 0x7A, 0xCC], [0x65, 0x2D, 0x90]]
    }
    .map(|[r, g, b]| Color32::from_rgb(r, g, b));
    match kind {
        Kind::Method | Kind::Function | Kind::Constructor => (codicon::SYMBOL_METHOD, purple),
        Kind::Field => (codicon::SYMBOL_FIELD, blue),
        Kind::Variable => (codicon::SYMBOL_VARIABLE, blue),
        Kind::Class => (codicon::SYMBOL_CLASS, orange),
        Kind::Interface => (codicon::SYMBOL_INTERFACE, blue),
        Kind::Enum | Kind::Value => (codicon::SYMBOL_ENUM, orange),
        Kind::EnumMember => (codicon::SYMBOL_ENUM_MEMBER, blue),
        Kind::Event => (codicon::SYMBOL_EVENT, orange),
        Kind::Text | Kind::String | Kind::Key => (codicon::SYMBOL_STRING, theme.icon),
        Kind::Module | Kind::Namespace | Kind::Package | Kind::Object => {
            (codicon::SYMBOL_NAMESPACE, theme.icon)
        }
        Kind::Property => (codicon::SYMBOL_PROPERTY, theme.icon),
        Kind::Unit => (codicon::SYMBOL_RULER, theme.icon),
        Kind::Keyword => (codicon::SYMBOL_KEYWORD, theme.icon),
        Kind::Snippet => (codicon::SYMBOL_SNIPPET, theme.icon),
        Kind::Color => (codicon::SYMBOL_COLOR, theme.icon),
        Kind::File => (codicon::SYMBOL_FILE, theme.icon),
        Kind::Folder => (codicon::FOLDER, theme.icon),
        Kind::Reference => (codicon::REFERENCES, theme.icon),
        Kind::Constant => (codicon::SYMBOL_CONSTANT, theme.icon),
        Kind::Struct => (codicon::SYMBOL_STRUCTURE, theme.icon),
        Kind::Operator => (codicon::SYMBOL_OPERATOR, theme.icon),
        Kind::TypeParameter => (codicon::SYMBOL_PARAMETER, theme.icon),
        Kind::Number => (codicon::SYMBOL_NUMERIC, theme.icon),
        Kind::Boolean => (codicon::SYMBOL_BOOLEAN, theme.icon),
        Kind::Array => (codicon::SYMBOL_ARRAY, theme.icon),
        Kind::Null => (codicon::SYMBOL_MISC, theme.icon),
    }
}

/// Where and how the popup is painted.
pub struct Place<'a> {
    pub id: Id,
    /// Top left corner of the cursor.
    pub caret: Pos2,
    pub cell: f32,
    pub line_height: f32,
    pub font_size: f32,
    pub theme: &'a Theme,
}

/// Paints the popup. Returns true when an item was clicked, which is then the selected one.
pub fn show(ui: &Ui, suggest: &mut Suggest, place: &Place<'_>) -> bool {
    if let Some(wait) = suggest
        .hold
        .and_then(|t| t.checked_duration_since(Instant::now()))
    {
        ui.ctx().request_repaint_after(wait);
        return false;
    }
    if suggest.shown.is_empty() {
        return false;
    }
    let Place {
        id,
        caret,
        cell,
        line_height,
        font_size,
        theme,
    } = *place;
    let row_height = (font_size * 1.45).round().max(18.0);
    let rows = suggest.shown.len().min(ROWS);
    let size = vec2(WIDTH, rows as f32 * row_height + 2.0);
    let screen = ui.ctx().content_rect();
    let below = caret.y + line_height;
    let y = if below + size.y > screen.bottom() {
        caret.y - size.y
    } else {
        below
    };
    let x = caret.x - suggest.word.chars().count() as f32 * cell - 26.0;
    let x = x.min(screen.right() - size.x).max(screen.left());
    let rect = Rect::from_min_size(pos2(x, y), size);

    let mut clicked = None;
    Area::new(id.with("suggest"))
        .order(Order::Foreground)
        .fixed_pos(rect.min)
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            ui.allocate_exact_size(size, Sense::hover());
            draw::floating_box(ui.painter(), rect, 3, theme.suggest_bg, theme);
            let list = draw::List {
                id: id.with("suggest-list"),
                row_height,
                len: suggest.shown.len(),
            };
            let Suggest {
                items,
                shown,
                selected,
                word,
                ..
            } = &*suggest;
            let selected = *selected;
            let reveal = Some(selected).filter(|_| draw::wheel(ui, rect).y == 0.0);
            let font = fonts::editor(font_size);
            let mut scroll = suggest.scroll;
            list.show(
                ui,
                rect.shrink(1.0),
                &mut scroll,
                reveal,
                theme,
                |ui, i, row| {
                    let Some(item) = shown.get(i).and_then(|i| items.get(*i)) else {
                        return;
                    };
                    let response = ui.interact(row, id.with(("suggestion", i)), Sense::click());
                    draw::name(&response, WidgetType::Button, &item.label);
                    if i == selected {
                        draw::row(ui.painter(), row, theme.suggest_selected);
                    } else if response.hovered() {
                        draw::row(ui.painter(), row, theme.list_hover);
                    }
                    let (glyph, color) = symbol(item.kind, theme);
                    draw::icon(
                        ui.painter(),
                        pos2(row.left() + 13.0, row.center().y),
                        glyph,
                        15.0,
                        color,
                    );
                    let fg = if i == selected {
                        theme.list_active_fg
                    } else {
                        theme.editor_fg
                    };
                    let positions = fuzzy(word, &item.label)
                        .map(|m| m.positions)
                        .unwrap_or_default();
                    let normal = Text::new(fg).strike(item.deprecated);
                    let mut job =
                        draw::highlighted(&item.label, &positions, normal, theme.list_highlight);
                    for section in &mut job.sections {
                        section.format.font_id = font.clone();
                    }
                    let area = Rect::from_min_max(pos2(row.left() + 26.0, row.top()), row.max);
                    let area = area.with_max_x(area.right() - 12.0);
                    draw::truncate(&mut job, area.width());
                    fonts::note_text(&job.text);
                    let galley = ui.painter().layout_job(job);
                    let used =
                        draw::paint_galley(ui.painter(), area, Align2::LEFT_CENTER, galley, fg);
                    let rest = area.with_min_x(used.right() + 16.0);
                    if !item.detail.is_empty() && rest.width() > 40.0 {
                        let dim = Text::new(fg.gamma_multiply(0.65)).size(12.0);
                        dim.right(ui.painter(), rest, &item.detail);
                    }
                    if response.clicked() {
                        clicked = Some(i);
                    }
                },
            );
            suggest.scroll = scroll;
        });
    if let Some(i) = clicked {
        suggest.select(i);
        return true;
    }
    show_docs(ui, suggest, rect, place);
    false
}

/// The documentation of the selected item, next to the list.
fn show_docs(ui: &Ui, suggest: &mut Suggest, list: Rect, place: &Place<'_>) {
    let theme = place.theme;
    let Some(&index) = suggest.shown.get(suggest.selected) else {
        return;
    };
    let item = &suggest.items[index];
    let Some(text) = item.docs.as_deref().filter(|d| !d.trim().is_empty()) else {
        return;
    };
    if suggest.docs.as_ref().is_none_or(|(i, _)| *i != index) {
        suggest.docs = Some((index, Markdown::parse(text)));
    }
    let Some((_, docs)) = &mut suggest.docs else {
        return;
    };
    let screen = ui.ctx().content_rect();
    let right = screen.right() - list.right();
    let left = list.left() - screen.left();
    if right.max(left) < 180.0 {
        return;
    }
    let look = Look {
        theme,
        size: draw::UI_SIZE,
        code_size: (place.font_size - 1.0).max(10.0),
        page: false,
    };
    let width = DOCS.x.min(right.max(left) - 4.0);
    let needed = docs.measure(ui, width - 20.0, &look);
    let size = vec2((needed.x + 20.0).min(width), (needed.y + 12.0).min(DOCS.y));
    let x = if right >= size.x + 4.0 {
        list.right() + 2.0
    } else {
        list.left() - size.x - 2.0
    };
    let y = list.top().min(screen.bottom() - size.y).max(screen.top());
    let rect = Rect::from_min_size(pos2(x, y), size);
    let scroll = &mut suggest.docs_scroll;
    Area::new(place.id.with("suggest-docs"))
        .order(Order::Foreground)
        .fixed_pos(rect.min)
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            ui.allocate_exact_size(size, Sense::hover());
            draw::floating_box(ui.painter(), rect, 3, theme.hover_bg, theme);
            *scroll -= draw::wheel(ui, rect).y;
            *scroll = scroll.clamp(0.0, (needed.y + 12.0 - size.y).max(0.0));
            draw::region(ui, rect.shrink(1.0), "docs", |ui| {
                docs.show(
                    ui,
                    rect.min + vec2(10.0, 6.0 - *scroll),
                    width - 20.0,
                    &look,
                );
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::buffer::{Edit, EditKind, Selection};

    fn word(label: &str) -> Item {
        Item::new(
            label,
            Kind::Text,
            Replace {
                before: 2,
                after: 0,
            },
            Source::Word,
        )
    }

    fn labels(suggest: &Suggest) -> Vec<&str> {
        suggest
            .shown
            .iter()
            .map(|i| suggest.items[*i].label.as_str())
            .collect()
    }

    fn type_text(buffer: &mut Buffer, at: usize, text: &str) -> usize {
        let caret = [Selection::caret(at)];
        buffer.apply(&[Edit::new(at..at, text)], &caret, &caret, EditKind::Type);
        at + text.chars().count()
    }

    #[test]
    fn better_matches_come_first() {
        let rank = |typed: &str, name: &str| Typed::new(typed).rank(name);
        assert_eq!(rank("", "anything"), Some(0));
        let order = ["get", "Get", "getUser", "GetUser", "my_get", "goEasyThere"];
        let ranks: Vec<u32> = order.iter().map(|n| rank("get", n).unwrap()).collect();
        assert!(ranks.is_sorted(), "{ranks:?}");
        assert!(rank("gu", "getUser").is_some() && rank("gu", "get_user").is_some());
        // In the middle of a word it is not what the user means.
        assert_eq!(rank("et", "get"), None);
        assert_eq!(rank("getx", "get"), None);
    }

    #[test]
    fn typing_narrows_the_list_and_leaving_the_word_closes_it() {
        let mut buffer = Buffer::from_text("  ma");
        let mut suggest = Suggest::new(1, &buffer, 2, 4, false);
        suggest.add(
            None,
            vec![word("match"), word("main"), word("make_it"), word("ma")],
            &buffer,
            4,
        );
        // The typed word itself is no suggestion.
        assert_eq!(labels(&suggest), ["main", "make_it", "match"]);
        let head = type_text(&mut buffer, 4, "k");
        assert!(suggest.follow(&buffer, head));
        assert_eq!(labels(&suggest), ["make_it"]);
        let head = type_text(&mut buffer, head, " ");
        assert!(!suggest.follow(&buffer, head));
    }

    #[test]
    fn a_server_replaces_words_but_not_snippets() {
        let buffer = Buffer::from_text("fo");
        let mut suggest = Suggest::new(1, &buffer, 0, 2, false);
        let replace = Replace {
            before: 2,
            after: 0,
        };
        let snippet = Item::new("for", Kind::Snippet, replace, Source::Snippet("for".into()));
        suggest.add(None, vec![word("foo"), snippet], &buffer, 2);
        assert_eq!(labels(&suggest), ["for", "foo"]);
        let from_server = |label: &str, sort: &str| {
            let inner = CompletionItem {
                label: label.to_owned(),
                detail: String::new(),
                kind: Kind::Function,
                sort: None,
                filter: None,
                text: label.to_owned(),
                snippet: false,
                span: None,
                additional: Vec::new(),
                documentation: None,
                deprecated: false,
                preselect: false,
                command: None,
                raw: None,
            };
            let asked = Asked {
                server: 7,
                rope: buffer.rope().clone(),
                version: buffer.version(),
            };
            let source = Source::Server(Rc::new(asked), Box::new(inner));
            let mut item = Item::new(label, Kind::Function, replace, source);
            item.sort = Some(sort.to_owned());
            item
        };
        suggest.add(
            Some(7),
            vec![from_server("fold", "b"), from_server("fork", "a")],
            &buffer,
            2,
        );
        assert_eq!(labels(&suggest), ["fork", "fold", "for"]);
        // A second answer replaces the first one.
        suggest.add(Some(7), vec![from_server("foreign", "a")], &buffer, 2);
        assert_eq!(labels(&suggest), ["foreign", "for"]);
    }

    #[test]
    fn edits_at_other_cursors_do_not_confuse_it() {
        let mut buffer = Buffer::from_text("ma\nma");
        let mut suggest = Suggest::new(1, &buffer, 3, 5, false);
        suggest.add(None, vec![word("main"), word("many")], &buffer, 5);
        let carets = [Selection::caret(2), Selection::caret(5)];
        let edits = [Edit::new(2..2, "n"), Edit::new(5..5, "n")];
        buffer.apply(&edits, &carets, &carets, EditKind::Type);
        assert!(suggest.follow(&buffer, 7));
        assert_eq!(
            (labels(&suggest), suggest.word.as_str()),
            (vec!["many", "main"], "man")
        );
    }
}
