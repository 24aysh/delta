//! Keeps copies of unsaved text and brings it back after Delta has ended unexpectedly.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::app::{App, Message};
use super::document::{DocId, Document};
use crate::core::backup::{Backup, Folder};

/// Pause in typing after which the text is copied.
const SETTLED: Duration = Duration::from_secs(1);
/// Without such a pause, it is copied this often.
const LATEST: Duration = Duration::from_secs(10);

pub struct Backups {
    /// Only one job at a time writes there.
    folder: Arc<Mutex<Folder>>,
    /// The version of each document that was copied, and when.
    copied: HashMap<DocId, (u64, Instant)>,
    /// Copies of an earlier process, until the text that was restored from them is copied again.
    kept: HashMap<DocId, String>,
    is_busy: bool,
    /// Said once, not after every pause.
    is_reported: bool,
}

fn name(id: DocId) -> String {
    format!("{id}.json")
}

impl Backups {
    pub fn new(folder: &Path) -> Self {
        Self {
            folder: Arc::new(Mutex::new(Folder::new(folder))),
            copied: HashMap::new(),
            kept: HashMap::new(),
            is_busy: false,
            is_reported: false,
        }
    }
}

impl App {
    /// Looks for text that an earlier process could not save.
    pub(super) fn rescue_text(&self) {
        let folder = Arc::clone(&self.backups.folder);
        self.spawn(move || {
            let mut folder = folder.lock().unwrap_or_else(PoisonError::into_inner);
            let found = folder.rescue();
            (!found.is_empty()).then_some(Message::Rescued(found))
        });
    }

    pub(super) fn rescued(&mut self, found: Vec<(String, Backup)>) {
        let mut names = Vec::new();
        let mut unneeded = Vec::new();
        for (file, backup) in found {
            let id = match backup.path.as_deref() {
                Some(path) => self.rescued_file(path),
                None => {
                    self.new_untitled();
                    self.active_tab().and_then(|t| t.doc())
                }
            };
            let Some(doc) = id.and_then(|id| self.docs.get_mut(&id)) else {
                continue;
            };
            doc.restore(&backup);
            if doc.is_dirty() {
                names.push(doc.title().to_owned());
                self.backups.kept.insert(doc.id, file);
            } else {
                // The text had been saved after all.
                unneeded.push(file);
            }
        }
        self.drop_backups(unneeded);
        if !names.is_empty() {
            self.notify(format!(
                "Delta did not close properly. Unsaved changes were restored: {}.",
                names.join(", ")
            ));
        }
    }

    /// Opens a file with unsaved changes, even if it was deleted in the meantime.
    fn rescued_file(&mut self, path: &Path) -> Option<DocId> {
        if path.exists() {
            self.open_path(path, false).then_some(())?;
            return self.active_tab().and_then(|t| t.doc());
        }
        let id = self.new_id();
        let doc = Document::missing(id, path, &self.settings);
        self.docs.insert(id, doc);
        self.show_doc(id, false);
        Some(id)
    }

    fn drop_backups(&self, files: Vec<String>) {
        if files.is_empty() {
            return;
        }
        let folder = Arc::clone(&self.backups.folder);
        self.spawn(move || {
            let folder = folder.lock().unwrap_or_else(PoisonError::into_inner);
            // Offering the text once more would be a nuisance, but not worth a message.
            files.iter().for_each(|file| drop(folder.remove(file)));
            None
        });
    }

    /// Copies unsaved text and deletes the copies of what was saved or closed.
    pub(super) fn update_backups(&mut self) {
        if self.backups.is_busy {
            return;
        }
        let mut due = Vec::new();
        for doc in self.docs.values().filter(|d| d.is_dirty()) {
            let version = doc.buffer.version();
            // The first time, somebody may be typing without a pause as well.
            let never = (u64::MAX, Instant::now());
            let (copied, at) = *self.backups.copied.entry(doc.id).or_insert(never);
            if copied == version {
                continue;
            }
            let quiet = doc.edited_at.map_or(SETTLED, |at| at.elapsed());
            if quiet < SETTLED && at.elapsed() < LATEST {
                self.ctx.request_repaint_after(SETTLED - quiet);
                continue;
            }
            due.push((doc.id, version, doc.backup(), doc.buffer.snapshot()));
        }
        let docs = &self.docs;
        let is_saved = |id: &DocId| docs.get(id).is_none_or(|d| !d.is_dirty());
        let copied = self.backups.copied.extract_if(|id, _| is_saved(id));
        let mut old: Vec<String> = copied.map(|(id, _)| name(id)).collect();
        // The copy with the new name is written before this one is deleted.
        let is_replaced = |id: &DocId| due.iter().any(|(d, ..)| d == id) || is_saved(id);
        old.extend(
            self.backups
                .kept
                .extract_if(|id, _| is_replaced(id))
                .map(|(_, file)| file),
        );
        if due.is_empty() && old.is_empty() {
            return;
        }
        self.backups.is_busy = true;
        let folder = Arc::clone(&self.backups.folder);
        self.spawn(move || {
            let mut folder = folder.lock().unwrap_or_else(PoisonError::into_inner);
            let mut result = Ok(());
            let mut done = Vec::new();
            for (id, version, mut backup, text) in due {
                backup.text = text.to_disk_string();
                result = result.and(folder.write(&name(id), &backup));
                done.push((id, version));
            }
            // Without a new copy, the old one is all there is.
            if result.is_ok() {
                result = old.iter().try_for_each(|file| folder.remove(file));
            }
            Some(Message::BackedUp(done, result))
        });
    }

    pub(super) fn backed_up(&mut self, done: Vec<(DocId, u64)>, result: anyhow::Result<()>) {
        self.backups.is_busy = false;
        let now = Instant::now();
        // Also after a failure, or it would be tried again in every frame.
        let done = done.into_iter().map(|(id, version)| (id, (version, now)));
        self.backups.copied.extend(done);
        if let Err(e) = result {
            let text = format!("Unsaved changes are not backed up: {e:#}. Save your files.");
            if std::mem::replace(&mut self.backups.is_reported, true) {
                self.log("error", &text);
            } else {
                self.error(text);
            }
        }
    }

    /// Called when the window closes, after the user has decided about unsaved changes.
    pub(super) fn close_backups(&mut self) {
        let folder = self.backups.folder.lock();
        folder.unwrap_or_else(PoisonError::into_inner).close();
    }
}
