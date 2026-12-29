//! Keyboard shortcuts, and what every command and action does.

use std::path::{Path, PathBuf};

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, ViewportCommand};

use super::app::{Action, App, Message, SideView};
use super::commands::Cmd;
use super::dialog::{Dialog, Then};
use super::document::{DocId, Document, Reveal, Tab};
use super::editor_view::Clipboard;
use super::fonts;
use super::keymap::{self, Keymap, Stroke, When};
use super::panel::{PanelTab, ShellsFor};
use super::quick::Quick;
use super::snippets::Trigger;
use crate::core::buffer::{Buffer, Edit, Selection};
use crate::core::editing::{self, Comment, LineDir};
use crate::core::files;
use crate::core::git;
use crate::core::lang;
use crate::core::runner;
use crate::core::settings::{AutoSave, EXECUTOR_MAP, template, write_with_parents};
use crate::core::shell;

/// Edits that remove spaces and tabs at the end of lines.
pub fn trailing_whitespace(buffer: &Buffer) -> Vec<Edit> {
    (0..buffer.len_lines())
        .filter_map(|line| {
            let text = buffer.line_text(line);
            let kept = text.trim_end().chars().count();
            let len = text.chars().count();
            let start = buffer.line_start(line);
            (kept < len).then(|| Edit::new(start + kept..start + len, ""))
        })
        .collect()
}

const EDITOR_FONT: &str = "editor.fontFamily";
const TERMINAL_FONT: &str = "terminal.integrated.fontFamily";

fn is_modifier(key: Key) -> bool {
    matches!(
        key,
        Key::ShiftLeft
            | Key::ShiftRight
            | Key::ControlLeft
            | Key::ControlRight
            | Key::AltLeft
            | Key::AltRight
            | Key::SuperLeft
            | Key::SuperRight
    )
}

/// Where compiled programs and copies of unsaved files go.
fn build_dir() -> PathBuf {
    let cache = dirs::cache_dir().unwrap_or_else(std::env::temp_dir);
    cache.join("delta").join("run")
}

/// Deletes what was not run for a while. Every file that is run leaves a program there.
fn clean_build_dir(dir: &Path) {
    const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);
    for item in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let is_old = item.metadata().is_ok_and(|meta| {
            let age = meta.modified().ok().and_then(|at| at.elapsed().ok());
            meta.is_file() && age.is_some_and(|age| age > KEPT)
        });
        if is_old {
            // One that is running stays until the next time.
            drop(std::fs::remove_file(item.path()));
        }
    }
}

/// The keys of a command as `keybindings.json` writes them.
fn keymap_code(keymap: &Keymap, cmd: Cmd) -> String {
    keymap
        .binding(cmd)
        .map(keymap::Binding::code)
        .unwrap_or_default()
}

impl App {
    /// Finds bound keys among this frame's events, runs their commands and removes the events.
    pub(super) fn handle_shortcuts(&mut self) {
        if self.dialog.is_some() {
            return;
        }
        let focused = self.ctx.memory(|m| m.focused());
        let editor = self.active_tab().map(|t| Self::editor_id(t.id));
        let terminal = self.panel.active_terminal().map(Self::terminal_id);
        let in_terminal = focused.is_some() && focused == terminal;
        let in_editor = focused.is_some() && focused == editor;
        let in_quick = self.quick.is_some();
        let is_markdown = self.active_markdown().is_some();
        let chords = !in_quick && (!in_terminal || self.settings.terminal_chords);
        let allowed = |when: When, second: bool| match when {
            When::Always => true,
            // Once a chord has begun, the shell is not waiting for its second key.
            When::Workbench => !in_quick && (!in_terminal || second),
            When::Editor => in_editor,
            When::Markdown => in_editor && is_markdown,
            When::Terminal => in_terminal,
        };
        let keymap = &self.keymap;
        let mut commands = Vec::new();
        let mut chord = self.chord;
        let mut unknown = None;
        let mut swallow_text = false;
        let mut escaped = false;
        let mut pasted = self.pasted;
        let mut unheard = false;
        self.ctx.input_mut(|input| {
            // Cut comes without modifiers. Quick presses are over by the end of the frame.
            let has = |keys: [Key; 2]| {
                let mut events = input.events.iter();
                events.any(|e| matches!(e, Event::Key { key, .. } if keys.contains(key)))
            };
            let shift = input.modifiers.shift || has([Key::ShiftLeft, Key::ShiftRight]);
            let ctrl = input.modifiers.ctrl || has([Key::ControlLeft, Key::ControlRight]);
            input.events.retain(|event| {
                // With nothing to paste there is no event for pressing Ctrl+Shift+V, only for
                // letting it go.
                let is_unheard = matches!(
                    event,
                    Event::Key { key: Key::V, pressed: false, modifiers, .. }
                        if modifiers.ctrl && modifiers.shift && !pasted && chord.is_none()
                );
                // Programs in the terminal use Ctrl+V as well, to paste pictures for example.
                unheard |= matches!(
                    event,
                    Event::Key { key: Key::V, pressed: false, .. }
                        if ctrl && !shift && !pasted && chord.is_none()
                );
                match event {
                    Event::Paste(_) => pasted = true,
                    Event::Key {
                        key: Key::V,
                        pressed: false,
                        ..
                    } => pasted = false,
                    _ => {}
                }
                let (key, physical, mods) = match event {
                    Event::Key {
                        key,
                        physical_key,
                        pressed: true,
                        modifiers,
                        ..
                    } => (*key, *physical_key, *modifiers),
                    // The clipboard keys have events of their own.
                    Event::Copy if chord.is_some() => (Key::C, None, Modifiers::CTRL),
                    Event::Cut if chord.is_some() => (Key::X, None, Modifiers::CTRL),
                    Event::Cut if shift => (Key::X, None, Modifiers::CTRL | Modifiers::SHIFT),
                    Event::Paste(_) if chord.is_some() => (Key::V, None, Modifiers::CTRL),
                    // Elsewhere this pastes too.
                    Event::Paste(_) if ctrl && shift => {
                        (Key::V, None, Modifiers::CTRL | Modifiers::SHIFT)
                    }
                    _ if is_unheard => (Key::V, None, Modifiers::CTRL | Modifiers::SHIFT),
                    Event::Text(_) if swallow_text => {
                        swallow_text = false;
                        return false;
                    }
                    _ => return true,
                };
                // Pressing Ctrl for the second half of a chord is not a key of its own.
                if is_modifier(key) {
                    return true;
                }
                escaped |= key == Key::Escape;
                swallow_text = false;
                let pressed = |stroke: Stroke| stroke.matches(key, physical, mods);
                if let Some(first) = chord.take() {
                    // The second key may also have produced text.
                    swallow_text = true;
                    match keymap.find(Some(first), pressed, |when| allowed(when, true)) {
                        Some(command) => commands.push(command),
                        None => unknown = Some((first, Stroke { mods, key })),
                    }
                    return false;
                }
                if chords && let Some(first) = keymap.chord(pressed) {
                    chord = Some(first);
                    return false;
                }
                match keymap.find(None, pressed, |when| allowed(when, false)) {
                    Some(command) => {
                        commands.push(command);
                        // Alt and a letter also arrive as text.
                        swallow_text = mods.alt;
                        false
                    }
                    None => true,
                }
            });
        });
        (self.chord, self.pasted) = (chord, pasted);
        if unheard
            && in_terminal
            && !cfg!(windows)
            && let Some(terminal) = self.panel.terminal()
        {
            terminal.input(vec![0x16]);
        }
        if let Some((first, second)) = unknown {
            let (first, second) = (first.label(), second.label());
            self.note(format!(
                "The key combination ({first}, {second}) is not a command."
            ));
        }
        if escaped && self.zen.is_some() {
            const TWICE: Duration = Duration::from_millis(600);
            if self
                .escaped_at
                .replace(Instant::now())
                .is_some_and(|t| t.elapsed() < TWICE)
            {
                self.toggle_zen();
            }
        }
        for command in commands {
            self.run(command);
        }
    }

    /// Whether a command makes sense right now; others are greyed out.
    pub(super) fn is_enabled(&self, cmd: Cmd) -> bool {
        let doc = self.active_doc();
        let text = doc.is_some_and(|d| !d.binary);
        match cmd {
            Cmd::Undo => doc.is_some_and(|d| d.buffer.can_undo()),
            Cmd::Redo => doc.is_some_and(|d| d.buffer.can_redo()),
            Cmd::Revert => doc.is_some_and(|d| d.path.is_some() && d.is_dirty()),
            Cmd::CloseEditor
            | Cmd::CloseAll
            | Cmd::CloseOthers
            | Cmd::CloseGroup
            | Cmd::KeepEditor
            | Cmd::MoveEditorLeft
            | Cmd::MoveEditorRight
            | Cmd::EditorToNextGroup
            | Cmd::EditorToPreviousGroup
            | Cmd::AllEditors => self.active_tab().is_some(),
            Cmd::SelectAllMatches => self.find.open,
            Cmd::OpenPreview | Cmd::OpenPreviewAside => self.active_markdown().is_some(),
            Cmd::ShowSource => self.active_preview().is_some(),
            Cmd::NextSearchResult | Cmd::PreviousSearchResult => self.search.hits() > 0,
            Cmd::CloseFolder
            | Cmd::NewExplorerFile
            | Cmd::NewExplorerFolder
            | Cmd::RefreshExplorer
            | Cmd::CollapseExplorer => self.root.is_some(),
            Cmd::GoBack => !self.back.is_empty(),
            Cmd::GoForward => !self.forward.is_empty(),
            Cmd::ReopenClosed => !self.closed.is_empty(),
            Cmd::RunCode => doc.is_some_and(|d| self.can_run(d.lang)),
            Cmd::ConfigureRunner => text,
            Cmd::ClearInterpreter => self.has_selected_interpreter(),
            Cmd::StopCode => self.is_running(),
            Cmd::KillTerminal | Cmd::ClearTerminal | Cmd::NextTerminal | Cmd::PreviousTerminal => {
                self.panel.has_terminals()
            }
            Cmd::GitRefresh
            | Cmd::GitCommit
            | Cmd::GitStageAll
            | Cmd::GitUnstageAll
            | Cmd::GitCheckout
            | Cmd::GitPull
            | Cmd::GitPush => self.git.is_some(),
            Cmd::CopyPath
            | Cmd::CopyRelativePath
            | Cmd::RevealFile
            | Cmd::RevealInManager
            | Cmd::OpenInNewWindow => doc.is_some_and(|d| d.path.is_some()),
            Cmd::Save | Cmd::SaveAs | Cmd::ChangeLanguage | Cmd::ChangeEol | Cmd::ChangeIndent => {
                text
            }
            Cmd::Cut
            | Cmd::Copy
            | Cmd::Paste
            | Cmd::Find
            | Cmd::Replace
            | Cmd::FindNext
            | Cmd::FindPrevious
            | Cmd::FindSelectionNext
            | Cmd::FindSelectionPrevious
            | Cmd::ToggleComment
            | Cmd::AddComment
            | Cmd::RemoveComment
            | Cmd::BlockComment
            | Cmd::TriggerSuggest
            | Cmd::InsertSnippet
            | Cmd::SignatureHelp
            | Cmd::ShowHover
            | Cmd::GotoDefinition
            | Cmd::DefinitionAside
            | Cmd::GotoTypeDefinition
            | Cmd::GotoImplementation
            | Cmd::GotoReferences
            | Cmd::GotoSymbol
            | Cmd::RenameSymbol
            | Cmd::QuickFix
            | Cmd::Format
            | Cmd::FormatSelection
            | Cmd::ExpandSelection
            | Cmd::ShrinkSelection
            | Cmd::CursorsAtLineEnds
            | Cmd::CursorUndo
            | Cmd::SkipOccurrence
            | Cmd::ScrollLineUp
            | Cmd::ScrollLineDown
            | Cmd::ScrollPageUp
            | Cmd::ScrollPageDown
            | Cmd::SelectAll
            | Cmd::SelectLine
            | Cmd::CopyLineUp
            | Cmd::CopyLineDown
            | Cmd::MoveLineUp
            | Cmd::MoveLineDown
            | Cmd::CursorAbove
            | Cmd::CursorBelow
            | Cmd::NextOccurrence
            | Cmd::AllOccurrences
            | Cmd::DeleteLine
            | Cmd::LineBelow
            | Cmd::LineAbove
            | Cmd::IndentLines
            | Cmd::OutdentLines
            | Cmd::Uppercase
            | Cmd::Lowercase
            | Cmd::TrimWhitespace
            | Cmd::GotoLine
            | Cmd::GotoBracket
            | Cmd::RunSelection => text,
            _ => true,
        }
    }

    pub(super) fn run(&mut self, cmd: Cmd) {
        if !self.is_enabled(cmd) {
            return;
        }
        match cmd {
            Cmd::NewFile => self.new_untitled(),
            Cmd::NewWindow => self.new_window(None),
            Cmd::OpenFile => {
                let dialog = self.file_dialog("Open File");
                self.spawn(move || dialog.pick_files().map(Message::PickedFiles));
            }
            Cmd::OpenFolder => {
                let dialog = self.file_dialog("Open Folder");
                self.spawn(move || dialog.pick_folder().map(Message::PickedFolder));
            }
            Cmd::OpenRecent => self.quick = Some(Quick::recent(&self.state.recent)),
            Cmd::Save => {
                if let Some(id) = self.active_doc().map(|d| d.id) {
                    // The answer of the server saves the file.
                    if !(self.settings.format_on_save && self.format(false, true)) {
                        self.save_doc(id, false);
                    }
                }
            }
            Cmd::SaveAs => {
                if let Some(id) = self.active_doc().map(|d| d.id) {
                    self.pick_save_path(id);
                }
            }
            Cmd::SaveAll => {
                let dirty: Vec<DocId> = self
                    .docs
                    .values()
                    .filter(|d| d.is_dirty() && d.path.is_some())
                    .map(|d| d.id)
                    .collect();
                for id in dirty {
                    self.save_doc(id, false);
                }
            }
            Cmd::ToggleAutoSave => {
                let on = self.settings.auto_save != AutoSave::Off;
                self.set_setting(
                    "files.autoSave",
                    if on { "off" } else { "afterDelay" }.into(),
                );
            }
            Cmd::Revert => {
                let id = self.active_doc().map(|d| d.id);
                let result = id
                    .and_then(|id| self.docs.get_mut(&id))
                    .map(Document::reload);
                if let Some(Err(e)) = result {
                    self.error(format!("{e:#}"));
                }
            }
            Cmd::CloseEditor => {
                if let Some(id) = self.active_tab().map(|t| t.id) {
                    self.close_tabs(vec![id]);
                }
            }
            Cmd::CloseOthers => {
                if let Some(tab) = self.active_tab().map(|t| t.id) {
                    let group = self.active_group;
                    self.act(Action::CloseOthers { group, tab });
                }
            }
            Cmd::CloseSaved => {
                let tabs = self.groups[self.active_group]
                    .tabs
                    .iter()
                    .filter(|t| {
                        !t.doc()
                            .and_then(|d| self.docs.get(&d))
                            .is_some_and(Document::is_dirty)
                    })
                    .map(|t| t.id)
                    .collect();
                self.close_tabs(tabs);
            }
            Cmd::CloseAll => {
                let tabs = self
                    .groups
                    .iter()
                    .flat_map(|g| &g.tabs)
                    .map(|t| t.id)
                    .collect();
                self.close_tabs(tabs);
            }
            Cmd::ReopenClosed => {
                while let Some(path) = self.closed.pop() {
                    if path.is_file() {
                        self.open_path(&path, false);
                        break;
                    }
                }
            }
            Cmd::CloseGroup => {
                let tabs = self.groups[self.active_group]
                    .tabs
                    .iter()
                    .map(|t| t.id)
                    .collect();
                self.close_tabs(tabs);
            }
            Cmd::KeepEditor => {
                if let Some(tab) = self.groups[self.active_group].active_tab_mut() {
                    tab.preview = false;
                }
            }
            Cmd::CloseFolder => self.leave(Then::SwitchFolder(None)),
            Cmd::CloseWindow | Cmd::Quit => self.leave(Then::Quit),

            Cmd::Undo => self.edit(|doc, tab, _| tab.view.cursors.undo(&mut doc.buffer)),
            Cmd::Redo => self.edit(|doc, tab, _| tab.view.cursors.redo(&mut doc.buffer)),
            Cmd::Cut => {
                let mut out = (String::new(), false);
                self.edit(|doc, tab, _| out = tab.view.cursors.cut(&mut doc.buffer));
                self.copy_from_editor(out);
            }
            Cmd::Copy => {
                if let Some((doc, view)) = self.active_editor() {
                    let out = view.cursors.copy(&doc.buffer);
                    self.copy_from_editor(out);
                }
            }
            Cmd::Paste => {
                // The clipboard belongs to the window backend; it answers with a paste event.
                self.focus_editor();
                self.ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
            }
            Cmd::Find => self.open_find(false),
            Cmd::Replace => self.open_find(true),
            Cmd::FindNext => self.find_step(true),
            Cmd::FindPrevious => self.find_step(false),
            Cmd::FindSelectionNext => self.find_selection(true),
            Cmd::FindSelectionPrevious => self.find_selection(false),
            Cmd::SelectAllMatches => self.select_all_matches(),
            Cmd::NextSearchResult | Cmd::PreviousSearchResult => {
                if let Some(action) = self.search.step(cmd == Cmd::NextSearchResult) {
                    self.act(action);
                }
            }
            Cmd::FindInFiles | Cmd::ReplaceInFiles | Cmd::ShowSearch => {
                let selected = self.active_editor().and_then(|(doc, view)| {
                    let sel = view.cursors.primary();
                    let text = doc.buffer.slice(sel.range());
                    (!text.is_empty() && !text.contains('\n')).then_some(text)
                });
                if let Some(text) = selected {
                    self.search.query.text = text;
                    self.search.search_soon();
                }
                if cmd != Cmd::ShowSearch {
                    self.search.show_replace = cmd == Cmd::ReplaceInFiles;
                }
                self.show_side(SideView::Search);
            }
            Cmd::ToggleComment | Cmd::AddComment | Cmd::RemoveComment | Cmd::BlockComment => {
                let mut supported = true;
                self.edit(|doc, tab, cx| {
                    let (cursors, buffer) = (&mut tab.view.cursors, &mut doc.buffer);
                    supported = match cmd {
                        Cmd::AddComment => cursors.comment_lines(buffer, cx, Comment::Add),
                        Cmd::RemoveComment => cursors.comment_lines(buffer, cx, Comment::Remove),
                        Cmd::BlockComment => cursors.toggle_block_comment(buffer, cx),
                        _ => cursors.comment_lines(buffer, cx, Comment::Toggle),
                    };
                });
                if !supported {
                    self.note("This language has no such comments.");
                }
            }
            Cmd::TriggerSuggest => self.open_suggestions(Trigger::Explicit),
            Cmd::InsertSnippet => self.pick_snippet(),
            Cmd::SignatureHelp => self.ask_call(None),
            Cmd::ShowHover => self.show_hover_at_cursor(),
            Cmd::GotoDefinition
            | Cmd::DefinitionAside
            | Cmd::GotoTypeDefinition
            | Cmd::GotoImplementation
            | Cmd::GotoReferences => self.go_to(cmd),
            Cmd::GotoSymbol => self.list_symbols(),
            Cmd::WorkspaceSymbols => self.quick = Some(Quick::workspace_symbols()),
            Cmd::RenameSymbol => self.start_rename_symbol(),
            Cmd::QuickFix => self.ask_actions(),
            Cmd::Format | Cmd::FormatSelection => {
                self.format(cmd == Cmd::FormatSelection, false);
            }
            Cmd::NextProblem | Cmd::PreviousProblem => self.step_problem(cmd == Cmd::NextProblem),
            Cmd::ShowProblems => self.show_panel_tab(PanelTab::Problems),
            Cmd::RestartServers => self.restart_servers(),
            Cmd::ConfigureSnippets => self.configure_snippets(),

            Cmd::SelectAll => {
                if let Some((doc, view)) = self.active_editor() {
                    view.cursors.select_all(&doc.buffer);
                }
            }
            Cmd::SelectLine => self.edit(|doc, tab, _| tab.view.cursors.select_line(&doc.buffer)),
            Cmd::ExpandSelection => self.edit(|doc, tab, _| {
                let before = tab.view.cursors.clone();
                tab.view.cursors.expand(&doc.buffer);
                if !tab
                    .view
                    .expanded
                    .last()
                    .is_some_and(|(after, _)| after.all() == before.all())
                {
                    tab.view.expanded.clear();
                }
                tab.view.expanded.push((tab.view.cursors.clone(), before));
            }),
            Cmd::ShrinkSelection => self.edit(|_, tab, _| {
                if let Some((after, before)) = tab.view.expanded.pop()
                    && after.all() == tab.view.cursors.all()
                {
                    tab.view.cursors = before;
                }
            }),
            Cmd::CursorsAtLineEnds => {
                self.edit(|doc, tab, _| tab.view.cursors.carets_at_line_ends(&doc.buffer));
            }
            Cmd::CursorUndo => self.edit(|_, tab, _| tab.view.undo_cursors()),
            Cmd::SkipOccurrence => {
                self.edit(|doc, tab, _| tab.view.cursors.skip_occurrence(&doc.buffer))
            }
            Cmd::ScrollLineUp | Cmd::ScrollLineDown | Cmd::ScrollPageUp | Cmd::ScrollPageDown => {
                let height = self.editor_metrics.height;
                let page = (self.ctx.content_rect().height() * 0.6 / height).floor();
                let lines = match cmd {
                    Cmd::ScrollLineUp => -1.0,
                    Cmd::ScrollLineDown => 1.0,
                    Cmd::ScrollPageUp => -page,
                    _ => page,
                };
                if let Some((_, view)) = self.active_editor() {
                    view.scroll.y = (view.scroll.y + lines * height).max(0.0);
                }
            }
            Cmd::CopyLineUp => {
                self.edit(|doc, tab, _| tab.view.cursors.copy_lines(&mut doc.buffer, LineDir::Up))
            }
            Cmd::CopyLineDown => {
                self.edit(|doc, tab, _| tab.view.cursors.copy_lines(&mut doc.buffer, LineDir::Down))
            }
            Cmd::MoveLineUp => {
                self.edit(|doc, tab, _| tab.view.cursors.move_lines(&mut doc.buffer, LineDir::Up))
            }
            Cmd::MoveLineDown => {
                self.edit(|doc, tab, _| tab.view.cursors.move_lines(&mut doc.buffer, LineDir::Down))
            }
            Cmd::CursorAbove => self.edit(|doc, tab, cx| {
                tab.view
                    .cursors
                    .add_vertical(&doc.buffer, LineDir::Up, cx.indent.size);
            }),
            Cmd::CursorBelow => self.edit(|doc, tab, cx| {
                tab.view
                    .cursors
                    .add_vertical(&doc.buffer, LineDir::Down, cx.indent.size);
            }),
            Cmd::NextOccurrence => {
                self.edit(|doc, tab, _| tab.view.cursors.add_next_occurrence(&doc.buffer))
            }
            Cmd::AllOccurrences => {
                self.edit(|doc, tab, _| tab.view.cursors.select_all_occurrences(&doc.buffer))
            }
            Cmd::DeleteLine => {
                self.edit(|doc, tab, _| tab.view.cursors.delete_lines(&mut doc.buffer))
            }
            Cmd::LineBelow => self
                .edit(|doc, tab, _| tab.view.cursors.insert_line(&mut doc.buffer, LineDir::Down)),
            Cmd::LineAbove => {
                self.edit(|doc, tab, _| tab.view.cursors.insert_line(&mut doc.buffer, LineDir::Up))
            }
            Cmd::IndentLines => {
                self.edit(|doc, tab, cx| tab.view.cursors.indent_lines(&mut doc.buffer, cx))
            }
            Cmd::OutdentLines => {
                self.edit(|doc, tab, cx| tab.view.cursors.outdent_lines(&mut doc.buffer, cx))
            }
            Cmd::Uppercase => self.edit(|doc, tab, _| {
                tab.view
                    .cursors
                    .transform(&mut doc.buffer, str::to_uppercase)
            }),
            Cmd::Lowercase => self.edit(|doc, tab, _| {
                tab.view
                    .cursors
                    .transform(&mut doc.buffer, str::to_lowercase)
            }),
            Cmd::TrimWhitespace => self.edit(|doc, tab, _| {
                let edits = trailing_whitespace(&doc.buffer);
                tab.view.cursors.apply_edits(&mut doc.buffer, &edits);
            }),

            Cmd::CommandPalette => self.quick = Some(Quick::anything(">")),
            Cmd::ShowExplorer => self.show_side(SideView::Explorer),
            Cmd::ShowScm => self.show_side(SideView::Scm),
            Cmd::ShowExtensions => self.show_side(SideView::Extensions),
            Cmd::CheckExtensionUpdates => self.check_for_updates(true),
            Cmd::UpdateExtensions => self.update_all_extensions(),
            Cmd::ToggleSidebar => self.sidebar_visible = !self.sidebar_visible,
            Cmd::TogglePanel => {
                if self.panel.visible {
                    self.hide_panel();
                } else {
                    self.show_panel_tab(self.panel.tab);
                }
            }
            Cmd::MaximizePanel => {
                self.panel.maximized = !self.panel.maximized;
                self.panel.visible = true;
            }
            Cmd::ShowOutput => self.show_panel_tab(PanelTab::Output),
            Cmd::SplitEditor => self.split_editor(),
            Cmd::FocusFirstGroup => self.focus_group(0),
            Cmd::FocusSecondGroup => self.focus_group(1),
            Cmd::FocusThirdGroup => self.focus_group(2),
            Cmd::FocusLeftGroup => self.focus_side_group(false),
            Cmd::FocusRightGroup => self.focus_side_group(true),
            Cmd::MoveGroupLeft => self.move_group(false),
            Cmd::MoveGroupRight => self.move_group(true),
            Cmd::MoveEditorLeft => self.move_editor(false),
            Cmd::MoveEditorRight => self.move_editor(true),
            Cmd::EditorToPreviousGroup => self.move_editor_to_group(false),
            Cmd::EditorToNextGroup => self.move_editor_to_group(true),
            Cmd::RecentEditor => self.cycle_editors(true),
            Cmd::OldestEditor => self.cycle_editors(false),
            Cmd::AllEditors => self.quick = Some(Quick::editors(self.open_editors())),
            Cmd::ZenMode => self.toggle_zen(),
            Cmd::NextEditor | Cmd::PreviousEditor => {
                let group = &mut self.groups[self.active_group];
                let n = group.tabs.len();
                if n > 0 {
                    let step = if cmd == Cmd::NextEditor { 1 } else { n - 1 };
                    group.activate((group.active + step) % n);
                    self.focus_editor();
                    self.reveal_active_in_explorer();
                }
            }
            Cmd::OpenPreview => self.open_preview(false),
            Cmd::OpenPreviewAside => self.open_preview(true),
            Cmd::ShowSource => {
                if let Some(doc) = self.active_preview() {
                    self.show_doc(doc, false);
                }
            }
            Cmd::ToggleWordWrap => {
                let value = if self.settings.word_wrap { "off" } else { "on" };
                self.set_setting("editor.wordWrap", value.into());
            }
            Cmd::ToggleMinimap => {
                let on = !self.settings.minimap;
                self.set_setting("editor.minimap.enabled", on.into());
            }
            Cmd::ZoomIn => self.zoom(self.settings.zoom_level + 0.5),
            Cmd::ZoomOut => self.zoom(self.settings.zoom_level - 0.5),
            Cmd::ZoomReset => self.zoom(0.0),
            Cmd::FullScreen => {
                let on = self.ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                self.ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!on));
            }
            Cmd::Welcome => self.open_welcome(),
            Cmd::About => self.dialog = Some(Dialog::About),

            Cmd::QuickOpen => self.quick = Some(Quick::anything("")),
            Cmd::GotoLine => self.quick = Some(Quick::anything(":")),
            Cmd::GotoBracket => self.edit(|doc, tab, _| {
                let head = tab.view.cursors.primary().head;
                if let Some((_, partner)) = editing::matching_bracket(&doc.buffer, head) {
                    tab.view.cursors.set(Selection::caret(partner));
                }
            }),
            Cmd::GoBack => self.travel(true),
            Cmd::GoForward => self.travel(false),

            Cmd::ToggleTerminal => self.toggle_terminal(),
            Cmd::NewTerminal => self.new_terminal(false, None),
            Cmd::NewTerminalWithProfile => self.list_shells(ShellsFor::Terminal),
            Cmd::SplitTerminal => self.new_terminal(true, None),
            Cmd::KillTerminal => {
                if let Some(id) = self.panel.active_terminal() {
                    self.kill_terminal(id);
                }
            }
            Cmd::ClearTerminal => {
                if let Some(terminal) = self.panel.terminal() {
                    terminal.clear();
                }
            }
            Cmd::NextTerminal | Cmd::PreviousTerminal => {
                self.panel.step(cmd == Cmd::NextTerminal);
                self.focus_terminal();
            }
            Cmd::RunSelection => {
                let text = self
                    .active_editor()
                    .map(|(doc, view)| view.cursors.copy(&doc.buffer).0);
                if !self.panel.has_terminals() {
                    self.new_terminal(false, None);
                }
                let id = self.panel.active_terminal();
                if let (Some(text), Some(terminal)) = (text, id.and_then(|id| self.panel.find(id)))
                {
                    terminal.submit(text.trim_end());
                }
                self.panel.visible = true;
                self.panel.tab = PanelTab::Terminal;
            }

            Cmd::RunCode => self.run_active(),
            Cmd::StopCode => {
                let id = self.run_terminal;
                if let Some(terminal) = id.and_then(|id| self.panel.find(id)) {
                    terminal.write(vec![0x03]);
                }
            }
            Cmd::ConfigureRunner => self.configure_runner(),

            Cmd::OpenSettings => self.open_settings(),
            Cmd::Shortcuts => self.quick = Some(Quick::shortcuts(&self.keymap)),
            Cmd::ShortcutsFile => {
                self.open_keybindings();
            }
            Cmd::DefaultShortcuts => {
                self.new_untitled();
                if let Some((doc, view)) = self.active_editor() {
                    doc.buffer = Buffer::from_text(&Keymap::listing());
                    doc.set_language(lang::by_id("jsonc"));
                    view.cursors.set(Selection::caret(0));
                }
            }
            Cmd::ColorTheme => {
                self.pick_theme(None);
            }
            Cmd::FileIconTheme => self.pick_icon_theme(None),
            Cmd::EditorFont | Cmd::TerminalFont => {
                let key = if cmd == Cmd::EditorFont {
                    EDITOR_FONT
                } else {
                    TERMINAL_FONT
                };
                // Going through all installed fonts takes a moment.
                self.spawn(move || Some(Message::FontFamilies(key, fonts::monospace_families())));
            }
            Cmd::EditorFontSize | Cmd::TerminalFontSize => {
                let (key, hint, current) = if cmd == Cmd::EditorFontSize {
                    (
                        "editor.fontSize",
                        "Select Editor Font Size",
                        self.settings.font_size,
                    )
                } else {
                    let size = self.settings.terminal_font_size;
                    (
                        "terminal.integrated.fontSize",
                        "Select Terminal Font Size",
                        size,
                    )
                };
                let options = (8..=32).map(|n| (n.to_string(), n.into())).collect();
                let current = (current.round() as i32).into();
                self.quick = Some(Quick::setting(key, hint, options, &current));
            }
            Cmd::ToggleLigatures => {
                let on = !self.settings.font_ligatures;
                self.set_setting("editor.fontLigatures", on.into());
            }
            Cmd::SelectShell => self.list_shells(ShellsFor::Default),
            Cmd::ToggleTheme => self.toggle_theme(),
            Cmd::SelectInterpreter => self.find_interpreters(),
            Cmd::ClearInterpreter => self.select_interpreter(None),

            Cmd::ChangeLanguage => {
                self.quick = self.active_doc().map(|d| Quick::languages(d.lang.id));
            }
            Cmd::ChangeEol => self.quick = Some(Quick::eols()),
            Cmd::ChangeIndent => self.quick = Some(Quick::indents()),

            Cmd::NewExplorerFile | Cmd::NewExplorerFolder => {
                if let Some(dir) = self.explorer.target_dir() {
                    self.sidebar_visible = true;
                    self.side_view = SideView::Explorer;
                    self.explorer.start_new(dir, cmd == Cmd::NewExplorerFolder);
                }
            }
            Cmd::RefreshExplorer => {
                self.explorer.refresh();
                self.refresh_index();
                self.refresh_git();
            }
            Cmd::CollapseExplorer => self.explorer.collapse_all(),
            Cmd::CopyPath | Cmd::CopyRelativePath => {
                if let Some(path) = self.active_doc().and_then(|d| d.path.clone()) {
                    let relative = self.root.as_ref().and_then(|r| path.strip_prefix(r).ok());
                    let shown = match relative {
                        Some(relative) if cmd == Cmd::CopyRelativePath => relative,
                        _ => &path,
                    };
                    self.ctx.copy_text(shown.display().to_string());
                }
            }
            Cmd::RevealInManager => {
                let path = self.active_doc().and_then(|d| d.path.clone());
                if let Some(folder) = path.as_deref().and_then(Path::parent) {
                    self.act(Action::RevealInManager(folder.to_path_buf()));
                }
            }
            Cmd::OpenInNewWindow => {
                if let Some(path) = self.active_doc().and_then(|d| d.path.clone()) {
                    self.new_window(Some(&path));
                }
            }
            Cmd::RevealFile => {
                self.sidebar_visible = true;
                self.side_view = SideView::Explorer;
                self.reveal_active_in_explorer();
            }

            Cmd::GitRefresh => self.refresh_git(),
            Cmd::GitCommit => self.commit(),
            Cmd::GitStageAll => {
                self.git_job("stage", |root| git::stage(root, &[root.to_path_buf()]));
            }
            Cmd::GitUnstageAll => {
                self.git_job("unstage", |root| git::unstage(root, &[root.to_path_buf()]));
            }
            Cmd::GitCheckout => {
                if let Some(root) = self.git.as_ref().map(|g| g.root.clone()) {
                    self.spawn(move || Some(Message::Branches(git::branches(&root))));
                }
            }
            Cmd::GitPull => self.git_job("pull", |root| {
                git::run(root, &["pull", "--ff-only"]).map(drop)
            }),
            Cmd::GitPush => self.git_job("push", |root| git::run(root, &["push"]).map(drop)),
        }
    }

    // ----- running code -------------------------------------------------------------------------

    /// Whether there is a command to run files of this language.
    pub(super) fn can_run(&self, lang: &lang::Language) -> bool {
        match self.settings.runner_commands.get(lang.id) {
            Some(command) => !command.trim().is_empty(),
            None => runner::default_command(lang.id).is_some(),
        }
    }

    /// Whether the code runner's last program is still running.
    pub(super) fn is_running(&self) -> bool {
        let terminal = self.run_terminal.and_then(|id| self.panel.get(id));
        let is_running = terminal.is_some_and(|t| !t.is_idle());
        if is_running && cfg!(windows) {
            // There, the terminal only looks from time to time and may see the end too late.
            self.ctx.request_repaint_after(Duration::from_millis(300));
        }
        is_running
    }

    fn run_active(&mut self) {
        let Some(doc) = self.active_doc() else { return };
        let (id, lang) = (doc.id, doc.lang);
        let path = match doc.path.clone() {
            Some(path) => {
                let save = self.settings.runner_saves_file && (doc.is_dirty() || !path.exists());
                // Saving can fail, or first ask about a conflict.
                if save && !self.save_doc(id, false) {
                    return;
                }
                path
            }
            None => {
                // Not saved anywhere yet: run a copy.
                let ext = lang.extensions.first().copied().unwrap_or("txt");
                let path = build_dir().join(format!("{}.{ext}", doc.title()));
                let text = doc.buffer.rope().to_string();
                let written = std::fs::create_dir_all(build_dir())
                    .map_err(Into::into)
                    .and_then(|()| files::write(&path, &text));
                if let Err(e) = written {
                    return self.error(format!("{e:#}"));
                }
                path
            }
        };
        self.run_file(&path, lang);
    }

    fn run_file(&mut self, path: &Path, lang: &'static lang::Language) {
        let build_dir = build_dir();
        // A program that still runs would get the command line as its input.
        let free = self
            .run_terminal
            .filter(|id| self.panel.get(*id).is_some_and(|t| t.is_idle()));
        let dialect = match free.and_then(|id| self.panel.get(id)) {
            Some(terminal) => terminal.dialect,
            None => shell::find(&self.settings.terminal_shell).dialect(),
        };
        let python = self.chosen_interpreter();
        let target = runner::Target {
            file: path,
            root: self.root.as_deref(),
            build_dir: &build_dir,
            python: python.as_deref(),
            dialect,
        };
        let Some(line) = runner::command(lang, &self.settings.runner_commands, &target) else {
            return self.error(format!("There is no command to run {} files.", lang.name));
        };
        if let Err(e) = std::fs::create_dir_all(&build_dir) {
            return self.error(format!("could not create {}: {e}", build_dir.display()));
        }
        if !std::mem::replace(&mut self.cleaned_builds, true) {
            self.spawn(move || {
                clean_build_dir(&build_dir);
                None
            });
        }
        let (focus, want_focus) = (self.focus, self.want_focus);
        match free {
            Some(id) => self.panel.activate(id),
            None => {
                let before = self.panel.active_terminal();
                self.new_terminal(false, None);
                self.run_terminal = self.panel.active_terminal();
                if self.run_terminal == before {
                    return;
                }
            }
        }
        self.panel.visible = true;
        self.panel.tab = PanelTab::Terminal;
        if self.settings.runner_keeps_focus {
            (self.focus, self.want_focus) = (focus, want_focus);
        } else {
            self.focus_terminal();
        }
        let clear = self.settings.runner_clears_terminal && free.is_some();
        self.log("run", &line);
        if let Some(terminal) = self.run_terminal.and_then(|id| self.panel.find(id)) {
            if clear {
                terminal.clear();
            }
            terminal.submit(&line);
        }
    }

    /// Opens the settings with the command for the current language in them, ready to change.
    fn configure_runner(&mut self) {
        let Some(lang) = self.active_doc().map(|d| d.lang.id) else {
            return;
        };
        if !self.settings.runner_commands.contains_key(lang) {
            let default = runner::default_command(lang);
            let mut commands = self.settings.runner_commands.clone();
            commands.insert(
                lang.to_owned(),
                default
                    .unwrap_or("cd $dir && your-command $fileName")
                    .to_owned(),
            );
            let text = match self.paths.settings_to_edit() {
                Ok(text) => text,
                Err(e) => return self.error(format!("{e:#}")),
            };
            match crate::core::settings::add_runner_command(&text, lang, &commands[lang]) {
                Some(text) => {
                    if let Err(e) = self.paths.write_settings(&text) {
                        return self.error(format!("{e:#}"));
                    }
                    self.reload_settings();
                    self.check_disk();
                }
                None => return self.error(format!("Could not find a place for {EXECUTOR_MAP}.")),
            }
        }
        self.open_settings();
        let at = self.active_editor().and_then(|(doc, _)| {
            let text = doc.buffer.rope().to_string();
            let live = |line: &&str| !line.trim_start().starts_with("//");
            let map = text
                .lines()
                .position(|l| live(&l) && l.contains(EXECUTOR_MAP))?;
            let key = format!("\"{lang}\"");
            let line = text
                .lines()
                .skip(map)
                .position(|l| live(&l) && l.contains(&key))?;
            Some(map + line + 1)
        });
        if let Some(line) = at {
            self.goto(line, 1);
        }
    }

    fn open_settings(&mut self) {
        if !self.paths.settings.exists()
            && let Err(e) = self.paths.write_settings(&template())
        {
            return self.error(format!("{e:#}"));
        }
        let path = self.paths.settings.clone();
        self.open_path(&path, false);
    }

    fn open_keybindings(&mut self) -> bool {
        let path = self.paths.keybindings.clone();
        if !path.exists()
            && let Err(e) = write_with_parents(&path, keymap::TEMPLATE)
        {
            self.error(format!("{e:#}"));
            return false;
        }
        self.open_path(&path, false)
    }

    /// Starts a rule for a command in `keybindings.json`, with its key selected.
    fn bind_key(&mut self, cmd: Cmd) {
        let usual = keymap_code(&self.keymap, cmd);
        if !self.open_keybindings() {
            return;
        }
        if let Some((doc, view)) = self.active_editor() {
            let text = keymap::add_rule(&doc.buffer.rope().to_string(), &usual, cmd);
            let rule = text.rfind("{ \"key\"").unwrap_or(0);
            let key = text[..rule].chars().count() + "{ \"key\": \"".len();
            view.cursors.select_all(&doc.buffer);
            view.cursors.insert(&mut doc.buffer, &text);
            view.cursors
                .set(Selection::new(key, key + usual.chars().count()));
            view.reveal(Reveal::Center);
        }
        self.note("Type the new keys, then save the file.");
    }

    /// Shows the installed fonts once they are known.
    pub(super) fn pick_font(&mut self, key: &'static str, names: Vec<String>) {
        let (hint, current) = if key == EDITOR_FONT {
            ("Select Editor Font", &self.settings.font_family)
        } else {
            ("Select Terminal Font", &self.settings.terminal_font_family)
        };
        let options = names.into_iter().map(|n| (n.clone(), n.into())).collect();
        let current = current.as_str().into();
        self.quick = Some(Quick::setting(key, hint, options, &current));
    }

    /// Runs an editing command on the active editor and keeps its cursor in view.
    fn edit(&mut self, f: impl FnOnce(&mut Document, &mut Tab, &editing::EditContext)) {
        let time = self.ctx.input(|i| i.time);
        let Some(tab) = self
            .groups
            .get_mut(self.active_group)
            .and_then(|g| g.active_tab_mut())
        else {
            return;
        };
        let Some(doc) = tab.doc().and_then(|id| self.docs.get_mut(&id)) else {
            return;
        };
        let cx = doc.edit_context(&self.settings);
        let before = doc.buffer.version();
        f(doc, tab, &cx);
        if doc.buffer.version() != before {
            tab.preview = false;
        }
        tab.view.suggest = None;
        tab.view.active_at = time;
        tab.view.reveal(Reveal::Minimal);
        tab.view.note_cursors(doc.buffer.version());
    }

    fn copy_from_editor(&mut self, (text, lines): (String, bool)) {
        if !text.is_empty() {
            self.clipboard = Clipboard {
                text: text.clone(),
                lines,
            };
            self.ctx.copy_text(text);
        }
    }

    fn zoom(&mut self, level: f32) {
        let level = level.clamp(-3.0, 6.0);
        self.set_setting("window.zoomLevel", f64::from(level).into());
    }

    fn file_dialog(&self, title: &str) -> rfd::FileDialog {
        let dialog = rfd::FileDialog::new().set_title(title);
        let folder = self.root.clone().or_else(dirs::home_dir);
        match folder {
            Some(folder) => dialog.set_directory(folder),
            None => dialog,
        }
    }

    fn new_window(&mut self, file: Option<&Path>) {
        let result = std::env::current_exe().and_then(|exe| {
            std::process::Command::new(exe)
                .arg("--new-window")
                .args(file)
                .spawn()
        });
        match result {
            // Reap the child when it ends, so it does not linger as a zombie.
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(e) => self.error(format!("could not open a new window: {e}")),
        }
    }

    /// Opens a folder or an address with the program that the desktop has for it.
    fn open_outside(&mut self, what: &std::ffi::OsStr) {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        };
        match std::process::Command::new(opener).arg(what).spawn() {
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(e) => self.error(format!("could not run {opener}: {e}")),
        }
    }

    pub(super) fn act(&mut self, action: Action) {
        match action {
            Action::Run(cmd) => self.run(cmd),
            Action::Open { path, preview } => {
                self.open_path(&path, preview);
            }
            Action::OpenAt {
                path,
                line,
                columns,
                preview,
            } => {
                if self.open_path(&path, preview)
                    && let Some((doc, view)) = self.active_editor()
                {
                    let line = line.min(doc.buffer.len_lines() - 1);
                    let start = doc.buffer.line_start(line);
                    let len = doc.buffer.line_len(line);
                    let sel = Selection::new(
                        start + columns.start.min(len),
                        start + columns.end.min(len),
                    );
                    view.cursors.set(sel);
                    view.reveal(Reveal::Center);
                }
            }
            Action::OpenToSide(path) => {
                if self.active_tab().is_some() {
                    self.split_editor();
                }
                let split = self.active_tab().map(|t| t.id);
                if self.open_path(&path, false)
                    && let Some(id) = split
                    && self.active_tab().map(|t| t.id) != Some(id)
                {
                    // Only the requested file belongs in the new group.
                    self.close_tabs_now(&[id]);
                }
            }
            Action::OpenFolder(path) => {
                if path.is_dir() {
                    self.leave(Then::SwitchFolder(Some(path)));
                } else {
                    self.state.recent.retain(|p| *p != path);
                    self.error(format!("{} does not exist anymore.", path.display()));
                }
            }
            Action::ActivateTab { group, index } => {
                self.push_place();
                self.active_group = group;
                self.groups[group].activate(index);
                self.focus_editor();
                self.reveal_active_in_explorer();
            }
            Action::CloseTab(tab) => self.close_tabs(vec![tab]),
            Action::CloseOthers { group, tab } => {
                let tabs = self.groups[group]
                    .tabs
                    .iter()
                    .map(|t| t.id)
                    .filter(|t| *t != tab);
                let tabs = tabs.collect();
                self.close_tabs(tabs);
            }
            Action::CloseRight { group, tab } => {
                let tabs = self.groups[group]
                    .tabs
                    .iter()
                    .map(|t| t.id)
                    .skip_while(|t| *t != tab)
                    .skip(1)
                    .collect();
                self.close_tabs(tabs);
            }
            Action::PinTab { group, tab } => {
                if let Some(tab) = self.groups[group].tabs.iter_mut().find(|t| t.id == tab) {
                    tab.preview = false;
                }
            }
            Action::NewFileIn(dir) => self.explorer.start_new(dir, false),
            Action::NewFolderIn(dir) => self.explorer.start_new(dir, true),
            Action::Rename(path) => self.explorer.start_rename(path),
            Action::Delete(path) => self.dialog = Some(Dialog::Delete(path)),
            Action::CopyText(text) => self.ctx.copy_text(text),
            Action::RevealInManager(path) => self.open_outside(path.as_os_str()),
            Action::TerminalAt(path) => self.new_terminal(false, Some(path)),
            Action::FindInFolder(path) => {
                let root = self.root.clone().unwrap_or_default();
                self.search
                    .search_in(path.strip_prefix(&root).unwrap_or(&path));
                self.show_side(SideView::Search);
            }
            Action::Goto { line, column } => self.goto(line, column),
            Action::SetLanguage(id) => {
                if let Some((doc, _)) = self.active_editor() {
                    doc.set_language(lang::by_id(id));
                }
            }
            Action::SetEol(eol) => {
                if let Some((doc, _)) = self.active_editor()
                    && doc.buffer.eol != eol
                {
                    doc.buffer.eol = eol;
                    doc.buffer.mark_unsaved();
                }
            }
            Action::SetIndent(indent) => {
                if let Some((doc, _)) = self.active_editor() {
                    doc.indent = indent;
                }
            }
            Action::SetTheme(name) => self.choose_theme(&name),
            Action::SetIconTheme(id) => self.choose_icon_theme(&id),
            Action::Extension(request) => self.act_on_extension(request),
            Action::OpenLink(address) => self.open_link(address),
            Action::SetSetting(key, value) => self.set_setting(key, value),
            Action::SelectInterpreter(path) => self.select_interpreter(Some(path)),
            Action::NewTerminal(shell) => self.start_terminal(&shell, false, None),
            Action::BrowseInterpreter => {
                self.browse_interpreter(self.file_dialog("Select Python interpreter"));
            }
            Action::RunFile(path) => {
                let open = self.docs.values().find(|d| d.path.as_ref() == Some(&path));
                let open = open.map(|d| (d.id, d.lang, d.is_dirty()));
                if let Some((id, _, true)) = open
                    && self.settings.runner_saves_file
                    && !self.save_doc(id, false)
                {
                    return;
                }
                let lang = open.map_or_else(|| lang::detect(Some(&path), ""), |(_, l, _)| l);
                self.run_file(&path, lang);
            }
            Action::Checkout(branch) => {
                self.git_job("checkout", move |root| {
                    git::run(root, &["checkout", "-q", &branch, "--"]).map(drop)
                });
            }
            Action::BindKey(cmd) => self.bind_key(cmd),
            Action::RenameSymbol(name) => self.rename_symbol(&name),
            Action::Fix(server, action, versions) => {
                self.run_code_action(server, &action, &versions);
            }
            Action::InsertSnippet(body) => self.insert_snippet(&body),
            Action::EditSnippets { path, language } => self.edit_snippets(&path, language),
            Action::CreateBranch(name) if name.is_empty() => self.quick = Some(Quick::new_branch()),
            Action::CreateBranch(name) => {
                self.git_job("create branch", move |root| {
                    git::run(root, &["check-ref-format", "--branch", &name])
                        .map_err(|_| anyhow::anyhow!("'{name}' is not a valid branch name"))?;
                    git::run(root, &["checkout", "-q", "-b", &name]).map(drop)
                });
            }
            Action::Stage(paths) => self.git_job("stage", move |root| git::stage(root, &paths)),
            Action::Unstage(paths) => {
                self.git_job("unstage", move |root| git::unstage(root, &paths))
            }
            Action::Discard(paths) => self.confirm_discard(paths),
            Action::OpenDiff { path, staged } => self.open_diff(&path, staged),
            Action::TerminalCopy => {
                if let Some(text) = self.panel.terminal().and_then(|t| t.selected_text()) {
                    self.ctx.copy_text(text);
                }
                self.focus_terminal();
            }
            Action::TerminalPaste => {
                self.focus_terminal();
                self.paste_to_terminal = true;
                self.ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
            }
            Action::FocusEditor => self.focus_editor(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_whitespace_is_found() {
        let mut buffer = Buffer::from_text("a  \nb\n\t\n");
        let edits = trailing_whitespace(&buffer);
        assert_eq!(edits.len(), 2);
        buffer.apply(&edits, &[], &[], crate::core::buffer::EditKind::Other);
        assert_eq!(buffer.rope().to_string(), "a\nb\n\n");
    }

    #[test]
    fn old_programs_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let [old, new] = ["old", "new"].map(|name| dir.path().join(name));
        std::fs::write(&old, "").unwrap();
        std::fs::write(&new, "").unwrap();
        std::fs::create_dir(dir.path().join("folder")).unwrap();
        let long_ago = std::time::SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60);
        let file = std::fs::File::options().write(true).open(&old).unwrap();
        file.set_modified(long_ago).unwrap();
        clean_build_dir(dir.path());
        assert!(!old.exists() && new.exists() && dir.path().join("folder").exists());
    }
}
