//! Writing files so that a crash, a full disk or a pulled plug half-way
//! never costs the file that was there before.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Where a file is put together before it takes its place.
fn part_path(path: &Path) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(path.file_name().unwrap_or_default());
    name.push(".part");
    path.with_file_name(name)
}

/// Have `write` make a file, and only once it is complete and on the disk
/// put it where it belongs. If anything goes wrong what was there stays.
pub fn replace<T>(path: &Path, write: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
    // Writing to a link writes to what it points at, as it always has.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let before = std::fs::metadata(&path).ok();
    if before.as_ref().is_some_and(|m| m.permissions().readonly()) {
        return Err("the file is write-protected".to_owned());
    }
    let part = part_path(&path);
    if let Err(e) = std::fs::File::create(&part) {
        // The file may be writable though its folder is not, and a pipe or
        // a device cannot be replaced: then there is only the plain way.
        if before.is_some() && e.kind() == std::io::ErrorKind::PermissionDenied {
            return write(&path);
        }
        return Err(e.to_string());
    }
    let done = write(&part).and_then(|out| {
        let put = || {
            std::fs::OpenOptions::new().write(true).open(&part)?.sync_all()?;
            if let Some(before) = &before {
                std::fs::set_permissions(&part, before.permissions())?;
            }
            std::fs::rename(&part, &path)
        };
        put().map_err(|e| e.to_string()).map(|()| out)
    });
    if done.is_err() {
        std::fs::remove_file(&part).ok();
    }
    done
}

/// [`replace`] for a file that is at hand whole.
pub fn replace_with(path: &Path, bytes: &[u8]) -> Result<(), String> {
    replace(path, |part| std::fs::write(part, bytes).map_err(|e| e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("specks-files-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_failed_write_leaves_the_old_file() {
        let dir = folder("fail");
        let path = dir.join("a.png");
        replace_with(&path, b"old").unwrap();
        let failed: Result<(), _> = replace(&path, |part| {
            std::fs::write(part, b"ne").unwrap();
            Err("the disk is full".to_owned())
        });
        assert_eq!(failed, Err("the disk is full".to_owned()));
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        replace_with(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing is left lying about");
        assert!(replace_with(&dir.join("no").join("b.png"), b"x").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn links_and_permissions_stay() {
        use std::os::unix::fs::PermissionsExt;
        let dir = folder("link");
        let (real, link) = (dir.join("real.png"), dir.join("link.png"));
        std::fs::write(&real, b"old").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        replace_with(&link, b"new").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read(&real).unwrap(), b"new");
        assert_eq!(std::fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o640);
        std::fs::remove_dir_all(&dir).ok();
    }
}
