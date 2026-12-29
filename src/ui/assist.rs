//! What language servers are good for: completions, hovers, going to places, renaming and fixes.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use egui::{Rect, Ui, pos2};
use ropey::Rope;
use serde_json::Value;

use super::app::{Action, App, Message};
use super::commands::Cmd;
use super::document::{Content, DocId, Document, Reveal};
use super::hover::{Call, Hover, HoverClick};
use super::menu::{Menu, item};
use super::problems::Problem;
use super::quick::{Found, Quick};
use super::snippets::Trigger;
use super::suggest::{Accepted, Asked, Item, Source};
use crate::core::buffer::{Buffer, Delta, Edit, Selection};
use crate::core::editing::{short_word_at, word_at};
use crate::core::files::{self, Contents};
use crate::core::snippet::Replace;
use crate::lsp::{
    Change, CodeAction, CompletionItem, Completions, Encoding, Location, Reply, Request, Span,
    TextEdit,
};

/// How long the pointer rests on a word before something is shown about it.
const REST: f32 = 0.3;

/// Why something was asked, which tells what to do with the answer.
pub enum Ask {
    /// `typed` chars had been typed since the popup opened.
    Completion {
        popup: u64,
        typed: isize,
        asked: Rc<Asked>,
    },
    Resolve {
        popup: u64,
        index: usize,
    },
    /// The rest of a suggestion that is in the text already.
    Finish {
        doc: DocId,
        asked: Rc<Asked>,
    },
    Hover {
        doc: DocId,
        version: u64,
        start: usize,
    },
    Call {
        doc: DocId,
        tab: u64,
        seen: (usize, u64),
    },
    Link {
        doc: DocId,
        version: u64,
        range: Range<usize>,
    },
    /// A place to go to; `other` is tried if the cursor is there already.
    Goto {
        what: &'static str,
        from: Option<(PathBuf, usize)>,
        aside: bool,
    },
    References,
    Symbols {
        path: PathBuf,
    },
    WorkspaceSymbols {
        query: String,
    },
    /// Edits that are wrong once a document has changed.
    Changes {
        versions: Vec<(DocId, u64)>,
    },
    /// `save` is when the user wanted to save the file, which waits for this.
    Format {
        doc: DocId,
        version: u64,
        save: Option<Instant>,
    },
    Actions {
        id: u64,
    },
    Problems {
        server: u64,
        doc: DocId,
        path: PathBuf,
    },
    /// The server sends the edits of a command before it answers.
    Command {
        versions: Vec<(DocId, u64)>,
    },
}

/// A word that leads somewhere, underlined while Ctrl is held.
pub struct Link {
    pub doc: DocId,
    version: u64,
    pub range: Range<usize>,
    places: Vec<Location>,
    encoding: Encoding,
}

/// Where a popup about the text from `start` to `end` points to: the start of what is visible of
/// it. The first letters can be scrolled out of view.
fn shown_part(text: Rect, start: Rect, end: Rect) -> Option<Rect> {
    let one_row = start.top() == end.top();
    let gone = end.bottom() < text.top()
        || start.top() > text.bottom()
        || (one_row && (end.left() <= text.left() || start.left() > text.right()));
    let corner = pos2(
        start.left().clamp(text.left(), text.right()),
        start.top().max(text.top()),
    );
    (!gone).then(|| Rect::from_min_size(corner, start.size()))
}

/// Said instead of changing the wrong place.
const TEXT_CHANGED: &str = "The text has changed in the meantime, so nothing was done.";

/// Fixes that are still being collected from the servers.
pub struct PendingActions {
    id: u64,
    waiting: usize,
    found: Vec<(u64, CodeAction)>,
    versions: Vec<(DocId, u64)>,
}

/// Turns the answer of a server into items for the popup.
fn completion_items(
    list: Vec<CompletionItem>,
    asked: &Rc<Asked>,
    encoding: Encoding,
    typed: isize,
    prefix: usize,
    head: usize,
) -> Vec<Item> {
    // Nearly all of them replace the same text.
    let mut last: Option<(Span, Replace)> = None;
    let mut replace = |span: Option<Span>| {
        let Some(span) = span else {
            return Replace {
                before: prefix,
                after: 0,
            };
        };
        if let Some((_, known)) = last.filter(|(s, _)| *s == span) {
            return known;
        }
        let range = encoding.range(&asked.rope, span);
        let before = head
            .saturating_sub(range.start)
            .saturating_add_signed(-typed);
        let found = Replace {
            before,
            after: range.end.saturating_sub(head),
        };
        last = Some((span, found));
        found
    };
    list.into_iter()
        .map(|mut inner| {
            let mut item = Item::new(
                std::mem::take(&mut inner.label),
                inner.kind,
                replace(inner.span),
                Source::Choice,
            );
            item.detail = std::mem::take(&mut inner.detail);
            item.filter = inner.filter.take();
            item.sort = inner.sort.take();
            item.docs = inner.documentation.take();
            item.deprecated = inner.deprecated;
            item.preselect = inner.preselect;
            item.source = Source::Server(Rc::clone(asked), Box::new(inner));
            item
        })
        .collect()
}

/// Edits for a text as it was, moved to where they belong now.
fn moved_edits(
    buffer: &Buffer,
    asked: &Asked,
    encoding: Encoding,
    edits: &[TextEdit],
) -> Option<Vec<Edit>> {
    let deltas: Vec<Delta> = buffer.deltas_since(asked.version)?.copied().collect();
    let now = |at: usize| deltas.iter().fold(at, |at, d| d.map(at));
    let moved = edits.iter().map(|edit| {
        let range = encoding.range(&asked.rope, edit.span);
        let start = now(range.start);
        Edit::new(
            start..now(range.end).max(start),
            edit.text.replace("\r\n", "\n"),
        )
    });
    let moved: Vec<Edit> = moved.collect();
    are_apart(&moved).then_some(moved)
}

/// Whether no two edits change the same text. Servers must not send such, but some do.
fn are_apart(edits: &[Edit]) -> bool {
    edits
        .windows(2)
        .all(|pair| pair[0].range.end <= pair[1].range.start)
}

/// Fails if two of them change the same text.
fn plain_edits(rope: &Rope, encoding: Encoding, edits: &[TextEdit]) -> anyhow::Result<Vec<Edit>> {
    let convert =
        |e: &TextEdit| Edit::new(encoding.range(rope, e.span), e.text.replace("\r\n", "\n"));
    let edits: Vec<Edit> = edits.iter().map(convert).collect();
    anyhow::ensure!(
        are_apart(&edits),
        "the language server sent changes that contradict each other, so they were not made"
    );
    Ok(edits)
}

/// Places in files, with the line of text at each. Reads files that are not open.
fn describe(places: &[Location], encoding: Encoding, open: &[(PathBuf, Rope)]) -> Vec<Found> {
    const MAX: usize = 2000;
    let mut out: Vec<Found> = Vec::new();
    let mut current: Option<(PathBuf, Rope)> = None;
    for place in places.iter().take(MAX) {
        if current.as_ref().is_none_or(|(path, _)| *path != place.path) {
            let rope = open
                .iter()
                .find(|(path, _)| *path == place.path)
                .map(|(_, rope)| rope.clone());
            let rope = rope.or_else(|| match files::read(&place.path).ok()?.0 {
                Contents::Text(text) => Some(Buffer::from_text(&text).rope().clone()),
                Contents::Binary => None,
            });
            current = Some((place.path.clone(), rope.unwrap_or_default()));
        }
        let Some((_, rope)) = &current else { continue };
        let range = encoding.range(rope, place.span);
        let line = rope.char_to_line(range.start);
        let start = rope.line_to_char(line);
        let text: String = rope
            .line(line)
            .chars()
            .take(300)
            .filter(|c| *c != '\n')
            .collect();
        out.push(Found {
            path: place.path.clone(),
            line,
            columns: range.start - start
                ..range
                    .end
                    .min(start + rope.line(line).len_chars())
                    .max(range.start)
                    - start,
            text: text.trim().to_owned(),
        });
    }
    out
}

impl App {
    /// Asks the servers of the active document. Returns how many answers will come.
    fn ask_active(
        &mut self,
        can: impl Fn(&crate::lsp::Capabilities) -> bool,
        mut question: impl FnMut(u64) -> (Request, Ask),
    ) -> usize {
        // They have to know the text that the question is about.
        self.update_servers();
        let Some(doc) = self.active_doc() else {
            return 0;
        };
        let (id, Some(path)) = (doc.id, doc.path.clone()) else {
            return 0;
        };
        let able = self.languages.able(id, can);
        able.into_iter()
            .filter(|server| {
                let (request, ask) = question(*server);
                self.languages.ask(*server, &path, request, ask)
            })
            .count()
    }

    /// The document, cursor and version that a command is about.
    fn spot(&mut self) -> Option<(DocId, usize, u64)> {
        let (doc, view) = self.active_editor()?;
        Some((doc.id, view.cursors.primary().head, doc.buffer.version()))
    }

    fn versions(&self) -> Vec<(DocId, u64)> {
        self.docs
            .values()
            .map(|d| (d.id, d.buffer.version()))
            .collect()
    }

    // ----- completions --------------------------------------------------------------------------

    /// Asks for completions at `head`. Returns whether an answer will come.
    pub(super) fn request_completions(&mut self, popup: u64, head: usize, why: Trigger) -> bool {
        self.languages
            .cancel(|a| matches!(a, Ask::Completion { .. } | Ask::Resolve { .. }));
        let trigger = match why {
            Trigger::Char(c) => Some(c),
            Trigger::Typing | Trigger::Explicit => None,
        };
        self.ask_completions(popup, head, trigger, false)
    }

    /// Asks again when a list was cut short and more has been typed since.
    pub(super) fn refine_completions(&mut self) {
        let Some((_, view)) = self.active_editor() else {
            return;
        };
        let head = view.cursors.primary().head;
        let Some(suggest) = &view.suggest else { return };
        if suggest.incomplete.is_empty() {
            return;
        }
        let (popup, servers) = (suggest.id, suggest.incomplete.clone());
        // The others may still be busy with their first answer, which stays good.
        self.languages.cancel(
            |a| matches!(a, Ask::Completion { asked, .. } if servers.contains(&asked.server)),
        );
        self.ask_completions(popup, head, None, true);
    }

    fn ask_completions(
        &mut self,
        popup: u64,
        head: usize,
        trigger: Option<char>,
        again: bool,
    ) -> bool {
        let Some((doc, view)) = self.active_editor() else {
            return false;
        };
        let Some(suggest) = &view.suggest else {
            return false;
        };
        let (typed, incomplete) = (suggest.typed(head), suggest.incomplete.clone());
        let (rope, version) = (doc.buffer.rope().clone(), doc.buffer.version());
        let able = |c: &crate::lsp::Capabilities| {
            c.completion && trigger.is_none_or(|t| c.triggers.contains(&t))
        };
        self.update_servers();
        let Some(doc) = self.active_doc() else {
            return false;
        };
        let (id, Some(path)) = (doc.id, doc.path.clone()) else {
            return false;
        };
        let mut any = false;
        for server in self.languages.able(id, able) {
            if again && !incomplete.contains(&server) {
                continue;
            }
            let asked = Rc::new(Asked {
                server,
                rope: rope.clone(),
                version,
            });
            let ask = Ask::Completion {
                popup,
                typed,
                asked,
            };
            any |= self.languages.ask(
                server,
                &path,
                Request::Completion {
                    at: head,
                    trigger,
                    again,
                },
                ask,
            );
        }
        any
    }

    fn completions_came(
        &mut self,
        popup: u64,
        typed: isize,
        asked: &Rc<Asked>,
        list: Option<Completions>,
    ) {
        let encoding = self.languages.encoding(asked.server);
        let waiting = |a: &Ask| matches!(a, Ask::Completion { popup: p, .. } if *p == popup);
        let done = !self.languages.pending.values().any(waiting);
        let Some((doc, view)) = self.active_editor() else {
            return;
        };
        let head = view.cursors.primary().head;
        let Some(suggest) = view.suggest.as_mut().filter(|s| s.id == popup) else {
            return;
        };
        if let Some(list) = list {
            suggest.incomplete.retain(|s| *s != asked.server);
            if list.incomplete {
                suggest.incomplete.push(asked.server);
            }
            // Where the cursor was when this was asked.
            let then = (head as isize - suggest.typed(head) + typed).max(0) as usize;
            let items =
                completion_items(list.items, asked, encoding, typed, suggest.prefix(), then);
            suggest.add(Some(asked.server), items, &doc.buffer, head);
        }
        if done {
            suggest.stop_waiting();
            if suggest.is_empty() {
                view.suggest = None;
            }
        }
    }

    /// Fetches the missing details of the suggestion that is selected.
    fn resolve_selected(&mut self) {
        let ctx = self.ctx.clone();
        let Some((doc, view)) = self.active_editor() else {
            return;
        };
        let Some(suggest) = &mut view.suggest else {
            return;
        };
        let popup = suggest.id;
        let Some((server, index, raw)) = suggest.next_to_resolve(&ctx) else {
            return;
        };
        let Some(path) = doc.path.clone() else { return };
        self.languages.cancel(|a| matches!(a, Ask::Resolve { .. }));
        self.languages.ask(
            server,
            &path,
            Request::Resolve(raw),
            Ask::Resolve { popup, index },
        );
    }

    /// Does what belongs to a suggestion besides inserting its text, such as adding an import.
    pub(super) fn suggestion_accepted(&mut self, accepted: Accepted) {
        let Accepted { asked, mut item } = accepted;
        let Some(doc) = self.active_doc() else { return };
        let (doc, path) = (doc.id, doc.path.clone());
        let raw = item.raw.take().filter(|_| item.additional.is_empty());
        if let (Some(raw), Some(path)) = (raw, path) {
            let ask = Ask::Finish {
                doc,
                asked: Rc::clone(&asked),
            };
            self.languages
                .ask(asked.server, &path, Request::Resolve(raw), ask);
        }
        self.finish_suggestion(doc, &asked, &item.additional);
        let Some(command) = item.command else { return };
        // Some commands mean the editor itself, by the names that VS Code gives them.
        let name = command
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if name.contains("triggerSuggest") {
            self.open_suggestions(Trigger::Explicit);
        } else if name.contains("triggerParameterHints") {
            self.ask_call(None);
        } else {
            self.run_server_command(asked.server, command);
        }
    }

    fn finish_suggestion(&mut self, doc: DocId, asked: &Asked, edits: &[TextEdit]) {
        if edits.is_empty() {
            return;
        }
        let encoding = self.languages.encoding(asked.server);
        let Some(buffer) = self.docs.get(&doc).map(|d| &d.buffer) else {
            return;
        };
        if let Some(edits) = moved_edits(buffer, asked, encoding, edits) {
            self.edit_doc(doc, &edits);
        }
    }

    fn run_server_command(&mut self, server: u64, command: Value) {
        let path = self
            .active_doc()
            .and_then(|d| d.path.clone())
            .unwrap_or_default();
        // The server has to know the text that the command is for.
        self.update_servers();
        let ask = Ask::Command {
            versions: self.versions(),
        };
        self.languages
            .ask(server, &path, Request::Command(command), ask);
    }

    /// Applies edits through a view of the document, so that its cursors move along.
    fn edit_doc(&mut self, id: DocId, edits: &[Edit]) {
        let active = self.active_tab().map(|t| t.id);
        let Some(doc) = self.docs.get_mut(&id) else {
            return;
        };
        let mut tabs: Vec<_> = self
            .groups
            .iter_mut()
            .flat_map(|g| &mut g.tabs)
            .filter(|t| matches!(t.content, Content::Text(d) if d == id))
            .collect();
        tabs.sort_by_key(|t| Some(t.id) != active);
        if let Some(tab) = tabs.into_iter().next() {
            tab.view.cursors.apply_edits(&mut doc.buffer, edits);
            tab.preview = false;
        }
    }

    // ----- calls --------------------------------------------------------------------------------

    /// Asks which parameters the call at the cursor takes.
    pub(super) fn ask_call(&mut self, trigger: Option<char>) {
        let Some((doc, head, version)) = self.spot() else {
            return;
        };
        let Some(tab) = self.active_tab().map(|t| t.id) else {
            return;
        };
        let again = self.languages.call.is_some();
        self.languages.cancel(|a| matches!(a, Ask::Call { .. }));
        self.ask_active(
            |c| c.signature,
            |_| {
                let ask = Ask::Call {
                    doc,
                    tab,
                    seen: (head, version),
                };
                (
                    Request::Signature {
                        at: head,
                        trigger,
                        again,
                    },
                    ask,
                )
            },
        );
    }

    // ----- hover --------------------------------------------------------------------------------

    /// Opens the hover for the text around `at`, with what is known right away.
    fn open_hover(&mut self, at: usize, pinned: bool) {
        let Some(tab) = self.active_tab().map(|t| t.id) else {
            return;
        };
        self.open_hover_in(self.active_group, tab, at, pinned);
    }

    fn open_hover_in(&mut self, group: usize, tab: u64, at: usize, pinned: bool) {
        self.update_servers();
        let doc = self
            .groups
            .get(group)
            .and_then(|g| g.active_tab())
            .and_then(|t| t.doc());
        let Some(doc) = doc.and_then(|id| self.docs.get(&id)) else {
            return;
        };
        let (id, version) = (doc.id, doc.buffer.version());
        let mut range = short_word_at(&doc.buffer, at);
        let here: Vec<Problem> = self
            .problems
            .of(doc)
            .iter()
            .filter(|p| p.range.start <= at && at < p.range.end.max(p.range.start + 1))
            .filter(|p| p.inner.severity != crate::lsp::Severity::Hint || !p.inner.unnecessary)
            .cloned()
            .collect();
        if range.is_empty() {
            range = here.first().map_or(at..at + 1, |p| p.range.clone());
        }
        let mut hover = Hover::new(id, tab, version, range.clone(), pinned);
        here.iter().for_each(|p| hover.add_problem(p));
        hover.can_fix = hover.has_problems() && !self.languages.able(id, |c| c.actions).is_empty();
        let path = doc.path.clone();
        self.languages.cancel(|a| matches!(a, Ask::Hover { .. }));
        self.languages.hover = Some(hover);
        let Some(path) = path else { return };
        for server in self.languages.able(id, |c| c.hover) {
            let ask = Ask::Hover {
                doc: id,
                version,
                start: range.start,
            };
            self.languages.ask(server, &path, Request::Hover(at), ask);
        }
    }

    pub(super) fn show_hover_at_cursor(&mut self) {
        if let Some((_, head, _)) = self.spot() {
            self.open_hover(head, true);
        }
    }

    pub(super) fn dismiss_popups(&mut self) {
        (self.languages.hover, self.languages.call) = (None, None);
        self.languages
            .cancel(|a| matches!(a, Ask::Hover { .. } | Ask::Call { .. }));
    }

    pub(super) fn has_popup(&self) -> bool {
        self.languages.hover.is_some() || self.languages.call.is_some()
    }

    /// Opens, moves and closes the popups at the text.
    pub(super) fn show_assist(&mut self, ui: &Ui) {
        self.resolve_selected();
        let busy = self.quick.is_some() || self.menu.is_some() || self.dialog.is_some();
        if busy {
            self.dismiss_popups();
            self.languages.link = None;
            return;
        }
        self.follow_pointer(ui);
        let theme = Rc::clone(&self.theme);
        let code_size = (self.settings.font_size - 1.0).max(10.0);

        let active = self.active_tab().map(|t| t.id);
        if let Some(mut call) = self.languages.call.take() {
            let spot = self.spot();
            let caret = self.active_editor().and_then(|(doc, view)| {
                let grid = view.grid?;
                Some(grid.rect_of(&doc.buffer, &view.rows, view.cursors.primary().head))
                    .filter(|r| grid.text.intersects(*r))
            });
            let here = active == Some(call.tab) && spot.is_some_and(|(doc, ..)| doc == call.doc);
            if let (true, Some(caret), Some((_, head, version))) = (here, caret, spot) {
                call.show(ui, caret, &theme, code_size);
                let moved = call.seen != (head, version);
                call.seen = (head, version);
                self.languages.call = Some(call);
                if moved {
                    self.ask_call(None);
                }
            }
        }
        if let Some(mut hover) = self.languages.hover.take() {
            let spot = self.hover_spot(&hover);
            if let Some(anchor) = spot {
                let click = hover.show(ui, anchor, &theme, code_size);
                let start = hover.range.start;
                self.languages.hover = Some(hover);
                match click {
                    Some(HoverClick::Link(link)) => self.actions.push(Action::OpenLink(link)),
                    Some(HoverClick::Fix) => {
                        self.languages.hover = None;
                        if let Some((_, view)) = self.active_editor() {
                            view.cursors.set(Selection::caret(start));
                        }
                        self.ask_actions();
                    }
                    None => {}
                }
            }
        }
    }

    /// Where the text of a hover is, unless that has changed or scrolled away.
    fn hover_spot(&self, hover: &Hover) -> Option<Rect> {
        let tab = self
            .groups
            .iter()
            .filter_map(|g| g.active_tab())
            .find(|t| t.id == hover.tab)?;
        let doc = self
            .docs
            .get(&hover.doc)
            .filter(|d| d.buffer.version() == hover.version)?;
        let grid = tab.view.grid?;
        let rect_of = |at| grid.rect_of(&doc.buffer, &tab.view.rows, at);
        let (start, end) = (rect_of(hover.range.start), rect_of(hover.range.end));
        shown_part(grid.text, start, end)
    }

    fn follow_pointer(&mut self, ui: &Ui) {
        let (pointer, rested, ctrl, pressed, down) = ui.input(|i| {
            let ctrl = i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.shift;
            let rested = i.pointer.time_since_last_movement();
            (
                i.pointer.latest_pos(),
                rested,
                ctrl,
                i.pointer.any_pressed(),
                i.pointer.any_down(),
            )
        });
        let Some(pointer) = pointer else { return };
        // Popups close when the pointer leaves the text they are about.
        if let Some(hover) = &self.languages.hover {
            let tab = self
                .groups
                .iter()
                .filter_map(|g| g.active_tab())
                .find(|t| t.id == hover.tab);
            let view = tab.map(|t| &t.view);
            let grid = view.and_then(|v| Some((v.grid?, &v.rows)));
            let doc = self.docs.get(&hover.doc);
            let holds = grid
                .zip(doc)
                .is_some_and(|((g, rows), d)| hover.holds(pointer, &d.buffer, rows, &g));
            if !holds && (pressed || !hover.pinned) {
                self.languages.hover = None;
            }
        }
        let over_text = ui
            .ctx()
            .layer_id_at(pointer)
            .is_none_or(|l| l == ui.layer_id());
        let target = self.groups.iter().enumerate().find_map(|(i, group)| {
            let tab = group.active_tab()?;
            let doc = self.docs.get(&tab.doc()?)?;
            let at = tab.view.grid.filter(|_| over_text && !doc.binary)?.at(
                &doc.buffer,
                &tab.view.rows,
                pointer,
            )?;
            Some((
                i,
                tab.id,
                doc.id,
                doc.buffer.version(),
                at,
                tab.view.suggest.is_some(),
            ))
        });
        let Some((group, tab, doc, version, at, suggesting)) = target else {
            self.languages.link = None;
            return;
        };

        let link = &self.languages.link;
        let known = link
            .as_ref()
            .is_some_and(|l| l.doc == doc && l.version == version && l.range.contains(&at));
        if !ctrl || !known {
            self.languages.link = None;
        }
        if !ctrl {
            self.languages.link_asked = None;
        }
        if ctrl && !known {
            self.ask_link(doc, version, at);
        }

        let wanted =
            self.settings.hover && !ctrl && !down && !suggesting && self.languages.hover.is_none();
        let word = self
            .docs
            .get(&doc)
            .map_or(0..0, |d| short_word_at(&d.buffer, at));
        let has_problem = |app: &mut Self| {
            let Some(doc) = app.docs.get(&doc) else {
                return false;
            };
            app.problems.of(doc).iter().any(|p| p.range.contains(&at))
        };
        if !wanted || (word.is_empty() && !has_problem(self)) {
            return;
        }
        if rested < REST {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f32(REST - rested + 0.01));
        } else {
            self.open_hover_in(group, tab, at, false);
        }
    }

    // ----- going places -------------------------------------------------------------------------

    fn ask_link(&mut self, id: DocId, version: u64, at: usize) {
        let Some(doc) = self.docs.get(&id) else {
            return;
        };
        let range = short_word_at(&doc.buffer, at);
        let place = (id, version, range.clone());
        // Most words lead nowhere, and the answer will not change while the pointer rests there.
        if range.is_empty() || self.languages.link_asked.as_ref() == Some(&place) {
            return;
        }
        let Some(path) = doc.path.clone() else { return };
        self.languages.cancel(|a| matches!(a, Ask::Link { .. }));
        let servers = self.languages.able(id, |c| c.definition);
        // Without any, one may still be starting.
        self.languages.link_asked = (!servers.is_empty()).then_some(place);
        for server in servers {
            let ask = Ask::Link {
                doc: id,
                version,
                range: range.clone(),
            };
            self.languages
                .ask(server, &path, Request::Definition(at), ask);
        }
    }

    pub(super) fn follow_link(&mut self) {
        if let Some(link) = self.languages.link.take() {
            self.go_to_places("definition", link.places, link.encoding, false);
        }
    }

    pub(super) fn go_to(&mut self, cmd: Cmd) {
        let Some((_, head, _)) = self.spot() else {
            return;
        };
        let from = self
            .active_doc()
            .and_then(|d| d.path.clone())
            .map(|p| (p, head));
        let what = match cmd {
            Cmd::GotoTypeDefinition => "type definition",
            Cmd::GotoImplementation => "implementation",
            Cmd::GotoReferences => "references",
            _ => "definition",
        };
        let sent = self.ask_active(
            |c| match cmd {
                Cmd::GotoTypeDefinition => c.type_definition,
                Cmd::GotoImplementation => c.implementation,
                Cmd::GotoReferences => c.references,
                _ => c.definition,
            },
            |_| match cmd {
                Cmd::GotoReferences => (Request::References(head), Ask::References),
                _ => {
                    let request = match cmd {
                        Cmd::GotoTypeDefinition => Request::TypeDefinition(head),
                        Cmd::GotoImplementation => Request::Implementation(head),
                        _ => Request::Definition(head),
                    };
                    let from = from.clone().filter(|_| what == "definition");
                    (
                        request,
                        Ask::Goto {
                            what,
                            from,
                            aside: cmd == Cmd::DefinitionAside,
                        },
                    )
                }
            },
        );
        if sent == 0 {
            self.no_server(what);
        }
    }

    /// Says why a command that needs a language server did nothing.
    fn no_server(&mut self, what: &str) {
        let Some(lang) = self.active_doc().map(|d| d.lang) else {
            return;
        };
        let text = if self.languages.progress().is_some() {
            "The language server is still starting.".to_owned()
        } else if self.languages.is_idle() {
            format!(
                "No language server for {} is installed. The Extensions view has them.",
                lang.name
            )
        } else {
            format!("The language server cannot do this ({what}).")
        };
        self.note(text);
    }

    fn go_to_places(&mut self, what: &str, places: Vec<Location>, encoding: Encoding, aside: bool) {
        match places.as_slice() {
            [] => self.note(format!("No {what} found.")),
            [place] => {
                if aside {
                    self.act(Action::OpenToSide(place.path.clone()));
                }
                self.open_span(&place.path, encoding, place.span);
            }
            _ => self.list_places("Select a place to go to", places, encoding),
        }
    }

    fn open_span(&mut self, path: &Path, encoding: Encoding, span: Span) {
        if self.open_path(path, true)
            && let Some((doc, view)) = self.active_editor()
        {
            let at = encoding.offset(doc.buffer.rope(), span.start);
            view.cursors.set(Selection::caret(at));
            view.reveal(Reveal::Center);
            self.focus_editor();
        }
    }

    fn open_texts(&self) -> Vec<(PathBuf, Rope)> {
        let texts = self
            .docs
            .values()
            .filter_map(|d| Some((d.path.clone()?, d.buffer.rope().clone())));
        texts.collect()
    }

    fn list_places(&mut self, hint: &'static str, places: Vec<Location>, encoding: Encoding) {
        let open = self.open_texts();
        self.spawn(move || Some(Message::Places(hint, describe(&places, encoding, &open))));
    }

    pub(super) fn list_symbols(&mut self) {
        let Some(path) = self.active_doc().and_then(|d| d.path.clone()) else {
            return;
        };
        let sent = self.ask_active(
            |c| c.symbols,
            |_| (Request::Symbols, Ask::Symbols { path: path.clone() }),
        );
        if sent == 0 {
            self.no_server("symbols");
        }
    }

    /// Looks for symbols of the whole project while the user types their name.
    pub(super) fn find_symbols(&mut self, query: &str) {
        self.languages
            .cancel(|a| matches!(a, Ask::WorkspaceSymbols { .. }));
        let question = |_| {
            (
                Request::WorkspaceSymbols(query.to_owned()),
                Ask::WorkspaceSymbols {
                    query: query.to_owned(),
                },
            )
        };
        self.ask_active(|c| c.workspace_symbols, question);
    }

    // ----- changing code ------------------------------------------------------------------------

    pub(super) fn start_rename_symbol(&mut self) {
        let Some((doc, view)) = self.active_editor() else {
            return;
        };
        let (id, name) = (
            doc.id,
            doc.buffer
                .slice(word_at(&doc.buffer, view.cursors.primary().head)),
        );
        if self.languages.able(id, |c| c.rename).is_empty() {
            self.no_server("rename");
        } else if name.trim().is_empty() {
            self.note("There is no name at the cursor.");
        } else {
            self.quick = Some(Quick::rename_symbol(&name));
        }
    }

    pub(super) fn rename_symbol(&mut self, name: &str) {
        let Some((id, head, _)) = self.spot() else {
            return;
        };
        let versions = self.versions();
        // Two servers would rename everything twice.
        let first = self.languages.able(id, |c| c.rename).first().copied();
        let Some(path) = self.active_doc().and_then(|d| d.path.clone()) else {
            return;
        };
        if let Some(server) = first {
            let request = Request::Rename {
                at: head,
                name: name.to_owned(),
            };
            self.languages
                .ask(server, &path, request, Ask::Changes { versions });
        }
    }

    /// Formats the document or the selection; `save` writes the file afterwards.
    pub(super) fn format(&mut self, selection: bool, save: bool) -> bool {
        self.update_servers();
        let Some((doc, view)) = self.active_editor() else {
            return false;
        };
        let (id, version, indent) = (doc.id, doc.buffer.version(), doc.indent);
        let range = view.cursors.primary().range();
        let Some(path) = doc.path.clone() else {
            return false;
        };
        let selection = selection && !range.is_empty();
        let able = self
            .languages
            .able(id, |c| if selection { c.format_range } else { c.format });
        let request = if selection {
            Request::FormatRange {
                range,
                tab: indent.size,
                spaces: indent.spaces,
            }
        } else {
            Request::Format {
                tab: indent.size,
                spaces: indent.spaces,
            }
        };
        let sent = able.first().is_some_and(|server| {
            let save = save.then(Instant::now);
            self.languages.ask(
                *server,
                &path,
                request,
                Ask::Format {
                    doc: id,
                    version,
                    save,
                },
            )
        });
        if !sent && !save {
            self.no_server("format");
        }
        sent
    }

    /// Looks for fixes and refactorings at the cursor.
    pub(super) fn ask_actions(&mut self) {
        let Some((doc, view)) = self.active_editor() else {
            return;
        };
        let range = view.cursors.primary().range();
        let line = doc.buffer.line_of(range.start);
        let id = doc.id;
        let Some(doc) = self.docs.get(&id) else {
            return;
        };
        let near = |p: &&Problem| {
            if range.is_empty() {
                p.line == line
            } else {
                p.range.start <= range.end && range.start <= p.range.end
            }
        };
        let mut here: Vec<Problem> = self.problems.of(doc).iter().filter(near).cloned().collect();
        // Those right at the cursor are what is meant, if there are any.
        let touches = |p: &Problem| p.range.start <= range.end && range.start <= p.range.end;
        if here.iter().any(touches) {
            here.retain(touches);
        }
        let range = match here.first() {
            Some(p) if range.is_empty() => p.range.clone(),
            _ => range,
        };
        let id = self.new_id();
        self.languages.cancel(|a| matches!(a, Ask::Actions { .. }));
        let waiting = self.ask_active(
            |c| c.actions,
            |server| {
                let own = here.iter().filter(|p| p.server == server);
                let diagnostics = own.map(|p| p.inner.raw.clone()).collect();
                (
                    Request::Actions {
                        range: range.clone(),
                        diagnostics,
                    },
                    Ask::Actions { id },
                )
            },
        );
        self.languages.actions = Some(PendingActions {
            id,
            waiting,
            found: Vec::new(),
            versions: self.versions(),
        });
        if waiting == 0 {
            self.no_server("quick fix");
        }
    }

    fn actions_came(&mut self, server: u64, id: u64, actions: Vec<CodeAction>) {
        let Some(pending) = self.languages.actions.as_mut().filter(|p| p.id == id) else {
            return;
        };
        pending
            .found
            .extend(actions.into_iter().map(|a| (server, a)));
        pending.waiting = pending.waiting.saturating_sub(1);
        if pending.waiting > 0 {
            return;
        }
        let Some(mut pending) = self.languages.actions.take() else {
            return;
        };
        if pending.found.is_empty() {
            return self.note("No code actions available.");
        }
        if !self.unchanged(&pending.versions) {
            return self.note(TEXT_CHANGED);
        }
        let versions: Rc<[_]> = pending.versions.into();
        pending.found.sort_by_key(|(_, a)| {
            (
                !a.preferred,
                !a.kind.starts_with("quickfix"),
                a.kind.starts_with("source"),
            )
        });
        let rows = pending
            .found
            .into_iter()
            .take(30)
            .map(|(server, action)| {
                let title = action.title.replace('\n', " ");
                item(
                    &title,
                    Action::Fix(server, Rc::new(action), Rc::clone(&versions)),
                )
            })
            .collect();
        let below = self.active_editor().and_then(|(doc, view)| {
            Some(
                view.grid?
                    .rect_of(&doc.buffer, &view.rows, view.cursors.primary().head)
                    .left_bottom(),
            )
        });
        if let Some(pos) = below {
            self.menu = Some(Menu::at(pos, rows).first_selected());
        }
    }

    pub(super) fn run_code_action(
        &mut self,
        server: u64,
        action: &CodeAction,
        versions: &[(DocId, u64)],
    ) {
        if !self.unchanged(versions) {
            return self.note(TEXT_CHANGED);
        }
        if let Some(raw) = action.raw.clone().filter(|_| action.edit.is_none()) {
            let path = self
                .active_doc()
                .and_then(|d| d.path.clone())
                .unwrap_or_default();
            let ask = Ask::Changes {
                versions: self.versions(),
            };
            self.languages
                .ask(server, &path, Request::ResolveAction(raw), ask);
            return;
        }
        if let Some(changes) = action.edit.clone() {
            let encoding = self.languages.encoding(server);
            self.apply_changes(changes, encoding);
        }
        if let Some(command) = action.command.clone() {
            self.run_server_command(server, command);
        }
    }

    /// Carries out an edit that a server sends by itself, mostly because of a command. Returns
    /// whether it was done.
    pub(super) fn apply_from_server(&mut self, server: u64, changes: Vec<Change>) -> bool {
        // Now the server has been told the current text, so an edit for an older one shows.
        self.update_servers();
        let versions_of_commands = self.languages.pending.iter().filter_map(|(key, ask)| {
            let Ask::Command { versions } = ask else {
                return None;
            };
            (key.0 == server).then_some(versions)
        });
        let is_current = versions_of_commands
            .into_iter()
            .all(|versions| self.unchanged(versions))
            && self.languages.are_current(server, &changes);
        if !is_current {
            self.note(TEXT_CHANGED);
            return false;
        }
        let encoding = self.languages.encoding(server);
        let done = self.apply_changes(changes, encoding);
        // A command can send several edits, and the next one may follow this one.
        let now = self.versions();
        for (key, ask) in &mut self.languages.pending {
            if let Ask::Command { versions } = ask
                && key.0 == server
            {
                versions.clone_from(&now);
            }
        }
        done
    }

    /// Carries out an edit that may span files. Open files are only changed in the editor; the
    /// others are written, as VS Code does. Returns whether everything worked.
    pub(super) fn apply_changes(&mut self, changes: Vec<Change>, encoding: Encoding) -> bool {
        // Hundreds of files take seconds. Only if there is more to do than edits, the order counts
        // and everything has to happen here.
        if changes.iter().all(|c| matches!(c, Change::Edit { .. })) {
            return self.apply_edits(changes, encoding);
        }
        let (mut open, mut written, mut done) = (0, 0, true);
        for change in changes {
            let result = match change {
                Change::Edit { path, edits, .. } => {
                    let doc = self.docs.values().find(|d| d.path.as_ref() == Some(&path));
                    if let Some(doc) = doc {
                        let edits = plain_edits(doc.buffer.rope(), encoding, &edits);
                        let id = doc.id;
                        edits.map(|edits| {
                            self.edit_doc(id, &edits);
                            open += 1;
                        })
                    } else {
                        written += 1;
                        self.may_write(&path)
                            .and_then(|()| edit_on_disk(&path, encoding, &edits))
                    }
                }
                other => self.change_files(other),
            };
            if let Err(e) = result {
                self.error(format!("{e:#}"));
                done = false;
                break;
            }
        }
        if written > 0 {
            self.note(format!("Changed {open} open files and {written} others."));
            self.refresh_git();
        }
        done
    }

    /// Edits the open files right away and the others on a worker thread.
    fn apply_edits(&mut self, changes: Vec<Change>, encoding: Encoding) -> bool {
        let is_open = |path: &Path| self.docs.values().find(|d| d.path.as_deref() == Some(path));
        let (mut open, mut others) = (Vec::new(), Vec::new());
        let mut fit = Ok(());
        for change in changes {
            let Change::Edit { path, edits, .. } = change else {
                continue;
            };
            match is_open(&path) {
                Some(doc) => match plain_edits(doc.buffer.rope(), encoding, &edits) {
                    Ok(edits) => open.push((doc.id, edits)),
                    Err(e) => fit = Err(e),
                },
                None => others.push((path, edits)),
            }
        }
        let allowed = || others.iter().try_for_each(|(path, _)| self.may_write(path));
        if let Err(e) = fit.and_then(|()| allowed()) {
            self.error(format!("{e:#}"));
            return false;
        }
        let count = open.len();
        for (id, edits) in open {
            self.edit_doc(id, &edits);
        }
        if !others.is_empty() {
            self.spawn(move || {
                let written = others
                    .iter()
                    .try_for_each(|(path, edits)| edit_on_disk(path, encoding, edits));
                let text = format!("Changed {count} open files and {} others.", others.len());
                Some(Message::Written(written.map(|()| text)))
            });
        }
        true
    }

    /// Whether a server may write a file: only those of the project.
    fn may_write(&self, path: &Path) -> anyhow::Result<()> {
        let inside = self
            .root
            .as_ref()
            .is_some_and(|root| path.starts_with(root));
        let plain = !path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir));
        anyhow::ensure!(
            inside && plain,
            "{} is not in the open folder, so it was not changed",
            path.display()
        );
        Ok(())
    }

    fn change_files(&mut self, change: Change) -> anyhow::Result<()> {
        match change {
            Change::Create { path } => {
                self.may_write(&path)?;
                if !path.exists() {
                    crate::core::settings::write_with_parents(&path, "")?;
                }
            }
            Change::Rename { from, to } => {
                self.may_write(&from)?;
                self.may_write(&to)?;
                anyhow::ensure!(!to.exists(), "{} exists already", to.display());
                std::fs::rename(&from, &to)?;
                for doc in self
                    .docs
                    .values_mut()
                    .filter(|d| d.path.as_ref() == Some(&from))
                {
                    doc.set_path(to.clone());
                }
            }
            Change::Delete { path } => {
                self.may_write(&path)?;
                trash::delete(&path)?;
            }
            Change::Edit { .. } => {}
        }
        self.explorer.refresh();
        self.refresh_index();
        Ok(())
    }

    // ----- answers ------------------------------------------------------------------------------

    fn unchanged(&self, versions: &[(DocId, u64)]) -> bool {
        let same = |(id, version): &(DocId, u64)| {
            self.docs
                .get(id)
                .is_none_or(|d: &Document| d.buffer.version() == *version)
        };
        versions.iter().all(same)
    }

    /// Does what a question was asked for.
    pub(super) fn answered(&mut self, server: u64, ask: Ask, reply: Result<Reply, String>) {
        let problem = reply.as_ref().err().cloned().filter(|e| !e.is_empty());
        let encoding = self.languages.encoding(server);
        match (ask, reply) {
            (
                Ask::Completion {
                    popup,
                    typed,
                    asked,
                },
                reply,
            ) => {
                let list = match reply {
                    Ok(Reply::Completions(list)) => Some(list),
                    _ => None,
                };
                self.completions_came(popup, typed, &asked, list);
            }
            (Ask::Resolve { popup, index }, Ok(Reply::Resolved(full))) => {
                if let Some((_, view)) = self.active_editor()
                    && let Some(suggest) = view.suggest.as_mut().filter(|s| s.id == popup)
                {
                    suggest.resolved(index, *full);
                }
            }
            (Ask::Finish { doc, asked }, Ok(Reply::Resolved(full))) => {
                self.finish_suggestion(doc, &asked, &full.additional);
            }
            (
                Ask::Hover {
                    doc,
                    version,
                    start,
                },
                Ok(Reply::Hover(Some(answer))),
            ) => {
                let hover = self.languages.hover.as_mut();
                if let Some(hover) =
                    hover.filter(|h| h.doc == doc && h.version == version && h.range.start == start)
                {
                    hover.add_text(&answer.markdown);
                }
            }
            (Ask::Call { doc, tab, seen }, Ok(Reply::Signature(answer))) => {
                self.languages.call = answer.map(|s| Call::new(doc, tab, seen, s));
            }
            (
                Ask::Link {
                    doc,
                    version,
                    range,
                },
                Ok(Reply::Locations(places)),
            ) => {
                if !places.is_empty() {
                    self.languages.link = Some(Link {
                        doc,
                        version,
                        range,
                        places,
                        encoding,
                    });
                }
            }
            (Ask::Goto { what, from, aside }, Ok(Reply::Locations(places))) => {
                self.arrive(server, what, from, places, aside);
            }
            (Ask::References, Ok(Reply::Locations(places))) => match places.len() {
                0 => self.note("No references found."),
                _ => self.list_places("References", places, encoding),
            },
            (Ask::Symbols { path }, Ok(Reply::Symbols(symbols))) => {
                let doc = self.docs.values().find(|d| d.path.as_ref() == Some(&path));
                let Some(rope) = doc.map(|d| d.buffer.rope().clone()) else {
                    return;
                };
                if symbols.is_empty() {
                    return self.note("No symbols found in this file.");
                }
                self.quick = Some(Quick::symbols(symbols, &path, &rope, encoding, &self.theme));
            }
            (Ask::WorkspaceSymbols { query }, Ok(Reply::Symbols(symbols))) => {
                let theme = Rc::clone(&self.theme);
                if let Some(quick) = &mut self.quick {
                    quick.symbols_came(&query, symbols, &theme);
                }
            }
            (Ask::Changes { versions }, Ok(reply)) => {
                if !self.unchanged(&versions) {
                    return self.note(TEXT_CHANGED);
                }
                match reply {
                    Reply::Changes(changes) if changes.is_empty() => {
                        self.note("There was nothing to change.")
                    }
                    Reply::Changes(changes) => drop(self.apply_changes(changes, encoding)),
                    Reply::Action(action) => {
                        // It must not be asked for a second time.
                        let action = CodeAction {
                            raw: None,
                            ..*action
                        };
                        self.run_code_action(server, &action, &versions);
                    }
                    _ => {}
                }
            }
            (Ask::Format { doc, version, save }, reply) => {
                if let Ok(Reply::Edits(edits)) = &reply
                    && self.unchanged(&[(doc, version)])
                    && let Some(rope) = self.docs.get(&doc).map(|d| d.buffer.rope().clone())
                {
                    match plain_edits(&rope, encoding, edits) {
                        Ok(edits) => self.edit_doc(doc, &edits),
                        Err(e) => self.error(format!("could not format the file: {e}")),
                    }
                }
                if save.is_some() {
                    self.save_doc(doc, false);
                } else if let Some(problem) = problem {
                    self.error(problem);
                }
            }
            (Ask::Actions { id }, reply) => {
                let actions = match reply {
                    Ok(Reply::Actions(actions)) => actions,
                    _ => Vec::new(),
                };
                self.actions_came(server, id, actions);
            }
            (Ask::Problems { path, .. }, Ok(Reply::Diagnostics(Some(items)))) => {
                let doc = self.docs.values().find(|d| d.path.as_ref() == Some(&path));
                self.problems.set(server, encoding, path, items, doc);
            }
            // Only what the user has asked for is worth an error message.
            (
                Ask::Goto { .. }
                | Ask::References
                | Ask::Symbols { .. }
                | Ask::Changes { .. }
                | Ask::Command { .. },
                Err(_),
            ) => {
                if let Some(problem) = problem {
                    self.error(problem);
                }
            }
            _ => {}
        }
    }

    fn arrive(
        &mut self,
        server: u64,
        what: &'static str,
        from: Option<(PathBuf, usize)>,
        places: Vec<Location>,
        aside: bool,
    ) {
        let encoding = self.languages.encoding(server);
        // Already at the definition: then the places that use it are more interesting.
        if let ([only], Some((path, head)), Some(doc)) =
            (places.as_slice(), &from, self.active_doc())
            && only.path == *path
            && doc.path.as_ref() == Some(path)
            && {
                let range = encoding.range(doc.buffer.rope(), only.span);
                range.start <= *head && *head <= range.end
            }
        {
            return self.go_to(Cmd::GotoReferences);
        }
        self.go_to_places(what, places, encoding, aside);
    }
}

fn edit_on_disk(path: &Path, encoding: Encoding, edits: &[TextEdit]) -> anyhow::Result<()> {
    let Contents::Text(text) = files::read(path)?.0 else {
        anyhow::bail!("{} is not a text file", path.display());
    };
    let mut buffer = Buffer::from_text(&text);
    let edits = plain_edits(buffer.rope(), encoding, edits)?;
    buffer.apply(&edits, &[], &[], crate::core::buffer::EditKind::Other);
    files::write(path, &buffer.to_disk_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::buffer::EditKind;
    use crate::lsp::Position;

    fn span(line: u32, from: u32, to: u32) -> Span {
        Span {
            start: Position {
                line,
                character: from,
            },
            end: Position {
                line,
                character: to,
            },
        }
    }

    fn asked(buffer: &Buffer) -> Rc<Asked> {
        Rc::new(Asked {
            server: 1,
            rope: buffer.rope().clone(),
            version: buffer.version(),
        })
    }

    #[test]
    fn items_replace_what_the_server_says() {
        let buffer = Buffer::from_text("é.fo()");
        let item = |span| CompletionItem {
            label: "foo".into(),
            text: "foo".into(),
            span,
            ..Default::default()
        };
        // The popup opened behind the dot, and two chars were typed until the server was asked.
        let list = vec![
            item(Some(span(0, 2, 4))),
            item(Some(span(0, 1, 4))),
            item(None),
        ];
        let items = completion_items(list, &asked(&buffer), Encoding::Utf16, 2, 0, 4);
        let befores: Vec<usize> = items.iter().map(|i| i.replace.before).collect();
        assert_eq!(befores, [0, 1, 0]);
        assert_eq!(items[0].label, "foo");
    }

    #[test]
    fn imports_land_where_they_belong() {
        let mut buffer = Buffer::from_text("a\nfo\n");
        let asked = asked(&buffer);
        buffer.apply(&[Edit::new(2..4, "food")], &[], &[], EditKind::Other);
        let edits = [
            TextEdit {
                span: span(0, 0, 0),
                text: "use x;\r\n".into(),
            },
            TextEdit {
                span: span(2, 0, 0),
                text: "end".into(),
            },
        ];
        let edits = moved_edits(&buffer, &asked, Encoding::Utf16, &edits).unwrap();
        buffer.apply(&edits, &[], &[], EditKind::Other);
        assert_eq!(buffer.rope().to_string(), "use x;\na\nfood\nend");
    }

    #[test]
    fn places_are_shown_with_their_line() {
        let open = [(
            PathBuf::from("/x.rs"),
            Rope::from_str("one\n  let 😀 = two;\n"),
        )];
        let place = Location {
            path: "/x.rs".into(),
            span: span(1, 11, 14),
        };
        let found = describe(&[place], Encoding::Utf16, &open);
        assert_eq!((found[0].line, found[0].columns.clone()), (1, 10..13));
        assert_eq!(found[0].text, "let 😀 = two;");
    }

    #[test]
    fn popups_point_to_what_is_visible() {
        let text = Rect::from_min_max(pos2(50.0, 0.0), pos2(200.0, 100.0));
        let cell = |x, y| Rect::from_min_size(pos2(x, y), egui::vec2(8.0, 20.0));
        let of = |start, end| shown_part(text, start, end).map(|r| r.min);
        assert_eq!(
            of(cell(60.0, 20.0), cell(90.0, 20.0)),
            Some(pos2(60.0, 20.0))
        );
        // Begins left of the text.
        assert_eq!(
            of(cell(10.0, 20.0), cell(90.0, 20.0)),
            Some(pos2(50.0, 20.0))
        );
        assert_eq!(of(cell(10.0, 20.0), cell(40.0, 20.0)), None);
        assert_eq!(of(cell(60.0, 120.0), cell(90.0, 120.0)), None);
        // A problem of several lines that begins above.
        assert_eq!(
            of(cell(60.0, -40.0), cell(10.0, 20.0)),
            Some(pos2(60.0, 0.0))
        );
    }

    #[test]
    fn contradictory_edits_are_refused() {
        let edit = |from, to| TextEdit {
            span: span(0, from, to),
            text: "x".into(),
        };
        let rope = Rope::from_str("0123456789");
        let plain = |edits: &[TextEdit]| plain_edits(&rope, Encoding::Utf16, edits);
        assert_eq!(
            plain(&[edit(0, 5), edit(5, 5), edit(5, 9)]).unwrap().len(),
            3
        );
        assert!(plain(&[edit(0, 9), edit(5, 10)]).is_err());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        std::fs::write(&path, "0123456789").unwrap();
        assert!(edit_on_disk(&path, Encoding::Utf16, &[edit(0, 9), edit(5, 10)]).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "0123456789");
    }
}
