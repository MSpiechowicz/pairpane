//! Replacing a file of the server by a finished temporary file of its folder, so that the old file is never lost and never
//! replaced in one step (a server may have no rename that refuses to replace, and the one that has it does not say so): the
//! target is renamed to a random `.pairpane-` name ending in `.old`, the temporary file is renamed to the target, and only
//! then is the old file removed. When the second rename fails, the old file is renamed back; when that fails too, it stays
//! under its temporary name and the answer says so (and when the second rename got no answer, so that it may have been made,
//! the answer says that the new file may be in place). Before the set-aside and before the rename into place the folder is
//! checked to be where the caller went (see `Home`).
//!
//! The caller owns what a failure means to it: an upload ends its job on a swap seen, a save ends its save.

use std::io;
use std::sync::atomic::AtomicBool;

use crate::vfs::{RemoteFs, RemotePath};

use super::super::copy::in_context;
use super::super::report::{Why, is_marked, refusal};
use super::home::Home;
use super::random_name;

/// Names tried for the old file to be moved aside.
const MAX_ASIDE: u32 = 10;

/// The words of a failure that leaves the old file where it was moved to.
pub(super) const OLD_KEPT: &str = "The old file stays on the server under a name that starts with .pairpane- and ends with .old, and the new one was not put in place";
/// The words of a set-aside whose outcome is not known (the connection was lost, or the server did not answer): the rename may
/// have been made, and the old file may be under its temporary name.
pub(super) const OLD_MAYBE: &str = "The old file may stay on the server under a name that starts with .pairpane- and ends with .old, or under its own name, and the new one was not put in place";
/// The words of a failure of the rename into place whose outcome is not known (the connection was lost, or the server did not
/// answer), when the old file could not be put back either: the new file may be in place, and the old one may stay under its
/// temporary name.
pub(super) const NEW_MAYBE: &str = "The new file may or may not be in place, and the old one may stay on the server under a name that starts with .pairpane- and ends with .old";
pub(super) const OLD_LEFT: &str = "The file was replaced, but the old one stays on the server under a name that starts with .pairpane- and ends with .old";

/// What a replacement came to.
pub(super) enum Replaced {
    /// The new file is in place. `old_left` is why the old one could not be removed, and stays under its temporary name.
    Done { old_left: Option<io::Error> },
    /// The old file was gone by the time it was to be moved aside: nothing was changed.
    Gone,
}

/// Why a replacement was not made.
pub(super) enum NotReplaced {
    /// The folder could not be checked before the set-aside, or was seen not to be where it was: nothing was changed.
    Unchecked(io::Error),
    /// The old file could not be moved aside (see [`not_moved_aside`] for what it says of where the old file is).
    NotAside(io::Error),
    /// The new file could not be put in place after the old one was moved aside.
    NotPlaced {
        /// What the failure says, with where the old file is.
        told: io::Error,
        /// The folder was seen not to be where it was ([`Why::Moved`]).
        moved: bool,
        /// The old file is back under its own name.
        put_back: bool,
    },
}

/// Replaces the file `target` with the temporary file `temp`, both in `dir`, which `home` checks (see the top of this file).
/// `abort` cancels the checks.
pub(super) fn replace_moving_aside(
    fs: &dyn RemoteFs,
    home: &Home,
    dir: &RemotePath,
    (temp, target): (&RemotePath, &RemotePath),
    abort: &AtomicBool,
) -> Result<Replaced, NotReplaced> {
    home.confirm(fs, dir, abort).map_err(NotReplaced::Unchecked)?;

    let aside = match set_aside(fs, dir, target) {
        Ok(Some(aside)) => aside,
        Ok(None) => return Ok(Replaced::Gone),
        Err(error) => return Err(NotReplaced::NotAside(error)),
    };

    // From here the old file is somewhere else: whatever goes wrong puts it back.
    if let Err(error) = home.confirm(fs, dir, abort) {
        return Err(put_old_back(fs, (&aside, target), error));
    }
    if let Err(error) = fs.rename(temp, target) {
        return Err(put_old_back(fs, (&aside, target), error));
    }

    // The new file is in place: a failure to remove the old one is told, and does not undo it.
    let old_left = fs.remove_file(&aside).err().map(|error| in_context(OLD_LEFT, &error));

    Ok(Replaced::Done { old_left })
}

/// Whether the server did not answer `error`'s call (it may have been made).
fn unanswered(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::ConnectionAborted)
}

/// Renames the old file `aside` back to `target`, after `error` kept the new one from being put in place.
fn put_old_back(fs: &dyn RemoteFs, (aside, target): (&RemotePath, &RemotePath), error: io::Error) -> NotReplaced {
    let put_back = fs.rename(aside, target).is_ok();
    let told = if put_back {
        in_context("Kept the old file: the new one could not be put in place", &error)
    } else if unanswered(&error) {
        // The rename into place may have been made, and then it is what keeps the old file from being put back.
        refusal(error.kind(), NEW_MAYBE)
    } else {
        refusal(error.kind(), OLD_KEPT)
    };

    NotReplaced::NotPlaced {
        told,
        moved: is_marked(&error, Why::Moved),
        put_back,
    }
}

/// Renames the old file `target` of `dir` to a name of its own that nothing has. `None` when it is gone by now.
fn set_aside(fs: &dyn RemoteFs, dir: &RemotePath, target: &RemotePath) -> io::Result<Option<RemotePath>> {
    for _ in 0..MAX_ASIDE {
        let aside = dir.join(&random_name(".old")?)?;

        match fs.rename(target, &aside) {
            Ok(()) => return Ok(Some(aside)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(not_moved_aside(&error)),
        }
    }

    Err(refusal(
        io::ErrorKind::AlreadyExists,
        "no free name was found to move the old file aside",
    ))
}

/// What a failed set-aside says. Only an answer that tells the rename was not made (refused, not possible) says the old file
/// was kept; any other (a timeout, a lost connection, an error the server does not explain) leaves it unknown.
fn not_moved_aside(error: &io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput => {
            in_context("Kept the old file: it could not be moved aside", error)
        }
        kind => refusal(kind, OLD_MAYBE),
    }
}
