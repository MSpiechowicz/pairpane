//! Copying and moving between a server and this computer, through the same checks as a copy on the disk.
//!
//! An upload is the same the other way (see `up`): each file is written to a temporary file of the server's folder (made
//! new, never opened if it exists), put in place by a rename that refuses to replace, and an existing target is replaced by
//! moving it aside first (see `up_place`). A move removes a file from this computer only once the server has all of it,
//! the way to its folder was seen unchanged before and after the rename, and the file here is seen unchanged.
//!
//! A download writes what the server sends to a temporary file next to its target, gives it the mode and time the server
//! states, and puts it in place with a rename that refuses to replace (see `down`): a target that exists is never
//! overwritten without the answer to its question, and one that is there is whole. A move removes an item from the
//! server only once its copy is in place and on the disk, and the item is seen unchanged (see `down`). It also checks,
//! right before each removal and again right after it, that the folder is still where the walk went and not a link put in
//! its place: each folder on the way is looked at by its own name, so a server that does not resolve links shows a swap too
//! (see `walk`).
//! Two items of the server that come to one name here are never written one over the other (see `own`).
//!
//! A file of a server is read whole for a viewer or an editor by [`fetch_server_file`] (see `fetch`: a link is refused and
//! never followed, a file that changes while it is read is refused) and saved back by [`save_on_server`] (see `save`): the
//! text goes to a verified temporary file of the file's folder and takes the place of the old file through the same
//! move-aside replacement as an upload (see `replace`), with the folder checked before and after each change and the old
//! file kept whenever any step fails.
//!
//! A deletion (see `remove`) removes the items of a folder of the server for good, each only through the checks of a move
//! (the folder is seen to be where the walk went right before and right after each removal), the folders after what is in
//! them, and nothing a link leads to. Renaming an item and making folders are not jobs (see `change`).
//!
//! Nothing on a server is followed: a symbolic link, a device or any other item that is not a file or a folder is skipped
//! and counted. What a server calls its items is not trusted: a name this computer cannot use is skipped and counted
//! too, and so is, in a move, one that a server on Windows reads as another item (`x.` is `x`): removing it would remove
//! the other. The connection is not trusted either: a call that cannot reach the server fails its item, and a server that
//! fails three in a row, or is gone, fails the job.

mod change;
mod down;
mod down_file;
mod fetch;
mod home;
mod own;
mod read_back;
mod remove;
mod remove_walk;
mod replace;
mod save;
mod steps;
mod strikes;
#[cfg(test)]
mod testing;
mod up;
mod up_file;
mod up_local;
mod up_own;
mod up_place;
mod up_send;
mod walk;
mod words;

pub use change::{make_server_folders, rename_on_server};
pub use fetch::{Fetched, fetch_server_file, server_revision};
pub use save::{Expected, save_on_server};
pub use steps::server_folder_steps;
pub use up_local::{check_server_name, check_server_target};
pub use words::{MOVE_NEEDS_EXACT, MOVE_NEEDS_SECURE};

#[cfg(all(test, unix))]
mod change_swap_tests;
#[cfg(test)]
mod change_tests;
#[cfg(test)]
mod down_chain_tests;
#[cfg(all(test, unix))]
mod down_link_tests;
#[cfg(test)]
mod down_move_tests;
#[cfg(test)]
mod down_safety_tests;
#[cfg(test)]
mod down_stop_tests;
#[cfg(all(test, unix))]
mod down_swap_stop_tests;
#[cfg(all(test, unix))]
mod down_swap_tests;
#[cfg(test)]
mod down_tests;
#[cfg(test)]
mod fake_tests;
#[cfg(test)]
mod fetch_tests;
#[cfg(test)]
mod move_gate_tests;
#[cfg(all(test, unix))]
mod remove_link_tests;
#[cfg(test)]
mod remove_name_tests;
#[cfg(all(test, unix))]
mod remove_safety_tests;
#[cfg(test)]
mod remove_stop_tests;
#[cfg(test)]
mod remove_tests;
#[cfg(test)]
mod save_stop_tests;
#[cfg(all(test, unix))]
mod save_swap_tests;
#[cfg(test)]
mod save_tests;
#[cfg(test)]
mod steps_tests;
#[cfg(test)]
mod up_conflict_tests;
#[cfg(test)]
mod up_move_tests;
#[cfg(all(test, unix))]
mod up_private_tests;
#[cfg(test)]
mod up_safety_tests;
#[cfg(test)]
mod up_stop_tests;
#[cfg(all(test, unix))]
mod up_swap_stop_tests;
#[cfg(all(test, unix))]
mod up_swap_tests;
#[cfg(test)]
mod up_tests;

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::listing::platform;
use crate::vfs::{RemoteReader, is_remote_name};

use super::report::refusal;
use super::transfer::{Run, Stop};
use super::{Direction, RemoteJob, name_fits};

impl Run<'_> {
    /// Runs the transfer between a server and this computer that `job` describes.
    pub(super) fn remote(&mut self, job: &RemoteJob) -> Result<(), Stop> {
        match job.direction {
            Direction::Download => self.download(job),
            Direction::Upload => self.upload(job),
            Direction::Remove => self.remove_remote(job),
        }
    }

    /// Where the item `name` of the server is written, in the folder `to`.
    fn local(&self, to: &Path, name: &str) -> PathBuf {
        if self.inner.hooks.fold_names {
            to.join(name.to_lowercase())
        } else {
            to.join(name)
        }
    }

    /// Whether an item of the server named `name` is taken by a download: it can be had here, and a move, which removes it
    /// from the server, also holds to the names a server on Windows does not read as another item (`x.` is `x`, see
    /// `check_server_target`). A copy removes nothing, so it keeps copying such a name.
    fn usable_for_job(&self, name: &str) -> bool {
        usable_here(name) && (!self.moving() || check_server_target(name).is_ok())
    }

    /// `error` from a call that waits on the server, as the step stops: a cancel, if that is why it was interrupted.
    fn interrupted(&self, error: io::Error) -> Stop {
        if error.kind() == io::ErrorKind::Interrupted && self.job.control.is_cancelled() {
            Stop::Cancelled
        } else {
            Stop::Failed(error)
        }
    }

    /// Reports `error` against the item `rel`, and the job goes on: unless that is a cancel, which ends it.
    fn report(&mut self, rel: &str, error: io::Error) -> Result<(), Stop> {
        match self.interrupted(error) {
            Stop::Cancelled => Err(Stop::Cancelled),
            Stop::Failed(error) => {
                self.fail(rel, &error);

                Ok(())
            }
        }
    }
}

/// Whether this computer can have a file or folder of this name, as the server calls it.
fn usable_here(name: &str) -> bool {
    is_remote_name(name) && platform::is_plain_name(name) && !platform::is_unsafe_name(name) && name_fits(name)
}

/// A name for a file this job lays on the server or on this computer, that says nothing of either: `.pairpane-`, sixteen
/// random hex digits and `ending`.
fn random_name(ending: &str) -> io::Result<String> {
    let mut token = [0_u8; 8];
    getrandom::fill(&mut token).map_err(|_| io::Error::other("no random name could be made"))?;

    Ok(format!(".pairpane-{:016x}{ending}", u64::from_le_bytes(token)))
}

/// A file on a server as the copy loop reads it: what the server sends, until it says the end.
struct Source<'a> {
    reader: &'a mut dyn RemoteReader,
    cancel: &'a AtomicBool,
}

impl Read for Source<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.reader.read(buf, self.cancel) {
            Ok(count) if count > buf.len() => Err(refusal(io::ErrorKind::InvalidData, "the server sent too much")),
            // An interruption is a cancel: a server that interrupts a read for no reason would loop the copy for good.
            Err(error) if error.kind() == io::ErrorKind::Interrupted && !self.cancel.load(Ordering::Acquire) => {
                Err(refusal(io::ErrorKind::Other, "the server interrupted the read"))
            }
            other => other,
        }
    }
}
