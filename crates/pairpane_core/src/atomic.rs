//! Writing a file all at once: a crash leaves the old file or the new one, never half of it.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::view::refusal;

/// Counts the temporary files of this process, so two writes never share a name.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `bytes` to `file`, replacing it: they go to a temporary file in the same folder (a name of its own, made
/// fresh, flushed to disk), `check` is given its path (an error from it stops the write and leaves `file` as it was),
/// and then it is renamed over `file`. A file that is a link is written where the link leads, so the link stays. The
/// folder is made when it is missing, and an existing file keeps its permissions. The temporary file is removed when
/// anything fails.
pub fn write_atomic(file: &Path, bytes: &[u8], check: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let target = fs::canonicalize(file).unwrap_or_else(|_| file.to_owned());

    write_to(&target, bytes, check)
}

/// [`write_atomic`] that does not follow a link: a link at `file` is replaced by the new file, and what it led to is not
/// touched. For a file only the app writes.
pub fn write_atomic_no_follow(
    file: &Path,
    bytes: &[u8],
    check: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    write_to(file, bytes, check)
}

/// Whether [`write_atomic`] could write `file`: a temporary file can be made in its folder (which is made when missing),
/// and an existing file can be written. Nothing is changed; the probe file is removed at once.
pub fn can_write(file: &Path) -> io::Result<()> {
    let target = fs::canonicalize(file).unwrap_or_else(|_| file.to_owned());
    let (folder, name) = split(&target)?;

    fs::create_dir_all(folder)?;
    if target.exists() {
        OpenOptions::new().write(true).open(&target)?;
    }

    let probe = temp_path(folder, name);
    let made = write_temp(&probe, b"", None);
    let _ = fs::remove_file(&probe);

    made
}

/// The folder and the name of the file `target`.
fn split(target: &Path) -> io::Result<(&Path, &str)> {
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| refusal(io::ErrorKind::InvalidInput, "the file has no name"))?;
    let folder = target
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    Ok((folder, name))
}

fn write_to(target: &Path, bytes: &[u8], check: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let (folder, name) = split(target)?;

    fs::create_dir_all(folder)?;

    let temp = temp_path(folder, name);
    let written = write_temp(&temp, bytes, fs::metadata(target).ok())
        .and_then(|()| check(&temp))
        .and_then(|()| fs::rename(&temp, target));

    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }

    written
}

fn temp_path(folder: &Path, name: &str) -> PathBuf {
    let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);

    folder.join(format!(".{name}.tmp-{}-{unique}", std::process::id()))
}

fn write_temp(temp: &Path, bytes: &[u8], old: Option<fs::Metadata>) -> io::Result<()> {
    let mut out = OpenOptions::new().write(true).create_new(true).open(temp)?;

    out.write_all(bytes)?;
    if let Some(old) = old {
        out.set_permissions(old.permissions())?;
    }

    out.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leftovers(folder: &Path) -> Vec<String> {
        fs::read_dir(folder)
            .expect("read")
            .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".tmp-"))
            .collect()
    }

    #[test]
    fn the_file_is_replaced_whole_and_no_temporary_file_is_left() {
        let folder = tempfile::tempdir().expect("folder");
        let file = folder.path().join("a.json");
        fs::write(&file, "old").expect("write");

        write_atomic(&file, b"new", |_| Ok(())).expect("written");

        assert_eq!(fs::read(&file).expect("read"), b"new");
        assert!(leftovers(folder.path()).is_empty());
    }

    #[test]
    fn a_probe_changes_nothing_and_a_folder_that_cannot_be_written_is_told() {
        let folder = tempfile::tempdir().expect("folder");
        let file = folder.path().join("a.json");
        fs::write(&file, "old").expect("write");

        can_write(&file).expect("writable");
        can_write(&folder.path().join("new.json")).expect("writable");

        assert_eq!(fs::read(&file).expect("read"), b"old");
        assert!(leftovers(folder.path()).is_empty());
        assert!(!folder.path().join("new.json").exists());
        // A file where a folder is needed.
        assert!(can_write(&file.join("inside.json")).is_err());
    }

    #[test]
    fn a_missing_folder_is_made() {
        let folder = tempfile::tempdir().expect("folder");
        let file = folder.path().join("deeper/a.json");

        write_atomic(&file, b"x", |_| Ok(())).expect("written");

        assert_eq!(fs::read(&file).expect("read"), b"x");
    }

    #[test]
    fn a_check_that_fails_leaves_the_old_file_and_no_temporary_file() {
        let folder = tempfile::tempdir().expect("folder");
        let file = folder.path().join("a.json");
        fs::write(&file, "old").expect("write");

        let seen = std::cell::RefCell::new(Vec::new());
        let result = write_atomic(&file, b"new", |temp| {
            *seen.borrow_mut() = fs::read(temp)?;

            Err(io::Error::other("no"))
        });

        assert!(result.is_err());
        assert_eq!(*seen.borrow(), b"new", "the check sees what would be written");
        assert_eq!(fs::read(&file).expect("read"), b"old");
        assert!(leftovers(folder.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_stays_a_link_and_the_file_it_leads_to_is_written() {
        let folder = tempfile::tempdir().expect("folder");
        let real = folder.path().join("real.json");
        let link = folder.path().join("link.json");
        fs::write(&real, "old").expect("write");
        std::os::unix::fs::symlink(&real, &link).expect("link");

        write_atomic(&link, b"new", |_| Ok(())).expect("written");

        assert!(fs::symlink_metadata(&link).expect("meta").is_symlink());
        assert_eq!(fs::read(&real).expect("read"), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_replaced_when_it_is_not_to_be_followed_and_what_it_led_to_is_left() {
        let folder = tempfile::tempdir().expect("folder");
        let real = folder.path().join("real.json");
        let link = folder.path().join("link.json");
        fs::write(&real, "kept").expect("write");
        std::os::unix::fs::symlink(&real, &link).expect("link");

        write_atomic_no_follow(&link, b"new", |_| Ok(())).expect("written");

        assert!(!fs::symlink_metadata(&link).expect("meta").is_symlink());
        assert_eq!(fs::read(&link).expect("read"), b"new");
        assert_eq!(fs::read(&real).expect("read"), b"kept");
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_file_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().expect("folder");
        let file = folder.path().join("a.json");
        fs::write(&file, "old").expect("write");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).expect("mode");

        write_atomic(&file, b"new", |_| Ok(())).expect("written");

        assert_eq!(fs::metadata(&file).expect("meta").permissions().mode() & 0o777, 0o640);
    }
}
