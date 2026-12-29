//! Copies of unsaved text, so that neither a crash nor a killed program loses it.
//!
//! Each process has a folder of its own, with a locked file in it. The system releases the lock
//! when the process ends, however that happens, so the next one can tell what was left behind.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use super::platform;

const LOCK: &str = "lock";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backup {
    /// Missing if the text was never saved.
    pub path: Option<PathBuf>,
    pub title: String,
    /// The id of the language.
    pub lang: String,
    /// When the file was changed last at the time it was read.
    pub mtime: Option<SystemTime>,
    pub text: String,
}

/// The backups of this process.
#[derive(Debug)]
pub struct Folder {
    all: PathBuf,
    own: PathBuf,
    /// Exists once something was written.
    lock: Option<File>,
    kept: usize,
    is_closed: bool,
}

impl Folder {
    /// `all` is where every process has its folder.
    pub fn new(all: &Path) -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let unique = format!("{}-{}", std::process::id(), now.map_or(0, |d| d.as_nanos()));
        Self {
            all: all.to_path_buf(),
            own: all.join(unique),
            lock: None,
            kept: 0,
            is_closed: false,
        }
    }

    fn prepare(&mut self) -> Result<()> {
        if self.lock.is_some() {
            return Ok(());
        }
        let create = || {
            platform::create_private_dir(&self.own)?;
            // It gets its name when it is locked, or somebody could take this for left behind.
            let new = self.own.join("new");
            let file = File::create(&new)?;
            file.lock()?;
            fs::rename(&new, self.own.join(LOCK))?;
            Ok::<_, std::io::Error>(file)
        };
        let lock = create().with_context(|| format!("could not create {}", self.own.display()))?;
        self.lock = Some(lock);
        Ok(())
    }

    pub fn write(&mut self, name: &str, backup: &Backup) -> Result<()> {
        if self.is_closed {
            return Ok(());
        }
        self.prepare()?;
        let (temp, path) = (self.own.join("temp"), self.own.join(name));
        let write = || {
            fs::write(&temp, serde_json::to_vec(backup)?)?;
            platform::rename(&temp, &path)?;
            Ok::<_, anyhow::Error>(())
        };
        write().with_context(|| format!("could not write {}", path.display()))
    }

    pub fn remove(&self, name: &str) -> Result<()> {
        match fs::remove_file(self.own.join(name)) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                Err(e).with_context(|| format!("could not delete the backup {name}"))
            }
            _ => Ok(()),
        }
    }

    /// Takes over what processes left behind that have ended, with the new names of the files.
    pub fn rescue(&mut self) -> Vec<(String, Backup)> {
        let mut found = Vec::new();
        for item in fs::read_dir(&self.all).into_iter().flatten().flatten() {
            let dir = item.path();
            if dir == self.own {
                continue;
            }
            let lock = File::options().write(true).open(dir.join(LOCK));
            let Some(lock) = lock.ok().filter(|lock| lock.try_lock().is_ok()) else {
                continue;
            };
            for file in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = file.path();
                if path.extension().is_none_or(|e| e != "json") {
                    continue;
                }
                let read = || -> Result<Backup> { Ok(serde_json::from_slice(&fs::read(&path)?)?) };
                let Ok(backup) = read() else { continue };
                if self.prepare().is_err() {
                    return found;
                }
                let name = format!("kept-{}.json", self.kept);
                // It stays where it is otherwise, for the next time.
                if fs::rename(&path, self.own.join(&name)).is_ok() {
                    self.kept += 1;
                    found.push((name, backup));
                }
            }
            drop(fs::remove_file(dir.join("temp")));
            drop(lock);
            // The folder itself only goes away if nothing is left in it. Without the lock, nobody
            // looks at it anymore, so that one stays with files that could not be read.
            let is_left = |item: &fs::DirEntry| item.file_name() != LOCK;
            let mut rest = fs::read_dir(&dir).into_iter().flatten().flatten();
            if !rest.any(|item| is_left(&item)) {
                drop(fs::remove_file(dir.join(LOCK)));
                drop(fs::remove_dir(&dir));
            }
        }
        found
    }

    /// Deletes the backups, as the user has decided about all of the text. Nothing is written
    /// afterwards.
    pub fn close(&mut self) {
        self.is_closed = true;
        // Windows does not delete a file that is open.
        if self.lock.take().is_some() {
            // What cannot be deleted is offered at the next start, which is better than nothing.
            drop(fs::remove_dir_all(&self.own));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backup(text: &str) -> Backup {
        Backup {
            path: Some("/a/b.txt".into()),
            title: "b.txt".into(),
            lang: "plaintext".into(),
            mtime: Some(UNIX_EPOCH),
            text: text.into(),
        }
    }

    #[test]
    fn what_a_crash_leaves_is_found_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut crashed = Folder::new(dir.path());
        crashed.write("1.json", &backup("one")).unwrap();
        crashed.write("2.json", &backup("two")).unwrap();
        crashed.write("2.json", &backup("three")).unwrap();
        crashed.remove("1.json").unwrap();
        crashed.remove("1.json").unwrap();

        // It still runs, so its files are its own.
        let mut next = Folder::new(dir.path());
        assert_eq!(next.rescue(), []);
        drop(crashed);
        let found = next.rescue();
        assert_eq!(found, [("kept-0.json".to_owned(), backup("three"))]);
        assert_eq!(next.rescue(), []);

        // The next one crashes too, before the text was backed up again.
        drop(next);
        let mut last = Folder::new(dir.path());
        assert_eq!(last.rescue().len(), 1);
        last.close();
        last.write("9.json", &backup("late")).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn unreadable_backups_stay() {
        let dir = tempfile::tempdir().unwrap();
        let mut crashed = Folder::new(dir.path());
        crashed.write("1.json", &backup("one")).unwrap();
        fs::write(crashed.own.join("2.json"), "{ half").unwrap();
        let kept = crashed.own.join("2.json");
        drop(crashed);
        let mut next = Folder::new(dir.path());
        assert_eq!(next.rescue().len(), 1);
        assert!(kept.exists());
    }

    #[cfg(unix)]
    #[test]
    fn nobody_else_can_read_backups() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let mut folder = Folder::new(&dir.path().join("backups"));
        folder.write("1.json", &backup("secret")).unwrap();
        let mode = fs::metadata(&folder.own).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
}
