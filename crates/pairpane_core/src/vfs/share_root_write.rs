//! Writing below a shared folder for a paired device: new files and folders, removing, renaming and giving a folder its
//! permissions and time, and making the Inbox. Every path is `<names…>` below the root, and every step is the one the read
//! side takes (see [`super::share_root`]): the folder the entry is in is walked from the root's handle, one folder at a
//! time, with no link followed and a hidden folder not there; and the entry itself is created, removed or renamed by a
//! system call on that folder's handle ([`crate::ops::below_write`]).
//!
//! Nothing is replaced. A new file, a new folder and a new name are taken by calls that fail when something, a link too,
//! is there; so a name that was hidden is taken as `AlreadyExists` too (what a device learns of a hidden name).
//!
//! An item is removed, renamed or given other permissions only when the caller's `may` allows that very item (it is
//! asked by [`ItemId`], right before the system call, on the folder the item is in). A new file or folder is made in a
//! folder below the root only when the caller's `parent_may`, if it gives one, allows that folder (the root itself is not
//! asked about). A
//! `may` that says no is an error with the kind `PermissionDenied` that [`is_refused`] tells from the system's own
//! `PermissionDenied`.
//!
//! Errors keep the kind the system gave and carry a fixed text, as on the read side: never a path and never the system's
//! own words.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use crate::listing::platform;
use crate::ops::below::{self, Folder, Hidden};
use crate::ops::below_write::{self, ItemId, Removing};

use super::RemoteMeta;
use super::share_root::{ShareRoot, check_names, meta_of, refuse};

/// `error` with a text that is fixed and the kind it had: one made with a text of its own is kept, one from the system is
/// told by its kind alone, as the system's words can hold a path. A kind that is not told below is `Other`.
fn kept(error: io::Error) -> io::Error {
    use io::ErrorKind::{
        AlreadyExists, DirectoryNotEmpty, FileTooLarge, Interrupted, InvalidInput, IsADirectory, NotADirectory,
        NotFound, PermissionDenied, QuotaExceeded, ReadOnlyFilesystem, ResourceBusy, StorageFull, Unsupported,
    };

    if error.get_ref().is_some() {
        return error;
    }

    let kind = error.kind();
    let text = match kind {
        NotFound => "it does not exist",
        PermissionDenied => "it is not allowed",
        AlreadyExists => "something with that name is already there",
        DirectoryNotEmpty => "the folder is not empty",
        IsADirectory => "it is a folder",
        NotADirectory => "it is not a folder",
        StorageFull => "the disk is full",
        QuotaExceeded => "the disk quota is used up",
        FileTooLarge => "the file is too large for the disk",
        ReadOnlyFilesystem => "the disk is read-only",
        InvalidInput => "it cannot be used",
        ResourceBusy => "it is in use",
        Interrupted => "it was interrupted",
        Unsupported => "the disk cannot do that",
        _ => return refuse(io::ErrorKind::Other, "it cannot be written"),
    };

    refuse(kind, text)
}

/// What a finished new file is, and what could be done to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// What the file is now (`fstat`): its size and its time.
    pub meta: RemoteMeta,
    /// What the file is told by now: setting its time can change that (see [`ItemId`]), so it is read once more after
    /// it.
    pub id: ItemId,
    /// Whether the permissions and the time asked for were set.
    pub meta_set: bool,
    /// Whether the file was flushed to the disk, as asked.
    pub synced: bool,
}

/// A file being made in a shared folder: created exclusively, readable by its owner only, and written through its own
/// handle. It is removed again when dropped, unless [`NewFile::finish`] kept it.
pub struct NewFile {
    file: File,
    parent: Folder,
    name: String,
    id: ItemId,
    keep: bool,
}

impl NewFile {
    /// What the file is, for the caller to record that it made it.
    pub fn id(&self) -> &ItemId {
        &self.id
    }

    /// Appends `bytes`.
    pub fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes).map_err(kept)
    }

    /// The free and the whole space of the disk that holds the file, in bytes.
    pub fn free_space(&self) -> io::Result<(u64, u64)> {
        #[cfg(unix)]
        let holder = &self.file;
        #[cfg(windows)]
        let holder = &self.parent;

        below_write::space_of(holder).map_err(kept)
    }

    /// Marks the file as downloaded from another computer (see [`crate::ops::mark_downloaded`]; nothing on Linux), through the
    /// file's own handle, so it is known as one that came from the network and the system warns before it is run. Best
    /// effort. Called before [`NewFile::finish`] keeps the file.
    pub fn mark_downloaded(&self) {
        #[cfg(unix)]
        let path = Path::new(&self.name).to_owned();
        #[cfg(windows)]
        let path = self.parent.join(&self.name);

        crate::ops::mark_downloaded(&self.file, &path);
    }

    /// Gives the file the permissions `mode` (the low nine bits are used) and the modification time `modified_s` (seconds
    /// since the Unix epoch), flushes it when `sync`, and keeps it. A permission or time that cannot be set, and a flush
    /// that fails, are told by the result and do not fail the file; any other error removes it.
    pub fn finish(mut self, mode: u32, modified_s: Option<u32>, sync: bool) -> io::Result<Written> {
        let done = below_write::finish(&self.file, mode, modified_s, sync);

        // Read again, and before anything can fail: a file that is removed from here is looked for by this id. One that
        // cannot be read keeps the old (a file whose owner then cannot change it any more).
        if let Ok(id) = below_write::id_of_open(&self.file) {
            self.id = id;
        }
        let meta = meta_of(&self.file)?;

        self.keep = true;

        Ok(Written {
            meta,
            id: self.id.clone(),
            meta_set: done.meta_set,
            synced: done.synced,
        })
    }
}

impl Drop for NewFile {
    /// Removes the file that was not kept: on Unix by its name in its folder, and only while the name is still this file.
    fn drop(&mut self) {
        if !self.keep {
            below_write::discard(&self.parent, &self.name, &self.id, &self.file);
        }
    }
}

impl ShareRoot {
    /// Opens the Inbox `path` for writing, making it (one level, readable by its owner only) when it is not there. Nothing
    /// is followed that was not asked for: a link or a file at `path` is `PermissionDenied` ("the Inbox is not a folder"),
    /// the folder that holds it is opened as a path is (a link there is followed), a folder that is hidden or inside a
    /// hidden one is `NotFound` and is not made, and so is a folder that holds the Inbox that is not there.
    pub fn open_or_make_no_follow(path: &Path, hidden: &Hidden) -> io::Result<Self> {
        platform::check_folder(path).map_err(|text| refuse(io::ErrorKind::InvalidInput, text))?;

        if inbox_kind(path)?.is_none() {
            make_inbox(path, hidden)?;
        }

        match inbox_kind(path)? {
            Some(InboxKind::Folder) => Self::open_hiding_no_follow(path, hidden),
            Some(InboxKind::Other) => Err(refuse(io::ErrorKind::PermissionDenied, "the Inbox is not a folder")),
            None => Err(below::not_there()),
        }
    }

    /// Makes the new file `names` lead to, readable by its owner only and empty. The folders on the way must be there.
    /// Anything at the name, a link too, is `AlreadyExists`. `names` is not empty. When the file is not at the top of the
    /// root and `parent_may` is given, it is asked about the folder the file is made in, right before it is made; none
    /// means any folder will do, and the folder's id is not even read.
    pub fn create_file(&self, names: &[&str], parent_may: Option<&dyn Fn(&ItemId) -> bool>) -> io::Result<NewFile> {
        let (parent, name) = self.parent_and_name(names)?;
        self.allow_parent(&parent, names, parent_may)?;

        let (file, id) = below_write::create(&parent, name).map_err(kept)?;

        Ok(NewFile {
            file,
            parent,
            name: name.to_owned(),
            id,
            keep: false,
        })
    }

    /// Makes the folder `names` lead to, with the permissions `mode` (the low nine bits are used), and gives its id. Anything
    /// at the name is `AlreadyExists`. `names` is not empty. `parent_may` is asked as for [`ShareRoot::create_file`].
    pub fn make_dir(
        &self,
        names: &[&str],
        mode: u32,
        parent_may: Option<&dyn Fn(&ItemId) -> bool>,
    ) -> io::Result<ItemId> {
        let (parent, name) = self.parent_and_name(names)?;
        self.allow_parent(&parent, names, parent_may)?;

        below_write::make_dir(&parent, name, mode).map_err(kept)
    }

    /// Asks `parent_may` about `parent`, the folder the entry `names` lead to is made in, unless that is the root itself or
    /// there is no `parent_may` (nothing is read of the folder then).
    fn allow_parent(
        &self,
        parent: &Folder,
        names: &[&str],
        parent_may: Option<&dyn Fn(&ItemId) -> bool>,
    ) -> io::Result<()> {
        let Some(parent_may) = parent_may else {
            return Ok(());
        };
        if names.len() < 2 {
            return Ok(());
        }

        let id = below_write::id_of_folder(parent).map_err(kept)?;
        if parent_may(&id) {
            Ok(())
        } else {
            Err(below_write::refused())
        }
    }

    /// Removes the file `names` lead to, or the link, which is removed as itself: it is never followed. A folder is
    /// `IsADirectory`. `may` is asked about the item (it is `NotFound` first when it is hidden or not there) right before it
    /// goes; the id of what was removed is given back.
    pub fn remove_file(&self, names: &[&str], may: &dyn Fn(&ItemId) -> bool) -> io::Result<ItemId> {
        let (parent, name) = self.parent_and_name(names)?;

        below_write::remove(&parent, name, &self.hidden, Removing::File, may).map_err(kept)
    }

    /// Removes the folder `names` lead to while it is empty (`DirectoryNotEmpty` otherwise). Anything else there is
    /// `NotADirectory`. As for [`ShareRoot::remove_file`], `may` is asked about it first.
    pub fn remove_dir(&self, names: &[&str], may: &dyn Fn(&ItemId) -> bool) -> io::Result<ItemId> {
        let (parent, name) = self.parent_and_name(names)?;

        below_write::remove(&parent, name, &self.hidden, Removing::Dir, may).map_err(kept)
    }

    /// Renames the item `from` leads to, in its folder, to the plain name `to`, replacing nothing (`AlreadyExists`). `may` is
    /// asked about the item first. Gives the id the item had and the one it has now.
    pub fn rename(&self, from: &[&str], to: &str, may: &dyn Fn(&ItemId) -> bool) -> io::Result<(ItemId, ItemId)> {
        check_names(&[to])?;
        let (parent, name) = self.parent_and_name(from)?;

        below_write::rename(&parent, (name, to), &self.hidden, may).map_err(kept)
    }

    /// Gives the folder `names` lead to the permissions `mode` (the low nine bits are used) and, when `modified_s` is
    /// given, that modification time (seconds since the Unix epoch). A link is refused (`InvalidInput`), never followed;
    /// anything else that is not a folder is `NotADirectory`. As for [`ShareRoot::remove_file`], `may` is asked about it first.
    /// Gives the id the folder had and the one it has now (a time that is set can change it, see [`ItemId`]).
    pub fn set_folder_meta(
        &self,
        names: &[&str],
        mode: u32,
        modified_s: Option<u32>,
        may: &dyn Fn(&ItemId) -> bool,
    ) -> io::Result<(ItemId, ItemId)> {
        let (parent, name) = self.parent_and_name(names)?;

        below_write::set_folder_meta(&parent, name, &self.hidden, (mode, modified_s), may).map_err(kept)
    }

    /// The free and the whole space of the disk that holds the root, in bytes.
    pub fn free_space(&self) -> io::Result<(u64, u64)> {
        below_write::space_of(&self.folder).map_err(kept)
    }

    /// The free and the whole space of the disk that holds the folder the entry `names` lead to is in, in bytes: a folder
    /// below the root may be on another disk than the root. `names` is not empty; the folders on the way must be there.
    pub fn free_space_at(&self, names: &[&str]) -> io::Result<(u64, u64)> {
        let (parent, _) = self.parent_and_name(names)?;

        below_write::space_of(&parent).map_err(kept)
    }

    /// The folder that holds the entry `names` lead to, walked from the root, and the entry's name.
    fn parent_and_name<'a>(&self, names: &[&'a str]) -> io::Result<(Folder, &'a str)> {
        check_names(names)?;

        let Some((name, folders)) = names.split_last() else {
            return Err(refuse(io::ErrorKind::InvalidInput, "the path names nothing"));
        };

        let parent = below::walk_folders_hiding(&self.folder, folders, &self.hidden).map_err(kept)?;

        Ok((parent, name))
    }
}

/// What is at the path of the Inbox, looked at without following a link there.
enum InboxKind {
    Folder,
    Other,
}

#[cfg(unix)]
fn inbox_kind(path: &Path) -> io::Result<Option<InboxKind>> {
    use rustix::fs::{AtFlags, CWD, FileType, statat};
    use rustix::io::Errno;

    match statat(CWD, path, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::Directory => Ok(Some(InboxKind::Folder)),
        Ok(_) => Ok(Some(InboxKind::Other)),
        Err(Errno::NOENT) => Ok(None),
        Err(errno) => Err(kept(io::Error::from(errno))),
    }
}

#[cfg(windows)]
fn inbox_kind(path: &Path) -> io::Result<Option<InboxKind>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(Some(InboxKind::Folder)),
        Ok(_) => Ok(Some(InboxKind::Other)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(kept(error)),
    }
}

/// Makes the Inbox folder `path`, one level: the folder that holds it is opened as a path is, and must be there and not
/// hidden. One that is there by now is used as it is.
#[cfg(unix)]
fn make_inbox(path: &Path, hidden: &Hidden) -> io::Result<()> {
    use rustix::fs::{Mode, mkdirat};
    use rustix::io::Errno;

    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(below::not_there());
    };

    let holder = below::open_root(parent).map_err(kept)?;
    if hidden.covers_folder(&holder).map_err(kept)? {
        return Err(below::not_there());
    }

    match mkdirat(&holder, name, Mode::from_bits_truncate(0o700)) {
        Ok(()) | Err(Errno::EXIST) => Ok(()),
        Err(errno) => Err(kept(io::Error::from(errno))),
    }
}

#[cfg(windows)]
fn make_inbox(path: &Path, hidden: &Hidden) -> io::Result<()> {
    let Some(parent) = path.parent() else {
        return Err(below::not_there());
    };

    if hidden.covers(parent) {
        return Err(below::not_there());
    }

    match std::fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(kept(error)),
    }
}

#[cfg(all(test, unix))]
#[path = "share_root_write_scope_tests.rs"]
mod scope_tests;
