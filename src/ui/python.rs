//! The Python interpreter: which one is in use, and selecting another.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::app::{Action, App, Message};
use super::quick::Quick;
use crate::core::files;
use crate::core::platform::VENV_PYTHON;
use crate::core::python::{self, Activation, Interpreter};
use crate::core::shell::Shell;

/// How long an environment that changes is left alone, as creating one takes several steps.
const SETTLE: Duration = Duration::from_secs(1);

/// Files that share an interpreter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The folder of the file.
    folder: PathBuf,
    /// The folder that is open.
    root: Option<PathBuf>,
}

#[derive(Default)]
pub struct Python {
    /// What was found last, and for which files. Without a place, it is not true anymore, but still
    /// shown until the new one is known.
    found: Option<(Option<Place>, Option<Interpreter>)>,
    /// Whether a thread is looking.
    is_looking: bool,
    /// When an environment appeared, changed or vanished.
    changed: Option<Instant>,
}

impl Python {
    pub fn files_changed(&mut self, paths: &[PathBuf]) {
        if paths.iter().any(|path| python::is_of_environment(path)) {
            self.changed = Some(Instant::now());
        }
    }
}

impl App {
    /// The folder of the active file, if that is Python.
    fn python_folder(&self) -> Option<PathBuf> {
        let doc = self.active_doc().filter(|doc| doc.lang.id == "python")?;
        let folder = doc.path.as_deref().and_then(Path::parent);
        let folder = folder.map(Path::to_path_buf).or_else(|| self.root.clone());
        Some(folder.unwrap_or_default())
    }

    /// The interpreter that the user decided for, here or in the settings. Without one, an
    /// environment near the file is used, or the interpreter of the system.
    pub(super) fn chosen_interpreter(&self) -> Option<PathBuf> {
        self.selected_interpreter().or_else(|| {
            python::from_setting(&self.settings.python_interpreter, self.root.as_deref())
        })
    }

    /// The one that was selected for the open folder.
    fn selected_interpreter(&self) -> Option<PathBuf> {
        let folder = self.root.clone().unwrap_or_default();
        let selected = self.state.interpreters.get(&folder);
        selected.filter(|path| path.is_file()).cloned()
    }

    pub(super) fn has_selected_interpreter(&self) -> bool {
        let folder = self.root.clone().unwrap_or_default();
        self.state.interpreters.contains_key(&folder)
    }

    /// Looks up the interpreter of the active file when that is not known.
    pub(super) fn update_interpreter(&mut self) {
        let Some(folder) = self.python_folder().filter(|_| !self.python.is_looking) else {
            return;
        };
        let place = Place {
            folder,
            root: self.root.clone(),
        };
        let found = self.python.found.as_ref();
        if found.is_some_and(|(known, _)| known.as_ref() == Some(&place)) {
            let Some(changed) = self.python.changed else {
                return;
            };
            if let Some(rest) = SETTLE.checked_sub(changed.elapsed()) {
                return self.ctx.request_repaint_after(rest);
            }
        }
        self.python.changed = None;
        self.python.is_looking = true;
        let chosen = self.chosen_interpreter();
        self.spawn(move || {
            let found = python::used(chosen, &place.folder, place.root.as_deref());
            Some(Message::Interpreter(place, found))
        });
    }

    pub(super) fn interpreter_found(&mut self, place: Place, found: Option<Interpreter>) {
        self.python.is_looking = false;
        let place = Some(place);
        let before = self.python.found.as_ref();
        let has_changed = before.is_some_and(|(known, old)| *known == place && *old != found);
        self.python.found = Some((place, found));
        if has_changed {
            // An environment was created or deleted.
            self.stop_servers_with(|spec| spec.uses_python);
        }
    }

    /// Called when another interpreter was chosen.
    pub(super) fn interpreter_changed(&mut self) {
        if let Some((place, _)) = &mut self.python.found {
            *place = None;
        }
        self.stop_servers_with(|spec| spec.uses_python);
        // The next program gets a terminal with the right environment.
        if !self.is_running() {
            self.run_terminal = None;
        }
    }

    /// Text and hint for the status bar.
    pub(super) fn interpreter_status(&self) -> Option<(String, String)> {
        self.python_folder()?;
        let (_, found) = self.python.found.as_ref()?;
        Some(match found {
            Some(python) => (python.label(), files::tildify(&python.path)),
            None => (
                "Select Interpreter".to_owned(),
                "No Python interpreter was found".to_owned(),
            ),
        })
    }

    // ----- selecting one -------------------------------------------------------------------------

    pub(super) fn find_interpreters(&self) {
        let (chosen, root) = (self.chosen_interpreter(), self.root.clone());
        let folder = self.python_folder().or_else(|| root.clone());
        self.spawn(move || {
            let mut all = python::find(root.as_deref(), folder.as_deref());
            let used = python::used(chosen, &folder.unwrap_or_default(), root.as_deref());
            let used = used.map(|used| {
                let same = all
                    .iter()
                    .position(|i| python::is_same(&i.path, &used.path));
                same.unwrap_or_else(|| {
                    all.insert(0, used);
                    0
                })
            });
            Some(Message::Interpreters(all, used))
        });
    }

    pub(super) fn show_interpreters(&mut self, all: &[Interpreter], used: Option<usize>) {
        let entries = all.iter().enumerate().map(|(i, python)| {
            let inside = self.root.as_ref().and_then(|root| {
                let inside = python.path.strip_prefix(root).ok()?;
                Some(Path::new(".").join(inside).display().to_string())
            });
            let mut detail = inside.unwrap_or_else(|| files::tildify(&python.path));
            if used == Some(i) {
                detail.push_str("  (current)");
            }
            let label = format!("Python {}", python.label());
            (
                label,
                detail,
                Action::SelectInterpreter(python.path.clone()),
            )
        });
        self.quick = Some(Quick::interpreters(entries.collect(), used.unwrap_or(0)));
    }

    pub(super) fn browse_interpreter(&self, dialog: rfd::FileDialog) {
        self.spawn(move || {
            let path = dialog.pick_file()?;
            let problem = format!(
                "{} is not a Python interpreter. Choose the file {VENV_PYTHON} in the folder of an \
                 environment.",
                files::tildify(&path)
            );
            let found = Interpreter::ask(path).map(|python| python.path);
            Some(Message::PickedInterpreter(found.ok_or(problem)))
        });
    }

    /// Remembers the interpreter for the open folder. `None` goes back to finding one.
    pub(super) fn select_interpreter(&mut self, python: Option<PathBuf>) {
        let folder = self.root.clone().unwrap_or_default();
        match python {
            Some(python) => {
                self.log("python", &format!("Selected {}", python.display()));
                self.state.interpreters.insert(folder, python);
            }
            None => {
                self.log("python", "Cleared the selected interpreter");
                self.state.interpreters.remove(&folder);
            }
        }
        self.save_state();
        self.interpreter_changed();
        if self.settings.python_activates_terminals && self.panel.has_terminals() {
            let note =
                "Open terminals keep their Python environment. New ones use the selected one.";
            self.status_note = Some((note.to_owned(), Instant::now()));
        }
    }

    /// What makes a new terminal use the environment. Only for one that the user has chosen,
    /// because this runs a script that belongs to it.
    pub(super) fn activation(&self, shell: &Shell) -> Option<Activation> {
        if !self.settings.python_activates_terminals {
            return None;
        }
        let name = shell.program.file_stem()?.to_string_lossy();
        // The setting can lead into any folder that is opened, whose scripts nobody has chosen.
        let python = self.selected_interpreter().or_else(|| {
            let python = self.chosen_interpreter()?;
            let root = self.root.as_deref();
            let is_inside = root.is_some_and(|root| python.starts_with(root));
            (!is_inside).then_some(python)
        })?;
        python::activation(&python, &name.to_ascii_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::settings::{Paths, State};
    use std::fs;

    /// A window with an open folder, which has an environment.
    fn window(dir: &Path, folder: &str) -> (App, PathBuf) {
        let launch = crate::ui::Launch {
            folder: None,
            files: Vec::new(),
            fresh: true,
            paths: Paths::inside(dir),
        };
        let mut app = App::new(&egui::Context::default(), launch);
        let root = dir.join(folder);
        let python = root.join("mine").join(VENV_PYTHON);
        fs::create_dir_all(python.parent().unwrap()).unwrap();
        fs::write(&python, "").unwrap();
        fs::write(root.join("mine").join("pyvenv.cfg"), "version = 3.12.4").unwrap();
        app.root = Some(root);
        (app, python)
    }

    #[test]
    fn interpreters_are_selected_for_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (mut a, python_a) = window(dir.path(), "a");
        let (mut b, python_b) = window(dir.path(), "b");
        assert_eq!(a.chosen_interpreter(), None);
        a.select_interpreter(Some(python_a.clone()));
        b.select_interpreter(Some(python_b.clone()));
        assert_eq!(a.chosen_interpreter().as_ref(), Some(&python_a));
        assert_eq!(b.chosen_interpreter().as_ref(), Some(&python_b));

        // A window that was opened earlier does not undo what others have selected.
        a.save_state();
        assert_eq!(State::load(&a.paths.state).interpreters.len(), 2);
        a.select_interpreter(None);
        assert!(!a.has_selected_interpreter());
        let left = State::load(&a.paths.state).interpreters;
        assert_eq!(left.values().collect::<Vec<_>>(), [&python_b]);

        // The setting is for folders without a selection, and one that is gone does not count.
        a.settings.python_interpreter = python_b.display().to_string();
        b.settings.python_interpreter = python_a.display().to_string();
        assert_eq!(a.chosen_interpreter().as_ref(), Some(&python_b));
        assert_eq!(b.chosen_interpreter().as_ref(), Some(&python_b));
        fs::remove_file(&python_b).unwrap();
        assert_eq!(b.chosen_interpreter().as_ref(), Some(&python_a));
    }

    #[test]
    fn servers_restart_when_the_environment_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, python) = window(dir.path(), "a");
        let place = Place {
            folder: dir.path().join("a"),
            root: app.root.clone(),
        };
        let found = python::used(Some(python), &place.folder, None);
        assert_eq!(found.as_ref().unwrap().label(), "3.12.4 ('mine': venv)");
        app.interpreter_found(place.clone(), found);
        app.python.files_changed(&[dir.path().join("a.py")]);
        assert!(app.python.changed.is_none());
        app.python
            .files_changed(&[dir.path().join("a").join(".venv")]);
        assert!(app.python.changed.is_some());
        app.interpreter_changed();
        assert!(matches!(app.python.found, Some((None, Some(_)))));
    }
}
