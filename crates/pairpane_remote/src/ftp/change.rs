//! The calls of [`FtpFs`] that change a server: a new file, a rename that does not replace, a folder, the removal of a file or
//! a folder, and the removal of a file nobody waits for.
//!
//! Each runs once on a connection of the site, and is not repeated on another when the connection is lost: nobody can tell
//! whether it took effect. Each clears the listing that the looks keep (see [`Lookups::forget`]), whatever came of it.
//!
//! FTP has no call that says "it exists already" and none that makes a file only if it is new, so the name is looked at first
//! (`MLST`, else `SIZE` and `CWD`, which is cheap for a name that is made at random), and when a call is refused a look says
//! why: a `550` of a removal is a name that is gone (`NotFound`, which the callers take as done) or a refusal, a `550` of a
//! rename or a new folder is a name that is taken (`AlreadyExists`) or a refusal. The server's own words are never kept. The
//! windows these leave open are the residuals in [`RemoteFs`](pairpane_core::vfs::RemoteFs).
//!
//! The look at the target of a rename costs a listing of the whole folder above it on a server with no `MLST` (the look
//! cannot use the listing a pane read a moment ago: it must be fresh), and a rename of many items into one big folder lists
//! it once for each. The listing is kept all the same: it is the check that finds a name the server hides from `SIZE` and
//! `CWD` (a name it answers `550` for, hidden or not allowed), which the cheaper look does not.

use std::io;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use pairpane_core::vfs::{RemotePath, RemoteWriter};
use suppaftp::Status;

use super::attrs;
use super::error::is_refusal;
use super::fs::FtpFs;
use super::lease::Leased;
use super::look::{gone, look_fresh, taken, wire};
use super::site::FtpSite;
use super::writer::FtpWriter;
use crate::error::already_exists;

/// How often a removal that nobody waits for is tried, and how long it waits to try again (a server may not have made, or let
/// go of, the file that an upload that was cut leaves yet).
const REMOVE_TRIES: u32 = 2;
const REMOVE_AGAIN: Duration = Duration::from_millis(300);

/// Runs `op` once on a connection of the site, and gives the connection back with the result (for a file that is open).
/// A lost connection is not repeated: the connections that are put away are let go of, as the server has probably dropped
/// them all, and the caller says that it cannot tell what happened.
fn once_leased<T>(fs: &FtpFs, op: impl FnOnce(&mut Leased) -> io::Result<T>) -> io::Result<(Leased, T)> {
    let mut lease = fs.site.lease()?;
    let result = op(&mut lease);

    // The server may have changed, whatever the call says: a listing from before is not what it holds now.
    lease.site().lookups.forget();

    match result {
        Ok(value) => Ok((lease, value)),
        Err(error) => {
            if error.kind() == io::ErrorKind::ConnectionAborted {
                lease.spoil();

                let site = Arc::clone(lease.site());

                drop(lease);
                site.forget_idle();
            }

            Err(error)
        }
    }
}

fn once<T>(fs: &FtpFs, op: impl FnOnce(&mut Leased) -> io::Result<T>) -> io::Result<T> {
    once_leased(fs, op).map(|(_, value)| value)
}

/// Whether something is at `path` now, by a look that is not from before; `None` when the look failed.
fn there(lease: &mut Leased, path: &RemotePath) -> Option<bool> {
    look_fresh(lease, path).ok().map(|found| found.is_some())
}

/// What a refusal of a removal comes to: the name is gone (`there` is `Some(false)`), or the refusal stands.
fn remove_verdict(error: io::Error, there: Option<bool>) -> io::Error {
    if there == Some(false) { gone() } else { error }
}

/// What a refusal of a new folder comes to: the name is taken, or the refusal stands.
fn make_verdict(error: io::Error, there: Option<bool>) -> io::Error {
    if there == Some(true) { already_exists() } else { error }
}

/// What a refusal of a rename comes to: the source is gone, or the target is taken, or the refusal stands. The target is only
/// looked at when the source is there.
fn rename_verdict(error: io::Error, from: Option<bool>, to: impl FnOnce() -> Option<bool>) -> io::Error {
    match from {
        Some(false) => gone(),
        Some(true) if to() == Some(true) => already_exists(),
        _ => error,
    }
}

/// Makes the file `path`, new, with a writer that holds the connection until it is finished. `STOR` carries no mode: the file
/// has the server's own, and the mode is given when the file is finished.
pub(super) fn create_new(fs: &FtpFs, path: &RemotePath) -> io::Result<Box<dyn RemoteWriter>> {
    let (lease, transfer) = once_leased(fs, |lease| {
        if taken(lease, path)? {
            return Err(already_exists());
        }

        let wire = wire(path.as_str())?;

        lease.ask(false, |conn| conn.data(|stream| stream.put_with_stream(wire)))
    })?;

    Ok(Box::new(FtpWriter::new(lease, transfer, path.clone())))
}

/// `RNFR` and `RNTO`, after a look at the target: a target that is there is `AlreadyExists` and nothing is sent.
pub(super) fn rename(fs: &FtpFs, from: &RemotePath, to: &RemotePath) -> io::Result<()> {
    once(fs, |lease| {
        if look_fresh(lease, to)?.is_some() {
            return Err(already_exists());
        }

        let (old, new) = (wire(from.as_str())?, wire(to.as_str())?);

        match lease.ask(false, |conn| conn.stream.rename(old, new)) {
            Err(error) if is_refusal(&error) && !lease.spoiled() => {
                let from_there = there(lease, from);

                Err(rename_verdict(error, from_there, || there(lease, to)))
            }
            other => other,
        }
    })
}

/// `MKD`, then the mode as far as the server lets it be set (best effort, as the trait says).
pub(super) fn make_dir(fs: &FtpFs, path: &RemotePath, mode: u32) -> io::Result<()> {
    once(fs, |lease| {
        let command = format!("MKD {}", wire(path.as_str())?);
        let accepted = [Status::PathCreated, Status::RequestedFileActionOk, Status::CommandOk];

        match lease.ask(false, |conn| conn.stream.custom_command(&command, &accepted)) {
            Ok(_) => {}
            Err(error) if is_refusal(&error) && !lease.spoiled() => {
                let there = there(lease, path);

                return Err(make_verdict(error, there));
            }
            Err(error) => return Err(error),
        }

        if !lease.spoiled() {
            let _ = attrs::set_mode(lease, path, mode);
        }

        Ok(())
    })
}

/// `DELE` of the file `path`, or `RMD` of the folder (`folder`): a refusal for a name that is not there is `NotFound`.
pub(super) fn remove(fs: &FtpFs, path: &RemotePath, folder: bool) -> io::Result<()> {
    once(fs, |lease| {
        let wire = wire(path.as_str())?;

        match lease.ask(false, |conn| {
            if folder {
                conn.stream.rmdir(wire)
            } else {
                conn.stream.rm(wire)
            }
        }) {
            Err(error) if is_refusal(&error) && !lease.spoiled() => {
                let there = there(lease, path);

                Err(remove_verdict(error, there))
            }
            other => other,
        }
    })
}

/// The mode and time of the folder `path`.
pub(super) fn set_folder_meta(fs: &FtpFs, path: &RemotePath, mode: u32, modified_s: Option<u32>) -> io::Result<()> {
    once(fs, |lease| attrs::set_folder_meta(lease, path, mode, modified_s))
}

/// Removes the file `path` in the background, on a connection of its own, and tells the caller nothing: the call returns once
/// the removal is on its way. A failure is not reported (the file may not have been made, or may be gone).
pub(super) fn remove_later(site: &Arc<FtpSite>, path: RemotePath) {
    let site = Arc::clone(site);
    let runtime = site.runtime().clone();

    drop(runtime.spawn_blocking(move || remove_quietly(&site, &path)));
}

/// [`remove`] of a file for [`remove_later`]: again after a pause when the server refused, once.
fn remove_quietly(site: &Arc<FtpSite>, path: &RemotePath) {
    let Ok(wire) = wire(path.as_str()) else {
        return;
    };

    for attempt in 0..REMOVE_TRIES {
        if attempt > 0 {
            thread::sleep(REMOVE_AGAIN);
        }

        let Ok(mut lease) = site.lease() else {
            return;
        };
        let removed = lease.ask(false, |conn| conn.stream.rm(wire));

        site.lookups.forget();

        if removed.is_ok() || lease.spoiled() {
            return;
        }
    }
}

#[cfg(test)]
#[path = "change_tests.rs"]
mod tests;
