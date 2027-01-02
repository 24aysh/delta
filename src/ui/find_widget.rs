//! The find and replace box in the corner of an editor.

use std::ops::Range;

use egui::{Id, Key, Modifiers, Rect, Sense, Ui, pos2, vec2};

use super::app::App;
use super::codicon;
use super::document::{DocId, Reveal};
use super::draw::{self, IconButton, Input, Text};
use super::search_view::select_all;
use crate::core::buffer::{Edit, Selection};
use crate::core::editing::word_at;
use crate::core::find::{self, MAX_MATCHES, Query};

#[derive(Default)]
pub struct FindWidget {
    pub open: bool,
    pub replacing: bool,
    query: Query,
    replacement: String,
    pub matches: Vec<Range<usize>>,
    /// What `matches` was computed for.
    key: Option<(DocId, u64, Query)>,
    pub current: Option<usize>,
    error: Option<String>,
    focus: bool,
    /// The last click or key was for the box. Its fields do not tell: a click on one of the buttons
    /// takes the focus away from them, and so does Escape, before anybody gets to see that key.
    in_use: bool,
}

impl FindWidget {
    /// Whether the matches belong to a document.
    pub fn matches_for(&self, doc: DocId) -> &[Range<usize>] {
        match &self.key {
            Some((id, ..)) if self.open && *id == doc => &self.matches,
            _ => &[],
        }
    }
}

impl App {
    /// Opens the widget, starting with the selected text.
    pub(super) fn open_find(&mut self, replace: bool) {
        let selected = self.active_editor().and_then(|(doc, view)| {
            let sel = view.cursors.primary();
            let text = doc.buffer.slice(sel.range());
            (!sel.is_empty() && !text.contains('\n')).then_some(text)
        });
        if self.active_editor().is_none() {
            return;
        }
        if let Some(text) = selected {
            self.find.query.text = text;
            self.find.query.regex = false;
        }
        self.find.open = true;
        self.find.replacing = replace;
        self.find.focus = true;
    }

    pub(super) fn close_find(&mut self) {
        self.find.open = false;
        self.find.in_use = false;
        self.focus_editor();
    }

    /// Recomputes the matches if the text or the query changed.
    pub(super) fn update_find(&mut self) {
        if !self.find.open {
            return;
        }
        let query = self.find.query.clone();
        let Some((doc, view)) = self.active_editor() else {
            return;
        };
        let key = (doc.id, doc.buffer.version(), query);
        let sel = view.cursors.primary();
        if self.find.key.as_ref() != Some(&key) {
            let text = self
                .active_editor()
                .map(|(doc, _)| doc.buffer.rope().to_string())
                .unwrap_or_default();
            self.find.error = None;
            self.find.matches = match key.2.compile() {
                None => Vec::new(),
                Some(Ok(regex)) => find::find_all(&regex, &text),
                Some(Err(e)) => {
                    self.find.error = Some(e);
                    Vec::new()
                }
            };
            self.find.key = Some(key);
        }
        self.find.current = self
            .find
            .matches
            .binary_search_by_key(&sel.start(), |m| m.start)
            .ok()
            .filter(|i| self.find.matches[*i] == sel.range());
    }

    /// Selects the first match at or after the cursor, while the query is being typed.
    fn find_from_cursor(&mut self) {
        self.update_find();
        let Some((_, view)) = self.active_editor() else {
            return;
        };
        let from = view.cursors.primary().start();
        let at = self.find.matches.partition_point(|m| m.start < from);
        self.select_match(at);
    }

    fn select_match(&mut self, index: usize) {
        let matches = &self.find.matches;
        let Some(range) = matches.get(index).or(matches.first()).cloned() else {
            return;
        };
        if let Some((_, view)) = self.active_editor() {
            view.cursors.set(Selection::new(range.start, range.end));
            view.reveal(Reveal::Center);
        }
        self.update_find();
    }

    pub(super) fn find_step(&mut self, forward: bool) {
        if !self.find.open {
            self.open_find(false);
        }
        self.update_find();
        if self.find.matches.is_empty() {
            return;
        }
        let Some((_, view)) = self.active_editor() else {
            return;
        };
        let sel = view.cursors.primary();
        let n = self.find.matches.len();
        let index = if forward {
            self.find.matches.partition_point(|m| {
                m.start < sel.end().max(sel.start() + usize::from(!sel.is_empty()))
            })
        } else {
            let before = self.find.matches.partition_point(|m| m.start < sel.start());
            before.checked_sub(1).unwrap_or(n - 1)
        };
        self.select_match(if index >= n { 0 } else { index });
    }

    /// Looks for the selected text, or for the word at the cursor.
    pub(super) fn find_selection(&mut self, forward: bool) {
        if let Some((doc, view)) = self.active_editor()
            && view.cursors.primary().is_empty()
        {
            let word = word_at(&doc.buffer, view.cursors.primary().head);
            if word.is_empty() {
                return;
            }
            view.cursors.set(Selection::new(word.start, word.end));
        }
        self.open_find(self.find.replacing);
        self.find_step(forward);
        self.find.focus = false;
        self.focus_editor();
    }

    pub(super) fn select_all_matches(&mut self) {
        self.update_find();
        let all = self
            .find
            .matches
            .iter()
            .map(|m| Selection::new(m.start, m.end))
            .collect();
        if let Some((_, view)) = self.active_editor() {
            view.cursors.set_all(all);
        }
        self.focus_editor();
    }

    /// Alt+C, Alt+W and Alt+R in a search field switch its options.
    pub(super) fn option_keys(ui: &Ui, query: &mut Query) -> bool {
        let mut changed = false;
        for (key, option) in [
            (Key::C, &mut query.case_sensitive),
            (Key::W, &mut query.whole_word),
            (Key::R, &mut query.regex),
        ] {
            if ui.input_mut(|i| i.consume_key(Modifiers::ALT, key)) {
                *option = !*option;
                changed = true;
            }
        }
        changed
    }

    fn replace_one(&mut self) {
        self.update_find();
        let Some(current) = self.find.current else {
            return self.find_step(true);
        };
        self.replace(current..current + 1);
        self.find_step_after_replace();
    }

    fn find_step_after_replace(&mut self) {
        self.update_find();
        self.find_from_cursor();
    }

    fn replace_all(&mut self) {
        self.update_find();
        self.replace(0..usize::MAX);
        self.update_find();
    }

    /// Replaces some of the matches, also those beyond the ones that are shown.
    fn replace(&mut self, which: Range<usize>) {
        let query = self.find.query.clone();
        let Some(Ok(regex)) = query.compile() else {
            return;
        };
        let template = query.template(&regex, &self.find.replacement);
        let Some((doc, view)) = self.active_editor() else {
            return;
        };
        let text = doc.buffer.rope().to_string();
        let ranges = find::find_up_to(&regex, &text, which.end);
        let ranges = ranges.into_iter().skip(which.start);
        let texts = find::replacements(&regex, &text, which, &template);
        let edits: Vec<Edit> = ranges
            .zip(texts)
            .map(|(range, text)| Edit::new(range, text))
            .collect();
        view.cursors.apply_edits(&mut doc.buffer, &edits);
        let head = view.cursors.primary().end();
        view.cursors.set(Selection::caret(head));
    }

    pub(super) fn show_find(&mut self, ui: &mut Ui, area: Rect) {
        let theme = self.theme.clone();
        let height = if self.find.replacing { 64.0 } else { 34.0 };
        let width = 420.0_f32.min(area.width() - 30.0);
        if width < 200.0 {
            return;
        }
        let rect = Rect::from_min_size(
            pos2(area.right() - width - 28.0, area.top()),
            vec2(width, height),
        );
        // Swallow clicks, so they do not reach the text below.
        ui.interact(rect, Id::new("find-widget"), Sense::click_and_drag());
        draw::floating_box(ui.painter(), rect, 4, theme.widget_bg, &theme);

        let find_id = Id::new("find-input");
        let replace_id = Id::new("replace-input");
        let in_find = ui.memory(|m| m.has_focus(find_id));
        let in_replace = ui.memory(|m| m.has_focus(replace_id));
        let pressed = ui.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()));
        if let Some(at) = pressed.flatten() {
            self.find.in_use = rect.contains(at);
        } else if ui.memory(|m| m.focused().is_some()) {
            self.find.in_use = in_find || in_replace;
        }
        let is_covered = self.menu.is_some() || self.quick.is_some() || self.dialog.is_some();
        if self.find.in_use
            && !is_covered
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            return self.close_find();
        }
        if in_find || in_replace {
            let (next, previous, all) = ui.input_mut(|i| {
                (
                    i.consume_key(Modifiers::NONE, Key::Enter),
                    i.consume_key(Modifiers::SHIFT, Key::Enter),
                    i.consume_key(Modifiers::CTRL | Modifiers::ALT, Key::Enter),
                )
            });
            if all {
                self.replace_all();
            } else if in_replace && next {
                self.replace_one();
            } else if next || previous {
                self.find_step(next);
            }
        }

        let top = rect.top() + 4.0;
        let toggle = Rect::from_min_size(pos2(rect.left() + 3.0, top), vec2(16.0, height - 8.0));
        let glyph = if self.find.replacing {
            codicon::CHEVRON_DOWN
        } else {
            codicon::CHEVRON_RIGHT
        };
        if IconButton::new(glyph, "Toggle Replace")
            .show(ui, toggle, &theme)
            .clicked()
        {
            self.find.replacing = !self.find.replacing;
        }
        let buttons = 172.0;
        let input = Rect::from_min_max(
            pos2(rect.left() + 22.0, top),
            pos2(rect.right() - buttons, top + 26.0),
        );
        let no_match = !self.find.query.text.is_empty() && self.find.matches.is_empty();
        let response = Input::new(find_id, "Find")
            .trailing(66.0)
            .error(self.find.error.is_some())
            .show(ui, input, &mut self.find.query.text, &theme);
        if std::mem::take(&mut self.find.focus) {
            response.request_focus();
            select_all(ui, find_id, &self.find.query.text);
        }
        let mut changed = response.changed();
        if in_find || in_replace {
            changed |= Self::option_keys(ui, &mut self.find.query);
        }
        let mut x = input.right() - 23.0;
        for (glyph, label, on) in [
            (
                codicon::REGEX,
                "Use Regular Expression (Alt+R)",
                &mut self.find.query.regex,
            ),
            (
                codicon::WHOLE_WORD,
                "Match Whole Word (Alt+W)",
                &mut self.find.query.whole_word,
            ),
            (
                codicon::CASE_SENSITIVE,
                "Match Case (Alt+C)",
                &mut self.find.query.case_sensitive,
            ),
        ] {
            let r = Rect::from_min_size(pos2(x, top + 3.0), vec2(20.0, 20.0));
            changed |= draw::option_toggle(ui, r, glyph, label, on, &theme);
            x -= 21.0;
        }
        if changed {
            self.find_from_cursor();
        }

        let count = Rect::from_min_size(pos2(input.right() + 8.0, top), vec2(86.0, 26.0));
        let n = self.find.matches.len();
        let label = match (self.find.current, &self.find.error) {
            (_, Some(_)) => "Invalid regex".to_owned(),
            _ if n == 0 => "No results".to_owned(),
            (Some(i), _) if n >= MAX_MATCHES => format!("{} of {MAX_MATCHES}+", i + 1),
            (Some(i), _) => format!("{} of {n}", i + 1),
            (None, _) => format!("? of {n}"),
        };
        let color = if no_match {
            theme.error
        } else {
            theme.foreground
        };
        Text::new(color)
            .size(12.0)
            .left(ui.painter(), count, &label);
        if let Some(error) = &self.find.error {
            ui.interact(count, Id::new("find-error"), Sense::hover())
                .on_hover_text(error.as_str());
        }

        let mut x = rect.right() - 74.0;
        let mut place = |y: f32| {
            let r = Rect::from_min_size(pos2(x, y + 2.0), vec2(22.0, 22.0));
            x += 23.0;
            r
        };
        let (previous, next, close) = (place(top), place(top), place(top));
        if IconButton::new(codicon::ARROW_UP, "Previous Match (Shift+Enter)")
            .show(ui, previous, &theme)
            .clicked()
        {
            self.find_step(false);
        }
        if IconButton::new(codicon::ARROW_DOWN, "Next Match (Enter)")
            .show(ui, next, &theme)
            .clicked()
        {
            self.find_step(true);
        }
        if IconButton::new(codicon::CLOSE, "Close (Escape)")
            .show(ui, close, &theme)
            .clicked()
        {
            return self.close_find();
        }

        if self.find.replacing {
            let top = top + 30.0;
            let input =
                Rect::from_min_max(pos2(input.left(), top), pos2(input.right(), top + 26.0));
            Input::new(replace_id, "Replace").show(ui, input, &mut self.find.replacement, &theme);
            draw::tab_between(ui, [find_id, replace_id]);
            let one = Rect::from_min_size(pos2(input.right() + 6.0, top + 2.0), vec2(22.0, 22.0));
            let all = one.translate(vec2(24.0, 0.0));
            if IconButton::new(codicon::REPLACE, "Replace (Enter)")
                .show(ui, one, &theme)
                .clicked()
            {
                self.replace_one();
            }
            if IconButton::new(codicon::REPLACE_ALL, "Replace All (Ctrl+Alt+Enter)")
                .show(ui, all, &theme)
                .clicked()
            {
                self.replace_all();
            }
        }
    }
}
