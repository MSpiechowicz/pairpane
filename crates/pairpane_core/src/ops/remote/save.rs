//! Saving a file of a server from the editor: the new text goes to a temporary file of the file's own folder, which is
//! checked by reading it back, and then takes the old file's place, so that a save that fails anywhere leaves the old file
//! on the server as it was, byte for byte, under its own name.
//!
//! The order of a save is fixed:
//!
//! 1. The folder is looked at once (see `Home`) and must be the one the file was opened from (`Expected::folder`, as the
//!    server said it was then): a folder swapped for another since is not saved into, whatever the user answers.
//! 2. The file is looked at by its name (never followed): a link, a folder or anything that is not a regular file is
//!    refused, even for a save that forces. A file that is not what the editor read (its `revision`) is answered, not
//!    written, unless the save forces; one that is gone likewise.
//! 3. The folder is checked, and the temporary file `.pairpane-<16 hex>.part` is made new in it, private (`0o600`), written,
//!    finished (flushed, with the file's own mode and the time of now), checked to be as large as the text, and read back
//!    and hashed: a file that is not exactly the text is never put in place.
//! 4. The file is looked at again. An existing file is replaced as an upload replaces one (see `replace`): the folder is
//!    checked, the old file is renamed to a `.pairpane-<16 hex>.old` name, the folder is checked again, the new file is
//!    renamed to the name, and the old one is removed. A file that is gone is made with a rename that refuses to replace,
//!    after the folder is checked.
//! 5. The folder is checked once more. A folder that is not where it was ends the save with an error that says the file may
//!    be in another folder; one that cannot be checked is a save with a note.
//!
//! Nothing is retried: a call that changes the server and gets no answer may have been done, and the error says so. A
//! folder seen not to be where it was ends the save at once: nothing more is changed on the server, but the put-back of
//! the old file where it was set aside, and the removal of the save's own temporary file.
//!
//! A new file is made with the mode of the one it replaces (`0o644` for one that is made again, where there was no file to
//! take it from; `0o600` for a replaced file whose mode the server did not say). The owner, group, hard links and ACLs of the
//! old file are not kept, since a rename gives the name to another file: it belongs to the user that signed in, with their
//! default group. A mode without the permission for the owner to read is raised for the read-back, kept, and told. A server
//! that does not take the mode is refused before anything is put in place. The window between the last look at the name and
//! the set-aside stays open, as in every upload.

use std::io;
use std::sync::atomic::AtomicBool;

use crate::model::EditSaved;
use crate::vfs::{RemoteFs, RemotePath, WriteEnd};
use crate::view::Refusals;

use super::super::report::{Why, is_marked, refusal};
use super::fetch::{check_kind, not_found_as_gone, server_revision};
use super::home::{CANCEL_GRACE, Home};
use super::read_back::hash_of;
use super::replace::{NotReplaced, OLD_LEFT, Replaced, replace_moving_aside};
use super::up_local::check_server_name;
use super::up_send::{Discard, Made, OTHERS, OWNER_READ, create_unique, whole};
use super::words::SAVE;

/// The longest name a server's file system takes, in bytes.
const MAX_NAME_BYTES: usize = 255;

/// Bytes handed to the server's writer in one write.
const CHUNK: usize = 256 * 1024;

/// The mode of a file that is made again, where the old one is gone and its mode with it.
const NEW_MODE: u32 = 0o644;

/// The mode of a file that replaces one whose mode the server did not say: no one else may read it. A server that says nothing
/// of a file it holds gives no reason to make the file more open than it may have been.
const UNKNOWN_MODE: u32 = 0o600;

/// The words a name that is not a regular file is refused in when it is to be saved.
const SAVED: Refusals = Refusals {
    link: "this is a link on the server: only regular files are saved",
    folder: "this is a folder on the server: only regular files are saved",
    other: "this is not a regular file on the server: only regular files are saved",
};

pub(super) const NOT_ANSWERED_BEFORE: &str = "The server did not answer: the file was not saved";
pub(super) const NOT_ANSWERED_AFTER: &str = "The server did not answer: the file may or may not have been saved";
pub(super) const OTHER_FOLDER: &str =
    "The folder on the server is not the one the file was opened from, so it was not saved";
pub(super) const MODE_NOT_TAKEN: &str = "the server did not take the file's permissions, so it was not saved";
pub(super) const NOT_WHOLE: &str = "the file on the server is not as large as what was saved";
pub(super) const NOT_THE_TEXT: &str = "the file on the server does not match what was saved";
pub(super) const MODE_KEPT: &str = "Saved, but it keeps the permission to be read by its owner, which the check needed";

/// What the editor knows of the file it saves over.
pub struct Expected<'a> {
    /// The revision (see [`server_revision`]) the text was read at, or the last save gave.
    pub revision: &'a str,
    /// The folder as the server said it was (links resolved) when the file was opened: the save refuses another.
    pub folder: &'a RemotePath,
    /// Save although the file changed, or is gone.
    pub force: bool,
}

/// What is at the name of the file now, for a save.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Landing {
    /// A regular file, which the save replaces; it has this mode.
    Replace(u32),
    /// Nothing: the file is made, with a rename that refuses to replace.
    New,
    /// Not what the editor read (`gone`: nothing is there): the save is answered, not made.
    Changed { gone: bool },
}

/// Saves `bytes` as the file `name` of the folder `dir` of the server, as the module says. Blocking: call it off the command
/// thread. The server is asked nothing, and no thread is made, before `name` is checked.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidInput`] for a name that is not a plain name of a server (longer than 255 bytes, or one a server on
/// Windows reads as another), a link, a folder or anything that is not a regular file at the name;
/// [`io::ErrorKind::NotFound`] when the folder is gone; [`io::ErrorKind::Unsupported`] when the server cannot say where a
/// folder is or a link points, or the folder is reached through a link it does not resolve, and when it does not take the
/// file's permissions; [`io::ErrorKind::Other`] when the folder is not the one the file was opened from, or not where it was
/// before or after a change (the text says so); [`io::ErrorKind::InvalidData`] when what the server holds is not the text;
/// and the kind of the server's own error otherwise. A call that is lost says the file may or may not have been saved, and
/// where the old file is. No text holds a path or any of the file.
pub fn save_on_server(
    fs: &dyn RemoteFs,
    dir: &RemotePath,
    name: &str,
    bytes: &[u8],
    expected: &Expected<'_>,
) -> io::Result<EditSaved> {
    check_name(name)?;
    let target = dir.join(name)?;
    let never = AtomicBool::new(false);
    let home = Home::of(fs, dir, Some(&SAVE), &never).map_err(not_found_as_gone)?;

    if home.resolved() != Some(expected.folder) {
        return Err(refusal(io::ErrorKind::Other, OTHER_FOLDER));
    }

    let first = landing(fs, &target, expected)?;
    let mode = match first {
        Landing::Changed { gone } => return Ok(EditSaved::Changed { gone }),
        Landing::Replace(mode) => mode,
        Landing::New => NEW_MODE,
    };

    home.confirm(fs, dir, &never)?;
    let (temp, mut leftover, written) = write_temp(fs, dir, bytes, mode)?;

    // What is at the name may have changed while the temporary file was written and read back.
    let at = match first {
        Landing::Replace(_) => landing(fs, &target, expected)?,
        other => other,
    };
    let mut notes = Vec::new();

    let placed = match at {
        Landing::Changed { gone } => return Ok(EditSaved::Changed { gone }),
        Landing::Replace(_) => {
            match replace_moving_aside(fs, &home, dir, (&temp, &target), &never) {
                Ok(Replaced::Done { old_left }) => {
                    if old_left.is_some() {
                        notes.push(OLD_LEFT);
                    }

                    true
                }
                // The old file went between the look and the set-aside: the folder is still where it was, or this is a swap.
                Ok(Replaced::Gone) => {
                    home.confirm(fs, dir, &never)?;
                    if !expected.force {
                        return Ok(EditSaved::Changed { gone: true });
                    }

                    rename_in(fs, &home, dir, (&temp, &target))?
                }
                Err(
                    NotReplaced::Unchecked(error)
                    | NotReplaced::NotAside(error)
                    | NotReplaced::NotPlaced { told: error, .. },
                ) => return Err(error),
            }
        }
        Landing::New => rename_in(fs, &home, dir, (&temp, &target))?,
    };

    // Taken by someone else meanwhile: not the file that was asked to be made again. The guard removes the temporary file.
    if !placed {
        return Ok(EditSaved::Changed { gone: false });
    }
    leftover.keep = true;

    match home.confirm_after(fs, dir, (&never, CANCEL_GRACE)) {
        Ok(()) => {}
        Err(error) if is_marked(&error, Why::Moved) => return Err(error),
        Err(_) => notes.push(SAVE.after.1),
    }
    if written.raised {
        notes.push(MODE_KEPT);
    }

    Ok(EditSaved::Saved {
        size: written.size,
        revision: written.revision,
        note: (!notes.is_empty()).then(|| notes.join(". ")),
    })
}

/// What the server holds of the temporary file once it is written.
struct Written {
    size: u64,
    revision: String,
    /// The permission to read for the owner was added to the mode, which lacked it.
    raised: bool,
}

/// Checks `name` as a name of a file to be made on a server.
fn check_name(name: &str) -> io::Result<()> {
    if name.len() > MAX_NAME_BYTES {
        return Err(refusal(
            io::ErrorKind::InvalidInput,
            "This name is too long for a server",
        ));
    }

    check_server_name(name)
}

/// What is at `target`, looked at by its own name: nothing is followed.
fn landing(fs: &dyn RemoteFs, target: &RemotePath, expected: &Expected<'_>) -> io::Result<Landing> {
    let Some(meta) = fs.lstat(target).map_err(not_found_as_gone)? else {
        return Ok(if expected.force {
            Landing::New
        } else {
            Landing::Changed { gone: true }
        });
    };

    check_kind(meta.kind, &SAVED)?;

    if !expected.force && server_revision(&meta) != expected.revision {
        return Ok(Landing::Changed { gone: false });
    }

    Ok(Landing::Replace(meta.mode.unwrap_or(UNKNOWN_MODE) & 0o777))
}

/// Makes the temporary file in `dir`, writes `bytes` to it, finishes it with `mode` and reads it back: it is exactly `bytes`,
/// or this fails and the file is gone (the writer, and the guard that is returned, remove it).
fn write_temp<'a>(
    fs: &'a dyn RemoteFs,
    dir: &RemotePath,
    bytes: &[u8],
    mode: u32,
) -> io::Result<(RemotePath, Discard<'a>, Written)> {
    // A private file for a server that has said it cannot give a mode, and makes files with its own: it would be open to others
    // while it is written, and cannot be made private after. It is refused before a file is made, as an upload is.
    if !fs.creates_private() && mode & OTHERS == 0 && fs.can_set_mode() == Some(false) {
        return Err(refusal(io::ErrorKind::Unsupported, MODE_NOT_TAKEN));
    }

    let never = AtomicBool::new(false);
    let Made {
        path,
        mut writer,
        guard,
        ..
    } = create_unique(fs, dir, ".part").map_err(|error| unanswered(error, NOT_ANSWERED_BEFORE))?;

    for chunk in bytes.chunks(CHUNK) {
        writer.write(chunk, &never)?;
    }

    // A file nobody can read is not read back: it keeps the permission to, as an upload's does.
    let end = WriteEnd {
        mode: mode | OWNER_READ,
        modified_s: None,
        sync: true,
    };
    let done = writer.finish(&end, &never);
    let meta = done.meta?;

    // From here the writer leaves the file where it is.
    drop(writer);

    let size = bytes.len() as u64;
    if !whole(&meta, size) {
        return Err(refusal(io::ErrorKind::InvalidData, NOT_WHOLE));
    }
    if done.meta_set.is_err() {
        return Err(refusal(io::ErrorKind::Unsupported, MODE_NOT_TAKEN));
    }

    let stored = hash_of(fs, &path, (size, NOT_WHOLE), &never, &mut || Ok(()))?;
    if stored != blake3::hash(bytes) {
        return Err(refusal(io::ErrorKind::InvalidData, NOT_THE_TEXT));
    }

    let written = Written {
        size,
        revision: server_revision(&meta),
        raised: mode & OWNER_READ == 0,
    };

    Ok((path, guard, written))
}

/// Puts the temporary file `temp` at the name `target` of `dir` with a rename that refuses to replace, after the folder is
/// checked. `false` when the name was taken meanwhile.
fn rename_in(
    fs: &dyn RemoteFs,
    home: &Home,
    dir: &RemotePath,
    (temp, target): (&RemotePath, &RemotePath),
) -> io::Result<bool> {
    let never = AtomicBool::new(false);

    home.confirm(fs, dir, &never)?;

    match fs.rename(temp, target) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(unanswered(error, NOT_ANSWERED_AFTER)),
    }
}

/// `error`, with `said` as its text when the server did not answer, so that what it was asked may have been done.
fn unanswered(error: io::Error, said: &'static str) -> io::Error {
    match error.kind() {
        kind @ (io::ErrorKind::TimedOut | io::ErrorKind::ConnectionAborted) => refusal(kind, said),
        _ => error,
    }
}
