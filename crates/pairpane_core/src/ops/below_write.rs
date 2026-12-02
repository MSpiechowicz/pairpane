//! Writing below a folder without ever following a link: the part of `vfs::share_root_write` that touches the disk.
//!
//! Every call is relative to a folder the caller walked to with [`super::below::walk_folders_hiding`] and names one entry
//! of it. Unix: the entry is looked at through the folder's handle (`fstatat`, no-follow), and what changes it is one
//! system call on that handle (`mkdirat`, `unlinkat`, `renameat2`, an `openat` that creates exclusively), so a folder
//! swapped for a link on the way leads nowhere. Windows: the folder is a path and the steps read it, the race the
//! other Windows jobs document.
//!
//! Nothing here replaces anything: a new name is taken by a call that fails when something (a link too) is there.
//!
//! Before an item is removed, renamed or given other permissions or times, the caller's `may` is asked about it (by
//! [`ItemId`]), right before the system call. A `may` that says no is [`refused`], an error a caller can tell from the
//! system's own refusal ([`is_refused`]).
//!
//! Errors that this module makes carry a fixed text; the ones the system makes are passed on as they are.

use std::fs::{File, FileTimes};
use std::io;
#[cfg(unix)]
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use super::below::{Folder, Hidden};
use super::held::Held;
use super::plan::Kind;
use super::report::refusal;

#[cfg(unix)]
use rustix::fs::{AtFlags, FileType, Stat, unlinkat};

#[path = "below_write_id.rs"]
mod id;

pub use id::ItemId;

/// What a refusal by the caller's `may` carries, so it is told from an error of the system.
#[derive(Debug)]
struct Refused;

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("refused by the caller")
    }
}

impl std::error::Error for Refused {}

/// The error for an item that the caller's `may` does not allow: kind `PermissionDenied`, and [`is_refused`] says so.
pub(crate) fn refused() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, Refused)
}

/// Whether `error` is a refusal by the caller's `may` (see [`refused`]) and not the system's own `PermissionDenied`.
pub fn is_refused(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<Refused>())
}

fn allow(may: &dyn Fn(&ItemId) -> bool, id: &ItemId) -> io::Result<()> {
    if may(id) { Ok(()) } else { Err(refused()) }
}

/// An entry of a folder as it was seen: what it is and which one it is.
struct Seen {
    kind: Kind,
    id: ItemId,
    #[cfg(unix)]
    stat: Stat,
}

/// The entry `name` of `parent`, looked at without following a link; a hidden one is not there.
#[cfg(unix)]
fn see(parent: &Folder, name: &str, hidden: &Hidden) -> io::Result<Seen> {
    let stat = super::below::look_visible(parent, name, hidden)?;

    let kind = match FileType::from_raw_mode(stat.st_mode) {
        FileType::Directory => Kind::Dir,
        FileType::RegularFile => Kind::File,
        FileType::Symlink => Kind::Link,
        _ => Kind::Other,
    };

    // Read apart from the look above: an entry that was swapped in between is not the one that was looked at.
    let id = ItemId::at(parent, name)?;
    if !id.is_of(&stat) {
        return Err(refusal(io::ErrorKind::Other, "it changed while it was being checked"));
    }

    Ok(Seen { kind, id, stat })
}

#[cfg(windows)]
fn see(parent: &Folder, name: &str, hidden: &Hidden) -> io::Result<Seen> {
    let path = parent.join(name);

    if hidden.hides(&path) {
        return Err(super::below::not_there());
    }

    let file_type = std::fs::symlink_metadata(&path)?.file_type();
    let kind = if file_type.is_symlink() {
        Kind::Link
    } else if file_type.is_dir() {
        Kind::Dir
    } else if file_type.is_file() {
        Kind::File
    } else {
        Kind::Other
    };

    Ok(Seen {
        kind,
        id: ItemId::of_path(&path)?,
    })
}

/// The folder `parent` as the handle the renames of the engine go through.
fn held(parent: &Folder) -> io::Result<Held> {
    #[cfg(unix)]
    let held = Held {
        dir: parent.try_clone()?,
    };
    #[cfg(windows)]
    let held = Held { path: parent.clone() };

    Ok(held)
}

/// Creates the new file `name` of `parent`, for reading and writing, readable by the owner only. Fails when anything is
/// there (a link too, which is never followed).
#[cfg(unix)]
pub(crate) fn create(parent: &Folder, name: &str) -> io::Result<(File, ItemId)> {
    let file = super::sync_write::create_in(&held(parent)?, Path::new(name))?;
    let id = ItemId::of_fd(&file)?;

    Ok((file, id))
}

#[cfg(windows)]
pub(crate) fn create(parent: &Folder, name: &str) -> io::Result<(File, ItemId)> {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;

    // Windows `GENERIC_READ`, `GENERIC_WRITE` and `DELETE`: the last lets the file be removed through its handle.
    const ACCESS: u32 = 0x8000_0000 | 0x4000_0000 | 0x0001_0000;

    let path = parent.join(name);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .access_mode(ACCESS)
        .open(&path)?;

    // Told from the new file's own handle: nothing that is swapped in at the name afterwards can give it another id.
    let id = match ItemId::of_file(&file) {
        Ok(id) => id,
        Err(error) => {
            let _ = super::below_write_win::delete_with_handle(&file);

            return Err(error);
        }
    };

    Ok((file, id))
}

/// The id of the folder `parent`, which was walked to: what a caller asks about before something is made in it.
pub(crate) fn id_of_folder(parent: &Folder) -> io::Result<ItemId> {
    #[cfg(unix)]
    let id = ItemId::of_fd(parent);
    #[cfg(windows)]
    let id = ItemId::of_path(parent);

    id
}

/// Removes the file just created as `name` of `parent`, which is `file` and has the id `id`. On Unix only while the name is
/// still that file, so one that took its place is kept; on Windows the handle is told to delete what it holds.
pub(crate) fn discard(parent: &Folder, name: &str, id: &ItemId, file: &File) {
    #[cfg(unix)]
    {
        let _ = file;
        let there = ItemId::at(parent, name).is_ok_and(|now| now == *id);

        if there {
            let _ = unlinkat(parent, name, AtFlags::empty());
        }
    }
    #[cfg(windows)]
    {
        let _ = (parent, name, id);
        let _ = super::below_write_win::delete_with_handle(file);
    }
}

/// Makes the folder `name` of `parent` with the permissions `mode` (nine bits), or fails when anything is there.
#[cfg(unix)]
pub(crate) fn make_dir(parent: &Folder, name: &str, mode: u32) -> io::Result<ItemId> {
    use rustix::fs::{Mode, mkdirat};

    mkdirat(
        parent,
        name,
        Mode::from_bits_truncate((mode & 0o777) as rustix::fs::RawMode),
    )
    .map_err(io::Error::from)?;

    // A folder that cannot be told by its id is not left behind: the caller was told it failed and knows nothing of it.
    new_folder_id(parent, name).inspect_err(|_| {
        let _ = unlinkat(parent, name, AtFlags::REMOVEDIR);
    })
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    /// Makes the next [`new_folder_id`] of this thread fail, as a test says (a disk that cannot be read right after it was
    /// written to).
    pub(crate) static FAIL_NEW_FOLDER_ID: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The id of the folder just made as `name` of `parent`. Linux: the folder is opened by its name without following a link
/// (`O_PATH`, which a folder without access for its owner, as `mode` may ask for, allows) and told by that handle. The open
/// is still a look by name after `mkdirat`, so it does not prove that the folder is the one that was made: a racer of the same
/// user on this computer who swaps another folder in at the name in that instant gets its id told. Elsewhere it is looked at
/// by its name too, the same residual.
#[cfg(target_os = "linux")]
fn new_folder_id(parent: &Folder, name: &str) -> io::Result<ItemId> {
    use rustix::fs::{Mode, OFlags, openat};

    #[cfg(test)]
    if FAIL_NEW_FOLDER_ID.with(|fail| fail.replace(false)) {
        return Err(refusal(io::ErrorKind::Other, "told to fail by a test"));
    }

    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let opened = openat(parent, name, flags, Mode::empty()).map_err(io::Error::from)?;

    ItemId::of_fd(&opened)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn new_folder_id(parent: &Folder, name: &str) -> io::Result<ItemId> {
    // Looked at by its name: a folder without access for its owner (what `mode` may ask for) cannot be opened.
    let stat = rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(io::Error::from)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return Err(refusal(io::ErrorKind::Other, "it changed while it was being made"));
    }

    ItemId::at(parent, name)
}

#[cfg(windows)]
pub(crate) fn make_dir(parent: &Folder, name: &str, _mode: u32) -> io::Result<ItemId> {
    let path = parent.join(name);
    std::fs::create_dir(&path)?;

    ItemId::of_path(&path).inspect_err(|_| {
        let _ = std::fs::remove_dir(&path);
    })
}

/// What [`remove`] takes away.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Removing {
    /// A file, or a link itself; never a folder.
    File,
    /// A folder, only while it is empty.
    Dir,
}

/// Removes the entry `name` of `parent`, as `what` says, when `may` allows it.
pub(crate) fn remove(
    parent: &Folder,
    name: &str,
    hidden: &Hidden,
    what: Removing,
    may: &dyn Fn(&ItemId) -> bool,
) -> io::Result<ItemId> {
    let seen = see(parent, name, hidden)?;

    match (what, seen.kind) {
        (Removing::File, Kind::Dir) => return Err(refusal(io::ErrorKind::IsADirectory, "it is a folder")),
        (Removing::Dir, kind) if kind != Kind::Dir => {
            return Err(refusal(io::ErrorKind::NotADirectory, "it is not a folder"));
        }
        _ => {}
    }

    allow(may, &seen.id)?;
    unlink(parent, name, what, seen.kind)?;

    Ok(seen.id)
}

#[cfg(unix)]
fn unlink(parent: &Folder, name: &str, what: Removing, _kind: Kind) -> io::Result<()> {
    let flags = match what {
        Removing::File => AtFlags::empty(),
        Removing::Dir => AtFlags::REMOVEDIR,
    };

    unlinkat(parent, name, flags).map_err(io::Error::from)
}

#[cfg(windows)]
fn unlink(parent: &Folder, name: &str, what: Removing, kind: Kind) -> io::Result<()> {
    let path = parent.join(name);

    match (what, kind) {
        (Removing::Dir, _) => std::fs::remove_dir(path),
        // A link to a folder is removed as a folder is, the link alone.
        (Removing::File, Kind::Link) => std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir(&path)),
        (Removing::File, _) => std::fs::remove_file(path),
    }
}

/// Renames the entry `from` of `parent` to `to` (a plain name), replacing nothing, when `may` allows it. Gives the id of the
/// entry before and after (the same on Unix).
pub(crate) fn rename(
    parent: &Folder,
    (from, to): (&str, &str),
    hidden: &Hidden,
    may: &dyn Fn(&ItemId) -> bool,
) -> io::Result<(ItemId, ItemId)> {
    let seen = see(parent, from, hidden)?;
    allow(may, &seen.id)?;

    held(parent)?.rename_noreplace(from, to)?;

    #[cfg(unix)]
    let renamed = seen.id.clone();
    // A filesystem that numbers by place in its folder gives a renamed entry another index; one that cannot be read keeps the old.
    #[cfg(windows)]
    let renamed = ItemId::of_path(&parent.join(to)).unwrap_or_else(|_| seen.id.clone());

    Ok((seen.id, renamed))
}

/// Gives the folder `name` of `parent` the permissions `mode` (nine bits) and, when asked, the modification time
/// `modified_s`, when `may` allows it. A link is refused, never followed. Gives the id of the folder before and after:
/// setting a time can change what an item is told by (macOS moves the birth time back when it is given an earlier
/// time), so it is read again from the open handle once the time is set. What is opened is checked to be the folder
/// that `may` was asked about, by its whole id, before anything is set: the open is a look by name, which a folder
/// swapped in after `may` answered must not pass (the device and the inode alone, all that Unix compares, are given
/// again by a system that numbers anew; Windows opens by its path), and the caller hands the ownership of the id
/// given back on.
pub(crate) fn set_folder_meta(
    parent: &Folder,
    name: &str,
    hidden: &Hidden,
    (mode, modified_s): (u32, Option<u32>),
    may: &dyn Fn(&ItemId) -> bool,
) -> io::Result<(ItemId, ItemId)> {
    let seen = see(parent, name, hidden)?;

    match seen.kind {
        Kind::Dir => {}
        Kind::Link => return Err(super::below::through_a_link()),
        _ => return Err(refusal(io::ErrorKind::NotADirectory, "it is not a folder")),
    }

    allow(may, &seen.id)?;

    #[cfg(test)]
    BEFORE_OPEN_FOLDER.with(|hook| {
        if let Some(hook) = hook.borrow_mut().take() {
            hook();
        }
    });

    let folder = open_folder(parent, name, &seen)?;

    // An id that cannot be read is no proof either.
    if id_of_open(&folder).ok().as_ref() != Some(&seen.id) {
        return Err(refusal(io::ErrorKind::Other, "it changed while it was being checked"));
    }

    set_meta(&folder, mode, modified_s, true)?;

    // One that cannot be read keeps the old id: its owner then cannot change it any more, which fails closed.
    let now = id_of_open(&folder).unwrap_or_else(|_| seen.id.clone());

    Ok((seen.id, now))
}

#[cfg(test)]
thread_local! {
    /// Run once by [`set_folder_meta`] between the look and the open of the folder, on this thread: a test swaps the
    /// folder there.
    pub(crate) static BEFORE_OPEN_FOLDER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// The id of what the open handle `file` holds, as it is now.
pub(crate) fn id_of_open(file: &File) -> io::Result<ItemId> {
    #[cfg(unix)]
    let id = ItemId::of_fd(file);
    #[cfg(windows)]
    let id = ItemId::of_file(file);

    id
}

/// Opens the folder `name` of `parent` as it was seen, to give it times and permissions.
#[cfg(unix)]
fn open_folder(parent: &Folder, name: &str, seen: &Seen) -> io::Result<File> {
    super::below::enter(parent, name, &seen.stat, rustix::fs::OFlags::DIRECTORY)
}

#[cfg(windows)]
fn open_folder(parent: &Folder, name: &str, _seen: &Seen) -> io::Result<File> {
    super::open::folder(&parent.join(name))
}

/// Gives the open file or folder `file` the permissions `mode` (nine bits) and the modification time `modified_s`, if any.
/// Windows keeps only the read-only attribute of a file from the permissions.
fn set_meta(file: &File, mode: u32, modified_s: Option<u32>, is_dir: bool) -> io::Result<()> {
    if let Some(seconds) = modified_s {
        let time = UNIX_EPOCH + Duration::from_secs(u64::from(seconds));

        file.set_times(FileTimes::new().set_modified(time))?;
    }

    set_mode(file, mode, is_dir)
}

#[cfg(unix)]
fn set_mode(file: &File, mode: u32, _is_dir: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    file.set_permissions(std::fs::Permissions::from_mode(mode & 0o777))
}

#[cfg(windows)]
fn set_mode(file: &File, mode: u32, is_dir: bool) -> io::Result<()> {
    if is_dir || mode & 0o200 != 0 {
        return Ok(());
    }

    let mut permissions = file.metadata()?.permissions();
    permissions.set_readonly(true);

    file.set_permissions(permissions)
}

/// What [`finish`] could do.
pub(crate) struct Finished {
    /// Whether the permissions and the time were set.
    pub(crate) meta_set: bool,
    /// Whether the file was flushed to the disk, as asked.
    pub(crate) synced: bool,
}

/// Gives the new file `file` its permissions and time, and flushes it when `sync` (the full flush on macOS, as the copy
/// does). A permission or a time the system refuses, and a flush that fails, are told by the result and do not fail the file.
pub(crate) fn finish(file: &File, mode: u32, modified_s: Option<u32>, sync: bool) -> Finished {
    let meta_set = set_meta(file, mode, modified_s, false).is_ok();
    let synced = sync && file.sync_all().is_ok();

    Finished { meta_set, synced }
}

/// The free and the whole space of the disk that holds `folder` (an open folder, or an open file), in bytes.
#[cfg(unix)]
pub(crate) fn space_of(folder: &Folder) -> io::Result<(u64, u64)> {
    let stat = rustix::fs::fstatvfs(folder).map_err(io::Error::from)?;

    Ok((
        stat.f_bavail.saturating_mul(stat.f_frsize),
        stat.f_blocks.saturating_mul(stat.f_frsize),
    ))
}

#[cfg(windows)]
pub(crate) fn space_of(folder: &Folder) -> io::Result<(u64, u64)> {
    Ok((fs4::available_space(folder)?, fs4::total_space(folder)?))
}
