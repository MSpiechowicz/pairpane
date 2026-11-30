//! Reading one file of a server whole, for a viewer or an editor: what the file is is looked at first (a link, a folder or
//! anything that is not a regular file is refused, and nothing is read through a link), then the open file is asked its
//! kind and size again (the name may have been swapped between the look and the open), the bytes are read to where the
//! caller wants them, and the file and its name are looked at once more at the end: a file that grew or shrank while it was
//! read, or a name that is another file or none by then (a folder swapped for a link and back), is refused, never cut.
//!
//! SFTP has no open that refuses a link, so a link swapped in for the file between the look and the open is followed by the
//! open: the open file is then compared with what the look said (kind, size, time and mode), and one that differs is refused
//! as changed. SFTP gives no identity of a file or a folder, so what is compared is kind, size, time (whole seconds) and
//! mode: a link to a file with the same size, time and mode as the one looked at, swapped in for the open and back before
//! the last look, goes unseen, and so does a folder of the file replaced by another one at the same path. Someone who may
//! rename the folder or one above it can do either; a save never goes through a link (see `save`), but it may then write
//! what was read elsewhere into the folder at the path the file was opened from.

use std::io::{self, Write};
use std::sync::atomic::AtomicBool;

use crate::vfs::{RemoteFs, RemoteKind, RemoteMeta, RemotePath};

use crate::view::Refusals;

use super::super::report::refusal;
use super::read_back::pump_from_server;
use super::up_local::check_server_target;

/// What the server says of a file or folder that is not there (or of a file that went while it was read): fixed words.
pub(super) const GONE: &str = "This file or its folder no longer exists on the server.";

/// A file of a server read whole, or not read because it is too big.
#[derive(Debug)]
pub enum Fetched<W> {
    /// Every byte of the file went into `into` (what the caller's `open` made). `meta` is what the server said of the open
    /// file before the read, and `revision` is [`server_revision`] of it.
    Read {
        into: W,
        meta: RemoteMeta,
        revision: String,
    },
    /// The file is bigger than the caller takes: it is `size` bytes, as the server said before anything was read.
    TooLarge { size: u64 },
}

/// What the server says a file is now, as one text a later look is compared with: its size and its time of last
/// modification (whole seconds on SFTP, `none` for a server that does not say). Not a hash: a file rewritten to the same size
/// within the same second goes unseen, and a server with no times compares sizes only.
pub fn server_revision(meta: &RemoteMeta) -> String {
    match meta.modified_ms {
        Some(modified) => format!("server-{}-{modified}", meta.size),
        None => format!("server-{}-none", meta.size),
    }
}

/// Reads the regular file `name` of the folder `dir` of the server, at most `most` bytes, into the `Write` that `open` makes
/// once the file is known to be a regular file that fits (it is given the size). Blocking: call it off the command thread.
/// The read is not repeated, and it is not cancelled: it ends at the limits of the requests.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidInput`] when the name is not one a server on any system reads as itself, or is a link, a folder
/// or anything that is not a regular file; [`io::ErrorKind::NotFound`] when the file or its folder is gone;
/// [`io::ErrorKind::InvalidData`] when the file changed while it was read (its size is not the one the server said, or its
/// size or time differ at the end, or the name is no longer that file); and the error of the server or of `open` or of the write otherwise.
pub fn fetch_server_file<W: Write>(
    fs: &dyn RemoteFs,
    dir: &RemotePath,
    name: &str,
    most: u64,
    open: impl FnOnce(u64) -> io::Result<W>,
) -> io::Result<Fetched<W>> {
    check_server_target(name)?;
    let path = dir.join(name)?;

    // The name is looked at, never followed: a link is refused, and a file too big is told before it is opened.
    let seen = fs.lstat(&path).map_err(not_found_as_gone)?.ok_or_else(gone)?;
    check_kind(seen.kind, &OPENED)?;
    if seen.size > most {
        return Ok(Fetched::TooLarge { size: seen.size });
    }

    let mut reader = fs.open_read(&path).map_err(not_found_as_gone)?;

    // What is open now is looked at again: the name may be another file by now (a link swapped in for it is followed by the
    // open), and then it is not what was looked at.
    let meta = reader.meta()?;
    check_kind(meta.kind, &OPENED)?;
    if !same_file(&seen, &meta) {
        return Err(changed());
    }
    if meta.size > most {
        return Ok(Fetched::TooLarge { size: meta.size });
    }

    // Only the room that `open` made is written to: a server that sends more than the size it said (up to one byte more, to
    // tell so) is not followed past it, however much the caller takes.
    let mut into = open(meta.size)?;
    let never = AtomicBool::new(false);
    let got = pump_from_server(&mut *reader, &never, most.min(meta.size), &mut into, &mut || Ok(()))?;

    let revision = server_revision(&meta);
    if got != meta.size || server_revision(&reader.meta()?) != revision {
        return Err(changed());
    }

    // The name is looked at once more: it must still be the file that was looked at first. A folder that was swapped for a link
    // to another folder while the file was read (and back again) leaves another file at the name, or none.
    match fs.lstat(&path).map_err(not_found_as_gone)? {
        Some(now) if same_file(&seen, &now) => {}
        _ => return Err(changed()),
    }

    into.flush()?;

    Ok(Fetched::Read { into, meta, revision })
}

/// Whether the open file `meta` is what `seen` says the name was when it was looked at: the same size and time, and the same
/// mode where both servers' answers have one.
fn same_file(seen: &RemoteMeta, meta: &RemoteMeta) -> bool {
    let same_mode = match (seen.mode, meta.mode) {
        (Some(was), Some(is)) => was == is,
        _ => true,
    };

    same_mode && seen.kind == meta.kind && server_revision(seen) == server_revision(meta)
}

/// The error of a file that is not what it was when it was looked at or read.
fn changed() -> io::Error {
    refusal(
        io::ErrorKind::InvalidData,
        "the file on the server changed while it was read",
    )
}

/// The words a name that is not a regular file is refused in when it is to be opened.
const OPENED: Refusals = Refusals {
    link: "this is a link on the server: only regular files are opened",
    folder: "this is a folder on the server: only regular files are opened",
    other: "this is not a regular file on the server: only regular files are opened",
};

/// Fails unless `kind` is a regular file, in the words `said`.
pub(super) fn check_kind(kind: RemoteKind, said: &Refusals) -> io::Result<()> {
    let text = match kind {
        RemoteKind::File => return Ok(()),
        RemoteKind::Link => said.link,
        RemoteKind::Dir => said.folder,
        RemoteKind::Other => said.other,
    };

    Err(refusal(io::ErrorKind::InvalidInput, text))
}

/// The error of a file or folder that is gone.
pub(super) fn gone() -> io::Error {
    refusal(io::ErrorKind::NotFound, GONE)
}

/// `error`, with the fixed words when it says the file is gone.
pub(super) fn not_found_as_gone(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound {
        gone()
    } else {
        error
    }
}
