//! Drop-down and context menus. At most one is open at a time.

use egui::{Align2, Area, Event, Id, Key, Order, Pos2, Rect, Sense, Ui, WidgetType, pos2, vec2};

use super::app::{Action, App};
use super::codicon;
use super::commands::{Cmd, MENU_BAR};
use super::draw::{self, Text};
use crate::core::settings::AutoSave;

const ROW: f32 = 26.0;
const SEPARATOR: f32 = 9.0;
const PADDING: f32 = 4.0;

#[derive(Clone, Debug)]
pub struct Item {
    pub label: String,
    pub action: Action,
    pub enabled: bool,
    pub checked: bool,
}

/// `None` is a separator.
pub type Row = Option<Item>;

pub fn item(label: &str, action: Action) -> Row {
    Some(Item {
        label: label.to_owned(),
        action,
        enabled: true,
        checked: false,
    })
}

pub struct Menu {
    rows: Vec<Row>,
    pos: Pos2,
    align: Align2,
    selected: Option<usize>,
    /// Index into the menu bar when it was opened from there.
    pub bar: Option<usize>,
    /// The click that opened the menu must not close it again.
    fresh: bool,
    /// Keys that were pressed while it is open.
    keys: Vec<Key>,
}

impl Menu {
    pub fn at(pos: Pos2, rows: Vec<Row>) -> Self {
        Self {
            rows,
            pos,
            align: Align2::LEFT_TOP,
            selected: None,
            bar: None,
            fresh: true,
            keys: Vec::new(),
        }
    }

    pub fn aligned(self, align: Align2) -> Self {
        Self { align, ..self }
    }

    /// For menus that open with the keyboard.
    pub fn first_selected(self) -> Self {
        Self {
            selected: Some(0),
            ..self
        }
    }

    fn step(&mut self, forward: bool) {
        let n = self.rows.len();
        let usable = |i: &usize| self.rows[*i].as_ref().is_some_and(|r| r.enabled);
        let start = self.selected.unwrap_or(if forward { n - 1 } else { 0 });
        self.selected = (1..=n)
            .map(|k| {
                if forward {
                    (start + k) % n
                } else {
                    (start + n - k) % n
                }
            })
            .find(usable);
    }
}

impl App {
    /// Opens one of the menus of the menu bar below its button.
    pub(super) fn open_bar_menu(&mut self, index: usize, pos: Pos2) {
        let Some((_, entries)) = MENU_BAR.get(index) else {
            return;
        };
        let rows = entries
            .iter()
            .map(|entry| {
                let (cmd, label) = (*entry)?;
                Some(Item {
                    label: label.to_owned(),
                    action: Action::Run(cmd),
                    enabled: self.is_enabled(cmd),
                    checked: self.is_checked(cmd),
                })
            })
            .collect();
        let mut menu = Menu::at(pos, rows);
        menu.bar = Some(index);
        self.menu = Some(menu);
    }

    fn is_checked(&self, cmd: Cmd) -> bool {
        match cmd {
            Cmd::ToggleAutoSave => self.settings.auto_save != AutoSave::Off,
            Cmd::ToggleSidebar => self.sidebar_visible,
            Cmd::TogglePanel => self.panel.visible,
            Cmd::ToggleWordWrap => self.settings.word_wrap,
            Cmd::ToggleMinimap => self.settings.minimap,
            _ => false,
        }
    }

    /// Keeps what is typed while a menu is open away from the views behind it.
    pub(super) fn take_menu_keys(&mut self) {
        let Some(menu) = &mut self.menu else { return };
        self.ctx.input_mut(|i| {
            i.events.retain(|event| match event {
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.is_none() => {
                    menu.keys.push(*key);
                    false
                }
                Event::Text(_) => false,
                _ => true,
            });
        });
    }

    pub(super) fn show_menu(&mut self, ui: &Ui) {
        let Some(mut menu) = self.menu.take() else {
            return;
        };
        let theme = self.theme.clone();
        let text = Text::new(theme.menu_fg);
        let painter = ui.painter();
        let keys: Vec<String> = menu
            .rows
            .iter()
            .map(|row| match row.as_ref().map(|r| &r.action) {
                Some(Action::Run(cmd)) => self.keymap.label(*cmd),
                _ => String::new(),
            })
            .collect();
        let widest = |texts: &mut dyn Iterator<Item = &String>| {
            texts.map(|t| text.width(painter, t)).fold(0.0, f32::max)
        };
        let labels = widest(&mut menu.rows.iter().flatten().map(|i| &i.label));
        let width = (28.0 + labels + 30.0 + widest(&mut keys.iter()) + 24.0).max(180.0);
        let height = 2.0 * PADDING
            + menu
                .rows
                .iter()
                .map(|r| if r.is_some() { ROW } else { SEPARATOR })
                .sum::<f32>();

        let pressed = std::mem::take(&mut menu.keys);
        let [up, down, enter, escape, left, right] = [
            Key::ArrowUp,
            Key::ArrowDown,
            Key::Enter,
            Key::Escape,
            Key::ArrowLeft,
            Key::ArrowRight,
        ]
        .map(|key| pressed.contains(&key));
        if down {
            menu.step(true);
        }
        if up {
            menu.step(false);
        }
        let mut chosen = if enter { menu.selected } else { None };

        let response = Area::new(Id::new("menu"))
            .order(Order::Foreground)
            .fixed_pos(menu.pos)
            .pivot(menu.align)
            .constrain(true)
            .fade_in(false)
            .show(ui.ctx(), |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::click());
                let painter = ui.painter().clone();
                draw::floating_box(&painter, rect, 5, theme.menu_bg, &theme);
                draw::outline(&painter, rect, 5.0, theme.menu_border);
                let mut y = rect.top() + PADDING;
                for (i, row) in menu.rows.iter().enumerate() {
                    let Some(item) = row else {
                        let line = Rect::from_min_size(
                            pos2(rect.left() + 1.0, y + SEPARATOR / 2.0),
                            vec2(width - 2.0, 1.0),
                        );
                        draw::fill(&painter, line, theme.menu_separator);
                        y += SEPARATOR;
                        continue;
                    };
                    let row = Rect::from_min_size(
                        pos2(rect.left() + PADDING, y),
                        vec2(width - 2.0 * PADDING, ROW),
                    );
                    y += ROW;
                    let response = ui.interact(row, Id::new(("menu-item", i)), Sense::click());
                    draw::name_if(&response, WidgetType::Button, &item.label, item.enabled);
                    if response.hovered() && ui.input(|i| i.pointer.is_moving()) {
                        menu.selected = item.enabled.then_some(i);
                    }
                    let lit = menu.selected == Some(i);
                    if lit {
                        painter.rect_filled(row, 3.0, theme.menu_selected_bg);
                    }
                    let fg = match (item.enabled, lit) {
                        (false, _) => theme.menu_fg.gamma_multiply(0.45),
                        (true, true) => theme.menu_selected_fg,
                        (true, false) => theme.menu_fg,
                    };
                    let text = Text::new(fg);
                    let inner = Rect::from_min_max(
                        pos2(row.left() + 24.0, row.top()),
                        pos2(row.right() - 20.0, row.bottom()),
                    );
                    if item.checked {
                        let center = pos2(row.left() + 13.0, row.center().y);
                        draw::icon(&painter, center, codicon::CHECK, 14.0, fg);
                    }
                    text.left(&painter, inner, &item.label);
                    text.right(&painter, inner, &keys[i]);
                    if response.clicked() && item.enabled {
                        chosen = Some(i);
                    }
                }
            })
            .response;

        if let Some(item) = chosen.and_then(|i| menu.rows.get(i).cloned().flatten()) {
            self.actions.push(item.action);
            return;
        }
        let pressed_outside = ui.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !response.rect.contains(p))
        });
        // The menu bar handles presses on its own buttons.
        let on_bar = menu.bar.is_some() && self.menu_bar_hovered;
        if escape || (pressed_outside && !menu.fresh && !on_bar) {
            return;
        }
        if let Some(bar) = menu.bar
            && (left || right)
        {
            let n = MENU_BAR.len();
            let next = if right {
                (bar + 1) % n
            } else {
                (bar + n - 1) % n
            };
            let pos = pos2(
                self.menu_bar_x.get(next).copied().unwrap_or(0.0),
                menu.pos.y,
            );
            self.open_bar_menu(next, pos);
            if let Some(menu) = &mut self.menu {
                menu.fresh = false;
                menu.step(true);
            }
            return;
        }
        menu.fresh = false;
        self.menu = Some(menu);
    }
}
