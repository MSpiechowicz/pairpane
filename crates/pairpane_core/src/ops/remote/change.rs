//! Changes of the names on a server that are not jobs: renaming an item and making folders. Each is a plain blocking
//! function; the caller runs it off the command thread.
//!
//! Both look at the folder before and after the call that changes the server, the way a move does (see `home`): a folder
//! swapped for a link, or one that is not where the way to it leads, changes nothing, and nothing is ever done through a
//! link. Neither is ever retried: a call that is lost may have been done, and the error says so.
//!
//! The errors say what happened in fixed words, with no path in them: that something is at the new name already, that the
//! item or its folder is gone, and, for a call that got no answer, that the change may or may not have been done.

use std::io;
use std::sync::atomic::AtomicBool;

use crate::vfs::{RemoteFs, RemoteKind, RemotePath};

use super::super::report::refusal;
use super::home::{CANCEL_GRACE, Home};
use super::server_folder_steps;
use super::words::{MAKE_FOLDER, RENAME};

/// The mode of a folder made on a server (its own mask may take bits off).
const FOLDER_MODE: u32 = 0o755;

/// Renames the item `from` of the folder `dir` of the server to `to`, never replacing anything. Blocking: call it off the
/// command thread.
///
/// `from` and `to` are single names (see [`server_folder_steps`] for what a name may be, here with no `/` at all, and not
/// one with a trailing `.` or space, which a server on Windows reads as another item: `from` is held to it too). The item
/// is renamed as what it is: a link is renamed as the link itself, and what it leads to is not touched. The new name
/// is looked at first, and anything that is there, a link that leads nowhere included, refuses the rename; so a change of
/// case only is refused on a server that does not tell cases apart. A server that renames a link, a device, a socket or a
/// fifo by looking at the new name through links (OpenSSH does) may replace a link that leads nowhere that is put there
/// between the look and the rename. OpenSSH renames a regular file with a hard link and an unlink, which never replaces;
/// but when the link is refused (FAT or exFAT, some FUSE and network mounts, `fs.protected_hardlinks` for a file of
/// someone else) it falls back to a look and a rename, which can: a dangling link, or anything else put at the new name
/// in that window, is replaced. A folder can replace an empty folder. `rename(2)` does not let a folder replace a
/// non-folder (`ENOTDIR`). The look right before is all a client can do.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidInput`] when a name is not a plain name of a server; [`io::ErrorKind::AlreadyExists`] when
/// something is at `to`; [`io::ErrorKind::NotFound`] when `from` or `dir` is gone; [`io::ErrorKind::Unsupported`] when the
/// server cannot say where a folder is or where a link points, or `dir` is reached through a link it does not resolve;
/// [`io::ErrorKind::Other`] when the folder is not where it was, before or after the call (the text says so); and the
/// kind of the server's own error otherwise. A call that is lost (the server did not answer) says the item may or may not
/// have been renamed. No text holds a path.
pub fn rename_on_server(fs: &dyn RemoteFs, dir: &RemotePath, from: &str, to: &str) -> io::Result<()> {
    let (from, to) = (dir.join(plain(from)?)?, dir.join(plain(to)?)?);
    let never = AtomicBool::new(false);
    let home = Home::of(fs, dir, Some(&RENAME), &never).map_err(fixed)?;

    // Nothing is replaced: whatever is at the new name, a link that leads nowhere included, refuses the rename.
    if fs.lstat(&to).map_err(fixed)?.is_some() {
        return Err(taken());
    }

    home.confirm(fs, dir, &never)?;
    fs.rename(&from, &to).map_err(|error| {
        unanswered(
            fixed(error),
            "The server did not answer: the item may or may not have been renamed",
        )
    })?;

    home.confirm_after(fs, dir, (&never, CANCEL_GRACE))
}

/// Makes the folders of `relative` (see [`server_folder_steps`]) one inside the other, starting in the folder `dir` of the
/// server, and returns the first part. Blocking: call it off the command thread.
///
/// A real folder that is on the way already is used as it is; a link or a file on the way is refused, and nothing is made
/// through a link. The last folder must be new. Folders made before a failure stay. Each folder is made with the mode
/// `0o755` (the server's own mask may take bits off).
///
/// # Errors
///
/// Those of [`server_folder_steps`]; [`io::ErrorKind::AlreadyExists`] when the last folder is there already;
/// [`io::ErrorKind::InvalidInput`] when a name on the way is a link or a file; [`io::ErrorKind::NotFound`] when `dir` is
/// gone; the others of [`rename_on_server`], with a lost call saying the folder may or may not have been made.
pub fn make_server_folders(fs: &dyn RemoteFs, dir: &RemotePath, relative: &str) -> io::Result<String> {
    let steps = server_folder_steps(relative)?;
    let never = AtomicBool::new(false);
    let home = Home::of(fs, dir, Some(&MAKE_FOLDER), &never).map_err(fixed)?;
    let mut parent = dir.clone();

    for (index, step) in steps.iter().enumerate() {
        let path = parent.join(step)?;
        let last = index + 1 == steps.len();

        match fs.lstat(&path).map_err(fixed)? {
            None => make_one(fs, &home, (&parent, &path))?,
            Some(meta) if meta.kind == RemoteKind::Dir && !last => {}
            Some(_) if last => return Err(taken()),
            Some(_) => {
                return Err(refusal(
                    io::ErrorKind::InvalidInput,
                    "nothing is made through a link or a file",
                ));
            }
        }

        parent = path;
    }

    Ok(steps[0].to_owned())
}

/// Makes the folder `path` in `parent`, checked right before and right after.
fn make_one(fs: &dyn RemoteFs, home: &Home, (parent, path): (&RemotePath, &RemotePath)) -> io::Result<()> {
    let never = AtomicBool::new(false);

    home.confirm(fs, parent, &never)?;
    fs.make_dir(path, FOLDER_MODE).map_err(|error| {
        unanswered(
            fixed(error),
            "The server did not answer: the folder may or may not have been made",
        )
    })?;

    home.confirm_after(fs, parent, (&never, CANCEL_GRACE))
}

/// `name` as one name of an item of a server, or the error of one that is not.
fn plain(name: &str) -> io::Result<&str> {
    match server_folder_steps(name) {
        Ok(steps) if steps.len() == 1 => Ok(steps[0]),
        _ => Err(refusal(
            io::ErrorKind::InvalidInput,
            "that is not a name an item on a server can have",
        )),
    }
}

/// The error of a name that is taken.
fn taken() -> io::Error {
    refusal(io::ErrorKind::AlreadyExists, "An item with that name already exists.")
}

/// `error`, with a fixed text when it says that the item or the folder it is in is gone, or that the name is taken.
fn fixed(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::NotFound => refusal(io::ErrorKind::NotFound, "This item or its folder no longer exists."),
        io::ErrorKind::AlreadyExists => taken(),
        _ => error,
    }
}

/// `error`, with `said` as its text when the server did not answer, so that what it was asked may be done.
fn unanswered(error: io::Error, said: &'static str) -> io::Error {
    match error.kind() {
        kind @ (io::ErrorKind::TimedOut | io::ErrorKind::ConnectionAborted) => refusal(kind, said),
        _ => error,
    }
}
