//! A folder this computer shares with a paired device: a path the device asks for, `/<root>/<names…>`, is looked up below
//! the root without ever following a link below it.
//!
//! The root itself may be reached through a link: the user chose it, and a link to a folder is the folder. Everything
//! below it is walked by [`crate::ops::below`]: a link on the way, a link at the end of it, a file where a folder should
//! be and an entry that is not a regular file where a file should be are refused. A link below the root is shown as what
//! it is ([`RemoteKind::Link`]) and never opened, so what a device sees never leaves the root.
//!
//! A root may be given a [`Hidden`] set of folders: they are not there for a device, wherever the path to them leads (see
//! [`crate::ops::below`]). A root that is one of them, or inside one, cannot be opened.
//!
//! Every name must be one plain name (see [`platform::is_plain_name`]). Errors carry a fixed text: never a path, never what
//! a link leads to and never the system's own words for what failed. What a caller learns from one is its kind.

use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::listing::platform;
use crate::ops::below::{self, Folder};

pub use crate::ops::below::Hidden;
pub use crate::ops::below_write::{ItemId, is_refused};

pub use super::share_root_write::{NewFile, Written};

use super::{RemoteEntry, RemoteKind, RemoteMeta};

/// A folder that is shared, held open.
pub struct ShareRoot {
    pub(super) folder: Folder,
    pub(super) hidden: Hidden,
}

impl ShareRoot {
    /// Opens the shared folder `path`: an absolute path on a local drive (no `.` or `..`, no network or device path), that
    /// is a folder, or a link to one.
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_hiding(path, &Hidden::none())
    }

    /// [`ShareRoot::open`] for a root that hides the folders of `hidden`: they are not listed, looked at or read, and a
    /// root that is one of them, or inside one, is `NotFound`.
    pub fn open_hiding(path: &Path, hidden: &Hidden) -> io::Result<Self> {
        Self::open_with(path, hidden, below::open_root)
    }

    /// [`ShareRoot::open_hiding`] for a folder that nobody picked (the Inbox): a link at `path`, or a junction, is not
    /// followed, and the folder is `NotFound` as if it were not there.
    pub fn open_hiding_no_follow(path: &Path, hidden: &Hidden) -> io::Result<Self> {
        Self::open_with(path, hidden, below::open_root_no_follow)
    }

    fn open_with(path: &Path, hidden: &Hidden, open_root: fn(&Path) -> io::Result<Folder>) -> io::Result<Self> {
        platform::check_folder(path).map_err(|text| refuse(io::ErrorKind::InvalidInput, text))?;

        let folder = open_root(path).map_err(fixed)?;

        #[cfg(windows)]
        if !std::fs::metadata(path).map_err(fixed)?.is_dir() {
            return Err(refuse(io::ErrorKind::InvalidInput, "the shared folder is not a folder"));
        }

        #[cfg(unix)]
        let covered = hidden.covers_folder(&folder).map_err(fixed)?;
        #[cfg(windows)]
        let covered = hidden.covers(path);

        if covered {
            return Err(below::not_there());
        }

        Ok(Self {
            folder,
            hidden: hidden.clone(),
        })
    }

    /// What `names` below the root are, looked at without following a link: a link is [`RemoteKind::Link`]. No names
    /// are the root itself. `None` when it is not there, or when a folder on the way is not.
    pub fn lstat(&self, names: &[&str]) -> io::Result<Option<RemoteMeta>> {
        check_names(names)?;

        let Some((last, folders)) = names.split_last() else {
            return folder_meta(&self.folder).map(Some).map_err(fixed);
        };

        let found = below::walk_folders_hiding(&self.folder, folders, &self.hidden)
            .and_then(|dir| entry_meta(&dir, last, &self.hidden));

        match found {
            Ok(meta) => Ok(Some(meta)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(fixed(error)),
        }
    }

    /// The entries of the folder `names` lead to (the root for no names), each as it is itself (`lstat`). A name that is
    /// not valid UTF-8 or not a plain name is left out: it could not be asked for. More than `cap` entries is an
    /// `InvalidData` error, and `cancel` is looked at before each entry (`Interrupted`).
    pub fn read_dir(&self, names: &[&str], cap: usize, cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
        check_names(names)?;

        let folder = below::walk_folders_hiding(&self.folder, names, &self.hidden).map_err(fixed)?;

        list(&folder, &self.hidden, cap, cancel).map_err(fixed)
    }

    /// Opens the regular file `names` lead to for reading, with what the open file is (`fstat`). A link anywhere below the
    /// root, a folder, a pipe, a device or a socket is refused; a pipe is never waited on. `names` is not empty.
    pub fn open_file(&self, names: &[&str]) -> io::Result<(File, RemoteMeta)> {
        check_names(names)?;

        let (file, _) = below::open_regular_hiding(&self.folder, names, &self.hidden).map_err(fixed)?;
        let meta = meta_of(&file)?;

        Ok((file, meta))
    }
}

/// What an open file is now (`fstat`): the size and the time it has at this moment, for the end of a read.
pub fn meta_of(file: &File) -> io::Result<RemoteMeta> {
    #[cfg(unix)]
    let meta = rustix::fs::fstat(file)
        .map(|stat| meta_of_stat(&stat))
        .map_err(io::Error::from);
    #[cfg(windows)]
    let meta = file.metadata().map(|meta| meta_of_std(&meta));

    meta.map_err(fixed)
}

/// An error of this module, with a text that is fixed.
pub(super) fn refuse(kind: io::ErrorKind, text: &'static str) -> io::Error {
    io::Error::new(kind, text)
}

/// `error` with a text that is fixed: one made with a text of its own (see [`refuse`]) is kept, one from the system is
/// told by its kind alone, as the system's words can hold a path.
fn fixed(error: io::Error) -> io::Error {
    if error.get_ref().is_some() {
        return error;
    }

    match error.kind() {
        io::ErrorKind::NotFound => refuse(io::ErrorKind::NotFound, "it does not exist"),
        io::ErrorKind::PermissionDenied => refuse(io::ErrorKind::PermissionDenied, "it is not allowed"),
        io::ErrorKind::Interrupted => refuse(io::ErrorKind::Interrupted, "it was interrupted"),
        _ => refuse(io::ErrorKind::Other, "it cannot be read"),
    }
}

/// Checks that every name is one plain name that may be opened on this platform.
pub(super) fn check_names(names: &[&str]) -> io::Result<()> {
    if names.iter().all(|name| is_askable(name)) {
        Ok(())
    } else {
        Err(refuse(
            io::ErrorKind::InvalidInput,
            "the path has a name that cannot be opened",
        ))
    }
}

fn is_askable(name: &str) -> bool {
    platform::is_plain_name(name) && !platform::is_unsafe_name(name)
}

/// The entries of a listing as they are met: the cancel, the limit, and the entries that are gone (or hidden) by the time
/// they are looked at.
struct Listing<'a> {
    entries: Vec<RemoteEntry>,
    cap: usize,
    cancel: &'a AtomicBool,
}

impl<'a> Listing<'a> {
    fn new(cap: usize, cancel: &'a AtomicBool) -> Self {
        Self {
            entries: Vec::new(),
            cap,
            cancel,
        }
    }

    /// Looked at before each entry.
    fn check_cancel(&self) -> io::Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }

        Ok(())
    }

    /// Adds an entry with what looking at it said. An entry that is not there is left out.
    fn add(&mut self, name: String, meta: io::Result<RemoteMeta>) -> io::Result<()> {
        let meta = match meta {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };

        if self.entries.len() >= self.cap {
            return Err(too_many());
        }

        self.entries.push(RemoteEntry { name, meta });

        Ok(())
    }
}

/// What the entries of `folder` are, each as itself.
#[cfg(unix)]
fn list(folder: &Folder, hidden: &Hidden, cap: usize, cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
    let mut listing = Listing::new(cap, cancel);

    for item in rustix::fs::Dir::read_from(folder).map_err(io::Error::from)? {
        listing.check_cancel()?;

        let item = item.map_err(io::Error::from)?;
        let Ok(name) = item.file_name().to_str() else {
            continue;
        };

        // `.` and `..` are not plain names.
        if !is_askable(name) {
            continue;
        }

        listing.add(name.to_owned(), entry_meta(folder, name, hidden))?;
    }

    Ok(listing.entries)
}

#[cfg(windows)]
fn list(folder: &Folder, hidden: &Hidden, cap: usize, cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
    let mut listing = Listing::new(cap, cancel);
    let may_hold = hidden.may_hold(folder);

    for item in std::fs::read_dir(folder)? {
        listing.check_cancel()?;

        let item = item?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };

        if !is_askable(&name) {
            continue;
        }

        // Windows does not follow a link for the metadata of a directory entry.
        let meta = if may_hold && hidden.hides(&item.path()) {
            Err(below::not_there())
        } else {
            item.metadata().map(|meta| meta_of_std(&meta))
        };

        listing.add(name, meta)?;
    }

    Ok(listing.entries)
}

fn too_many() -> io::Error {
    refuse(io::ErrorKind::InvalidData, "the folder has too many entries")
}

/// What the entry `name` of `folder` is, itself and not what it leads to.
#[cfg(unix)]
fn entry_meta(folder: &Folder, name: &str, hidden: &Hidden) -> io::Result<RemoteMeta> {
    below::look_visible(folder, name, hidden).map(|stat| meta_of_stat(&stat))
}

#[cfg(windows)]
fn entry_meta(folder: &Folder, name: &str, hidden: &Hidden) -> io::Result<RemoteMeta> {
    let path = folder.join(name);

    if hidden.hides(&path) {
        return Err(below::not_there());
    }

    std::fs::symlink_metadata(path).map(|meta| meta_of_std(&meta))
}

/// What the folder itself is, when the root is asked about.
#[cfg(unix)]
fn folder_meta(folder: &Folder) -> io::Result<RemoteMeta> {
    meta_of(folder)
}

#[cfg(windows)]
fn folder_meta(folder: &Folder) -> io::Result<RemoteMeta> {
    std::fs::metadata(folder).map(|meta| meta_of_std(&meta))
}

/// `value` as a wide integer, whatever the width and the sign the system gives the field (they differ between systems).
#[cfg(unix)]
fn wide(value: impl Into<i128>) -> i128 {
    value.into()
}

/// What a `stat` says, filled as the SFTP client fills it: the kind, the size (0 for a folder), the time of the last
/// modification in whole milliseconds, and the nine permission bits.
#[cfg(unix)]
fn meta_of_stat(stat: &rustix::fs::Stat) -> RemoteMeta {
    use rustix::fs::{FileType, Mode};

    let kind = match FileType::from_raw_mode(stat.st_mode) {
        FileType::Directory => RemoteKind::Dir,
        FileType::RegularFile => RemoteKind::File,
        FileType::Symlink => RemoteKind::Link,
        _ => RemoteKind::Other,
    };

    let size = if kind == RemoteKind::Dir {
        0
    } else {
        u64::try_from(wide(stat.st_size)).unwrap_or(0)
    };

    let modified = wide(stat.st_mtime) * 1000 + wide(stat.st_mtime_nsec) / 1_000_000;
    let permissions = wide(Mode::from_raw_mode(stat.st_mode).bits()) & 0o777;

    RemoteMeta {
        kind,
        size,
        modified_ms: i64::try_from(modified).ok(),
        mode: u32::try_from(permissions).ok(),
    }
}

/// What the metadata of a file says, in the same fields (Windows has no permission bits to tell).
#[cfg(windows)]
fn meta_of_std(meta: &std::fs::Metadata) -> RemoteMeta {
    let file_type = meta.file_type();

    let kind = if file_type.is_symlink() {
        RemoteKind::Link
    } else if file_type.is_dir() {
        RemoteKind::Dir
    } else if file_type.is_file() {
        RemoteKind::File
    } else {
        RemoteKind::Other
    };

    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|since| i64::try_from(since.as_millis()).ok());

    RemoteMeta {
        kind,
        size: if kind == RemoteKind::Dir { 0 } else { meta.len() },
        modified_ms: modified,
        mode: platform::mode(meta).map(|mode| mode & 0o777),
    }
}
