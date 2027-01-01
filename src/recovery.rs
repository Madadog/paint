//! Copies of unsaved work, to get it back after a crash.
//!
//! Each running program has a folder of its own, and holds a lock on a file
//! in it for as long as it lives. A folder whose lock can be had belongs to
//! one that ended without tidying up, and what is in it was never saved.

use crate::files;
use serde::{Deserialize, Serialize};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const LOCK: &str = "lock";

/// What there is to know about a copy beside the image itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct About {
    pub name: String,
    /// The image's own file, if it had one.
    pub path: Option<PathBuf>,
    /// When the copy was made, in seconds since 1970.
    pub when: u64,
}

impl About {
    pub fn now(name: &str, path: Option<&Path>) -> About {
        let when = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        About { name: name.to_owned(), path: path.map(Path::to_owned), when }
    }

    /// How long ago that was, in words.
    pub fn age(&self) -> String {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let minutes = now.saturating_sub(self.when) / 60;
        let many = |n: u64, what: &str| format!("{n} {what}{} ago", if n == 1 { "" } else { "s" });
        match minutes {
            0 => "just now".to_owned(),
            1..=59 => many(minutes, "minute"),
            60..=1439 => many(minutes / 60, "hour"),
            _ => many(minutes / 1440, "day"),
        }
    }
}

/// A copy that a program left behind.
#[derive(Clone, Debug)]
pub struct Found {
    /// The image, as an OpenRaster file.
    pub file: PathBuf,
    pub about: About,
}

/// This program's own folder.
pub struct Keeper {
    root: PathBuf,
    folder: PathBuf,
    /// Held for as long as the program runs.
    _lock: File,
}

/// The file that says what an image's copy is of.
fn about_path(file: &Path) -> PathBuf {
    file.with_extension("json")
}

impl Keeper {
    pub fn new(root: PathBuf) -> std::io::Result<Keeper> {
        std::fs::create_dir_all(&root)?;
        // A process may have the number of one that crashed.
        let pid = std::process::id();
        let folder = (0..).map(|n| root.join(format!("{pid}-{n}"))).find(|f| !f.exists()).unwrap();
        std::fs::create_dir(&folder)?;
        let lock = File::create(folder.join(LOCK))?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::Error(e) => e,
            TryLockError::WouldBlock => std::io::Error::other("the recovery folder is in use"),
        })?;
        Ok(Keeper { root, folder, _lock: lock })
    }

    /// Where the copy of an image goes.
    pub fn file(&self, doc: u64) -> PathBuf {
        self.folder.join(format!("{doc}.ora"))
    }

    /// What programs that are no longer running left behind, latest first.
    /// Folders of theirs with nothing in them are cleared away.
    pub fn left_behind(&self) -> Vec<Found> {
        let mut found = Vec::new();
        for folder in std::fs::read_dir(&self.root).into_iter().flatten().flatten().map(|e| e.path()) {
            if folder == self.folder || !ended(&folder) {
                continue;
            }
            let before = found.len();
            for file in std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|e| e.path()) {
                if file.extension().is_none_or(|e| e != "ora") {
                    continue;
                }
                let about = std::fs::read(about_path(&file)).ok().and_then(|t| serde_json::from_slice(&t).ok());
                // Without a word on it, it is still somebody's work.
                let about = about.unwrap_or_else(|| About { name: "Recovered".to_owned(), path: None, when: 0 });
                found.push(Found { file, about });
            }
            if found.len() == before {
                clear(&folder);
            }
        }
        found.sort_by_key(|f| std::cmp::Reverse(f.about.when));
        found
    }

    /// Take a copy over as this program's own, for an image that has been
    /// opened from it: should this one crash too, it is there again.
    pub fn adopt(&self, found: &Found, doc: u64) -> std::io::Result<()> {
        let to = self.file(doc);
        std::fs::rename(&found.file, &to)?;
        std::fs::rename(about_path(&found.file), about_path(&to)).ok();
        Ok(())
    }

    /// Everything has been saved or given up.
    pub fn finish(self) {
        let Keeper { folder, _lock, .. } = self;
        drop(_lock);
        clear(&folder);
    }
}

/// Whether the program a folder belongs to is gone.
fn ended(folder: &Path) -> bool {
    match File::options().write(true).open(folder.join(LOCK)) {
        Ok(lock) => lock.try_lock().is_ok(),
        // No lock at all: a folder that was being cleared away, or made.
        Err(e) => e.kind() == std::io::ErrorKind::NotFound && folder.is_dir() && !just_made(folder),
    }
}

fn just_made(folder: &Path) -> bool {
    let made = std::fs::metadata(folder).and_then(|m| m.modified());
    made.is_ok_and(|t| t.elapsed().is_ok_and(|t| t.as_secs() < 10))
}

/// Remove a folder and the kinds of files that are put in one, no others.
fn clear(folder: &Path) {
    for file in std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()) {
        let ours =
            file.file_name().is_some_and(|n| n == LOCK) || file.extension().is_some_and(|e| e == "ora" || e == "json" || e == "part");
        if ours {
            std::fs::remove_file(&file).ok();
        }
    }
    std::fs::remove_dir(folder).ok();
}

/// Write down what a copy is of. Goes before the copy itself.
pub fn describe(file: &Path, about: &About) -> Result<(), String> {
    files::replace_with(&about_path(file), &serde_json::to_vec(about).map_err(|e| e.to_string())?)
}

/// Remove a copy that is no longer needed.
pub fn forget(file: &Path) {
    std::fs::remove_file(file).ok();
    std::fs::remove_file(about_path(file)).ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_crash_leaves_is_found_once_the_program_is_gone() {
        let root = std::env::temp_dir().join(format!("specks-recovery-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let first = Keeper::new(root.clone()).unwrap();
        let file = first.file(7);
        let about = About::now("Sketch", Some(Path::new("/pictures/sketch.png")));
        describe(&file, &about).unwrap();
        std::fs::write(&file, b"an image").unwrap();

        // While the first is running its work is its own.
        let second = Keeper::new(root.clone()).unwrap();
        assert!(second.left_behind().is_empty());
        assert!(file.exists());
        // It crashes: the system lets go of the lock.
        drop(first);
        let found = second.left_behind();
        assert_eq!(found.len(), 1);
        assert_eq!((&found[0].about, found[0].about.age().as_str()), (&about, "just now"));
        // Opened by the second, it is looked after there.
        second.adopt(&found[0], 3).unwrap();
        assert!(second.left_behind().is_empty());
        assert_eq!(std::fs::read(second.file(3)).unwrap(), b"an image");
        forget(&second.file(3));
        second.finish();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        std::fs::remove_dir_all(&root).ok();
    }
}
