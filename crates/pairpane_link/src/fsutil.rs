//! The file operations the files of the link share: a read that cannot be made to take more memory than a limit, a write
//! that is all or nothing, and the move aside of a file that cannot be read.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{Error, Result};

/// The name of the lock file in the data folder, held by the running service and by anything else that changes the
/// folder's files while it is not running.
pub const LOCK_FILE_NAME: &str = "link.lock";

/// Reads the whole file, or `None` when it does not exist. A file of more than `cap` bytes is refused with
/// `InvalidData` and is never read past `cap + 1` bytes, whatever its size claims to be.
pub fn read_capped(path: &Path, cap: u64) -> io::Result<Option<Vec<u8>>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };

    let mut bytes = Vec::new();
    file.take(cap + 1).read_to_end(&mut bytes)?;

    if bytes.len() as u64 > cap {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the file is larger than allowed",
        ));
    }

    Ok(Some(bytes))
}

/// The time now in milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// Moves the file `name` of `dir`, which cannot be read, aside to `{name}.bad-<milliseconds>` (with `-<n>` added when that
/// name is taken), so the records can be recovered by hand. The service holds the lock on the folder, so no other
/// writer is at work.
pub fn move_aside(dir: &Path, name: &str) -> io::Result<()> {
    fs::rename(dir.join(name), aside_name(dir, name))
}

/// Copies the file `name` of `dir`, which cannot be read, to `{name}.bad-<milliseconds>` as [`move_aside`] names it, and
/// leaves it where it is: for a file that is written over at once, so there is never a moment with no file (and a start
/// after a failed write meets the same damaged file, not a missing one that would mean something else).
///
/// The file is not followed when it is a link (it is refused, so nothing a link points at is copied into the folder),
/// and at most `cap` bytes of it are copied (the first ones, for a file that is larger: it is damaged by its size). The
/// copy is a file of its own that is created fresh, mode 0600 on Unix. When an earlier copy holds the same bytes none
/// is made, so a start that meets the same damaged file again does not add one each time; once [`MAX_COPIES`] copies
/// are kept no more are made at all, so a folder whose file keeps being damaged in new ways does not fill up. A file
/// that is not there is nothing to copy.
pub fn copy_aside(dir: &Path, name: &str, cap: u64) -> io::Result<()> {
    let Some(file) = open_plain(&dir.join(name))? else {
        return Ok(());
    };
    let mut bytes = Vec::new();
    file.take(cap).read_to_end(&mut bytes)?;

    let kept = copies_of(dir, name);
    if kept.iter().any(|copy| holds(copy, &bytes, cap)) {
        return Ok(());
    }
    if kept.len() >= MAX_COPIES {
        tracing::warn!(
            file = name,
            "a damaged file was not copied aside: {MAX_COPIES} copies of it are kept already"
        );

        return Ok(());
    }

    let mut copy = private_options()
        .write(true)
        .create_new(true)
        .open(aside_name(dir, name))?;

    copy.write_all(&bytes).and_then(|()| copy.sync_all())
}

/// The copies made aside of the file `name` (`{name}.bad-*`) in `dir`, every one of them (a folder that cannot be read
/// has none that can be compared).
fn copies_of(dir: &Path, name: &str) -> Vec<std::path::PathBuf> {
    let prefix = format!("{name}.bad-");
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };

    entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path())
        .collect()
}

/// Whether the copy at `path` holds exactly `bytes`. Its size is looked at first, so a copy of another size is not read;
/// a link or anything else that is not a regular file holds nothing.
fn holds(path: &Path, bytes: &[u8], cap: u64) -> bool {
    let Ok(Some(file)) = open_plain(path) else {
        return false;
    };
    if file.metadata().map_or(true, |meta| meta.len() != bytes.len() as u64) {
        return false;
    }

    let mut held = Vec::with_capacity(bytes.len());

    file.take(cap).read_to_end(&mut held).is_ok() && held == bytes
}

/// How many copies of one file are kept at most; past that a damaged file is not copied again.
pub(crate) const MAX_COPIES: usize = 64;

/// Opens the regular file `path` for reading, `None` when it is not there. A link at `path` is not followed (it is an
/// error, on Unix refused by the system at the open, so one swapped in after a look is not followed either), and so is
/// anything that is not a regular file; a pipe is not waited on.
#[cfg(unix)]
fn open_plain(path: &Path) -> io::Result<Option<File>> {
    use std::os::unix::fs::OpenOptionsExt;

    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };

    regular(file).map(Some)
}

/// On Windows the file is opened as it is (`FILE_FLAG_OPEN_REPARSE_POINT`), so a link or a junction, also one swapped in
/// after a look, is never followed, and any reparse point found on the open handle is refused.
#[cfg(windows)]
fn open_plain(path: &Path) -> io::Result<Option<File>> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    /// `FILE_FLAG_OPEN_REPARSE_POINT`: open a link itself, not what it leads to.
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    /// `FILE_ATTRIBUTE_REPARSE_POINT`.
    const ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if file.metadata()?.file_attributes() & ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(not_regular());
    }

    regular(file).map(Some)
}

#[cfg(not(any(unix, windows)))]
fn open_plain(path: &Path) -> io::Result<Option<File>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => return Err(not_regular()),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }

    regular(File::open(path)?).map(Some)
}

/// `file` when it is a regular file, which is looked at on the open handle.
fn regular(file: File) -> io::Result<File> {
    if file.metadata()?.is_file() {
        return Ok(file);
    }

    Err(not_regular())
}

fn not_regular() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "not a regular file")
}

/// The free name `{name}.bad-<milliseconds>` in `dir`, with `-<n>` added when that name is taken.
fn aside_name(dir: &Path, name: &str) -> std::path::PathBuf {
    let millis = now_ms();

    let mut aside = dir.join(format!("{name}.bad-{millis}"));
    for attempt in 1.. {
        if fs::symlink_metadata(&aside).is_err() {
            break;
        }
        aside = dir.join(format!("{name}.bad-{millis}-{attempt}"));
    }

    aside
}

/// Counts the temporary files of this process, so two writes never share a name.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `bytes` to `dir/name` so a crash leaves either the old file or the new one: the bytes go to a temporary file
/// of the same folder (a name of its own, created fresh, never through a link that is already there; mode 0600 on
/// Unix), are flushed to disk, and the temporary file is renamed over the target. The folder is created when it is
/// missing. Temporary files that an earlier crash left for this name are removed first.
pub fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    create_private_dir(dir)?;
    remove_stale_temps(dir, name);

    let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(".{name}.tmp-{}-{unique}", std::process::id()));

    let mut file = private_options().write(true).create_new(true).open(&temp)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);

    let renamed = written.and_then(|()| fs::rename(&temp, dir.join(name)));
    if renamed.is_err() {
        let _ = fs::remove_file(&temp);
    }
    renamed?;

    sync_dir(dir);
    Ok(())
}

/// Removes the temporary files `.{name}.tmp*` of the folder, which only a crashed write leaves. The service holds a lock
/// on the folder, so no other writer is using one.
fn remove_stale_temps(dir: &Path, name: &str) {
    let prefix = format!(".{name}.tmp");
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Takes an exclusive lock on the file `name` of `dir`, which is made if it is missing. The lock lasts as long as the
/// returned file is open, and the system lets it go when the process ends. A lock that another holder has is
/// [`Error::AlreadyRunning`].
pub fn lock_dir(dir: &Path, name: &str) -> Result<File> {
    create_private_dir(dir)?;

    let file = private_options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(name))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(Error::AlreadyRunning),
        Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

#[cfg(unix)]
fn private_options() -> OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;

    let mut options = OpenOptions::new();
    options.mode(0o600);
    options
}

#[cfg(not(unix))]
fn private_options() -> OpenOptions {
    OpenOptions::new()
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

/// Flushes the folder entry of a rename so it survives a power cut. A failure only costs that durability, so it is
/// ignored (Windows cannot open a folder as a file at all).
fn sync_dir(dir: &Path) {
    if let Ok(folder) = File::open(dir) {
        let _ = folder.sync_all();
    }
}

#[cfg(test)]
#[path = "fsutil_tests.rs"]
mod tests;
