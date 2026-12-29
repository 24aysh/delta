//! Modal questions.

use std::path::PathBuf;

use egui::{Align2, Area, Color32, Event, Id, Key, Modifiers, Order, Rect, Sense, Ui, pos2, vec2};

use super::app::App;
use super::codicon;
use super::document::DocId;
use super::draw::{self, Text};
use super::installer::Question;
use crate::core::files;
use crate::core::git;

/// What happens once unsaved changes have been dealt with.
#[derive(Clone, Debug)]
pub enum Then {
    CloseTabs(Vec<u64>),
    SwitchFolder(Option<PathBuf>),
    Quit,
}

#[derive(Clone, Debug)]
pub enum Dialog {
    SaveChanges { docs: Vec<DocId>, then: Then },
    Overwrite(DocId),
    Delete(PathBuf),
    Discard(Vec<PathBuf>),
    About,
    Extension(Question),
}

/// Seconds until a careful question listens to keys.
const CARE: f64 = 0.5;

impl Dialog {
    /// Whether it can appear while somebody types, and must not take that for an answer.
    fn is_careful(&self) -> bool {
        matches!(self, Self::Extension(_))
    }
}

/// The button that Enter presses in a careful question.
#[derive(Clone, Copy)]
struct Choice {
    button: usize,
    since: f64,
}

/// Lets the keys choose a button and press it. Enter alone cancels.
fn careful_keys(ui: &Ui, id: Id, count: usize) -> (usize, Option<usize>) {
    let (now, last) = (ui.input(|i| i.time), count - 1);
    let new = Choice {
        button: last,
        since: now,
    };
    let mut choice = ui.data_mut(|d| *d.get_temp_mut_or_insert_with(id, || new));
    let mut answer = None;
    ui.input_mut(|i| {
        let mut pressed = |key| i.consume_key(Modifiers::NONE, key);
        let (enter, escape) = (pressed(Key::Enter), pressed(Key::Escape));
        let forward = pressed(Key::Tab) | pressed(Key::ArrowRight);
        let back = pressed(Key::ArrowLeft) | i.consume_key(Modifiers::SHIFT, Key::Tab);
        if now - choice.since < CARE {
            return;
        }
        if i.events.iter().any(|e| matches!(e, Event::Text(_))) {
            // This is meant for something else, and so is an Enter right after it.
            choice = new;
        } else if forward {
            choice.button = (choice.button + 1) % count;
        } else if back {
            choice.button = (choice.button + last) % count;
        } else if escape {
            answer = Some(last);
        } else if enter {
            answer = Some(choice.button);
        }
    });
    ui.data_mut(|d| d.insert_temp(id, choice));
    (choice.button, answer)
}

pub struct Content {
    pub title: String,
    pub detail: String,
    /// The first button is the default unless [`Dialog::is_careful`], the last one is what Escape
    /// does.
    pub buttons: Vec<&'static str>,
}

impl App {
    fn dialog_content(&self, dialog: &Dialog) -> Content {
        let name = |id: &DocId| {
            self.docs
                .get(id)
                .map_or_else(String::new, |d| d.title().to_owned())
        };
        match dialog {
            Dialog::SaveChanges { docs, .. } => {
                let title = match docs.as_slice() {
                    [one] => format!("Do you want to save the changes you made to {}?", name(one)),
                    many => {
                        let names: Vec<String> = many.iter().take(8).map(name).collect();
                        format!(
                            "Do you want to save the changes to the following {} files?\n\n{}",
                            many.len(),
                            names.join("\n")
                        )
                    }
                };
                let save = if docs.len() > 1 { "Save All" } else { "Save" };
                Content {
                    title,
                    detail: "Your changes will be lost if you don't save them.".into(),
                    buttons: vec![save, "Don't Save", "Cancel"],
                }
            }
            Dialog::Overwrite(id) => Content {
                title: format!("{} has changed on disk.", name(id)),
                detail: "Another program changed the file after you opened it. Overwrite it with \
                         your version, or discard your changes and load the file from disk?"
                    .into(),
                buttons: vec!["Overwrite", "Load from Disk", "Cancel"],
            },
            Dialog::Delete(path) => Content {
                title: format!(
                    "Are you sure you want to delete '{}'?",
                    files::file_name(path)
                ),
                detail: "You can restore it from the trash.".into(),
                buttons: vec!["Move to Trash", "Cancel"],
            },
            Dialog::Discard(paths) => Content {
                title: match paths.as_slice() {
                    [one] => format!(
                        "Are you sure you want to discard changes in {}?",
                        files::file_name(one)
                    ),
                    many => format!(
                        "Are you sure you want to discard changes in {} files?",
                        many.len()
                    ),
                },
                detail: "This is irreversible for tracked files. Untracked files are moved to the \
                         trash."
                    .into(),
                buttons: vec!["Discard Changes", "Cancel"],
            },
            Dialog::About => Content {
                title: "Delta".into(),
                detail: format!(
                    "Version {}\nA native code editor written in Rust.\n\nIcons: Codicons (CC BY \
                     4.0) and Seti UI (MIT).\nFonts: Inter and Cascadia Mono (OFL).",
                    env!("CARGO_PKG_VERSION")
                ),
                buttons: vec!["OK"],
            },
            Dialog::Extension(question) => self.question_content(question),
        }
    }

    pub(super) fn show_dialog(&mut self, ui: &Ui) {
        let Some(dialog) = self.dialog.clone() else {
            return;
        };
        let theme = self.theme.clone();
        let content = self.dialog_content(&dialog);
        let screen = ui.ctx().content_rect();
        let width = 480.0_f32.min(screen.width() - 40.0);
        let layout = |text: &str, style: Text| {
            let mut job = egui::text::LayoutJob::default();
            job.append(text, 0.0, style.format());
            job.wrap.max_width = width - 84.0;
            ui.painter().layout_job(job)
        };
        let title = layout(
            &content.title,
            Text::new(theme.foreground).size(14.0).bold(),
        );
        let detail = layout(&content.detail, Text::new(theme.foreground));
        let (title_height, detail_height) = (title.size().y, detail.size().y);
        let height = 24.0 + title_height + 12.0 + detail_height + 26.0 + 28.0 + 16.0;

        let mut answer = None;
        let last = content.buttons.len() - 1;
        let mut default = 0;
        let choice = Id::new("dialog-choice");
        if dialog.is_careful() {
            (default, answer) = careful_keys(ui, choice, content.buttons.len());
        } else {
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::Enter) {
                    answer = Some(0);
                }
                if i.consume_key(Modifiers::NONE, Key::Escape) {
                    answer = Some(last);
                }
            });
        }
        // Keep keys away from whatever is behind the dialog.
        ui.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        Area::new(Id::new("dialog-backdrop"))
            .order(Order::Foreground)
            .fixed_pos(screen.min)
            .show(ui.ctx(), |ui| {
                let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
                draw::fill(ui.painter(), rect, Color32::from_black_alpha(80));
                let rect = Align2::CENTER_CENTER
                    .align_size_within_rect(vec2(width, height), screen)
                    .translate(vec2(0.0, -screen.height() * 0.1));
                let painter = ui.painter();
                draw::floating_box(painter, rect, 8, theme.widget_bg, &theme);
                let glyph = match dialog {
                    Dialog::About => codicon::INFO,
                    _ => codicon::WARNING,
                };
                let color = if matches!(dialog, Dialog::About) {
                    theme.info
                } else {
                    theme.warning
                };
                draw::icon(painter, rect.min + vec2(34.0, 36.0), glyph, 28.0, color);
                let x = rect.left() + 62.0;
                let y = rect.top() + 24.0;
                painter.galley(pos2(x, y), title, theme.foreground);
                painter.galley(pos2(x, y + title_height + 12.0), detail, theme.foreground);
                let mut right = rect.right() - 16.0;
                for (i, label) in content.buttons.iter().enumerate().rev() {
                    let w = Text::new(theme.foreground).width(painter, label) + 28.0;
                    let r =
                        Rect::from_min_size(pos2(right - w, rect.bottom() - 44.0), vec2(w, 28.0));
                    if draw::button(ui, r, label, i == default, &theme).clicked() {
                        answer = Some(i);
                    }
                    right -= w + 8.0;
                }
            });
        if let Some(answer) = answer {
            self.dialog = None;
            ui.data_mut(|d| d.remove::<Choice>(choice));
            if answer != last || matches!(dialog, Dialog::About | Dialog::Overwrite(_)) {
                self.answer(dialog, answer);
            }
        }
    }

    pub(super) fn answer(&mut self, dialog: Dialog, button: usize) {
        match dialog {
            Dialog::SaveChanges { docs, then } if button == 0 => self.save_then(docs, then),
            Dialog::SaveChanges { then, .. } => self.proceed(then),
            Dialog::Overwrite(id) if button == 0 => {
                if self.save_doc(id, true) {
                    self.saved(id);
                }
            }
            Dialog::Overwrite(id) => {
                // Whoever does not want to save does not want to quit afterwards either.
                self.pending_save = None;
                if button == 1
                    && let Some(Err(e)) = self.docs.get_mut(&id).map(|d| d.reload())
                {
                    self.error(format!("{e:#}"));
                }
            }
            Dialog::Delete(path) => {
                self.spawn(move || {
                    let result = trash::delete(&path).map_err(Into::into);
                    Some(super::app::Message::Trashed(path, result))
                });
            }
            Dialog::Discard(paths) => {
                let untracked: Vec<PathBuf> = self
                    .git
                    .iter()
                    .flat_map(|g| &g.unstaged)
                    .filter(|e| e.state == git::FileState::Untracked && paths.contains(&e.path))
                    .map(|e| e.path.clone())
                    .collect();
                let tracked: Vec<PathBuf> = paths
                    .into_iter()
                    .filter(|p| !untracked.contains(p))
                    .collect();
                self.git_job("discard", move |root| {
                    if !tracked.is_empty() {
                        git::discard(root, &tracked)?;
                    }
                    if !untracked.is_empty() {
                        trash::delete_all(&untracked)?;
                    }
                    Ok(())
                });
            }
            Dialog::About => {}
            Dialog::Extension(question) => self.answer_question(question, button),
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::{Context, RawInput};

    use super::*;

    /// Presses keys in a careful question with three buttons, at some time after it appeared.
    fn press(after: f64, events: &[Event]) -> Option<usize> {
        let ctx = Context::default();
        let mut answer = None;
        let frames = std::iter::once((0.0, None)).chain(events.iter().map(|e| (after, Some(e))));
        for (time, event) in frames {
            let input = RawInput {
                time: Some(time),
                events: event.cloned().into_iter().collect(),
                ..RawInput::default()
            };
            drop(ctx.run_ui(input, |ui| {
                answer = answer.or(careful_keys(ui, Id::new("test"), 3).1);
            }));
        }
        answer
    }

    #[test]
    fn typing_does_not_answer_careful_questions() {
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let (enter, tab) = (key(Key::Enter), key(Key::Tab));
        let text = Event::Text("a".to_owned());
        assert_eq!(
            press(0.1, std::slice::from_ref(&enter)),
            None,
            "too early to be meant"
        );
        assert_eq!(press(1.0, std::slice::from_ref(&enter)), Some(2), "cancels");
        assert_eq!(press(1.0, &[tab.clone(), enter.clone()]), Some(0));
        assert_eq!(press(1.0, &[key(Key::ArrowLeft), enter.clone()]), Some(1));
        assert_eq!(press(1.0, &[tab, text, enter]), None, "typed on");
        assert_eq!(press(1.0, &[key(Key::Escape)]), Some(2));
    }
}
