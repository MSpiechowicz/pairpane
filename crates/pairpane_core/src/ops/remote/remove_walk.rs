//! What a deletion walks on the server: the folders it is about to empty, listed by the rule of a download (see `walk`)
//! with a budget of its own words, and counted before anything is removed.
//!
//! A deletion keeps every kind of item, links and devices too: each is removed as what it is, and nothing is followed. A
//! name that is not a plain name of a server cannot be asked for, and nor can one that a server on Windows reads as another
//! item (`x.` is `x`, see `check_server_target`): each is skipped and counted, and the folder it is in stays (it is not
//! empty).

use std::io;

use crate::vfs::{RemoteEntry, RemoteKind, RemotePath, is_remote_name};

use super::super::report::{Why, is_marked, marked};
use super::super::transfer::{MAX_DEPTH, Run, Stop};
use super::remove::Removal;
use super::up_local::check_server_target;
use super::walk::{Listed, entries_at};
use super::words::{DELETE, DELETE_STOPPED};

/// The error of a folder that is not the one that was walked to: marked as a swap, which ends the job (see
/// [`Run::stopped_by_swap`]).
pub(super) fn changed() -> io::Error {
    marked(io::ErrorKind::Other, Why::Moved, DELETE.before.0)
}

impl Run<'_> {
    /// The entries of the server's folder `dir` that a deletion can ask for. What the listing holds stays counted in the
    /// budget until [`super::walk::Budget::release`].
    ///
    /// Something that is not a folder is a folder that changed while the job ran: a link put in its place is never read, and
    /// the job ends with `rel`, the folder for the report, as the item (see [`Run::stopped_by_swap`]).
    pub(super) fn list_removal(
        &mut self,
        removal: &mut Removal<'_>,
        dir: &RemotePath,
        rel: &str,
    ) -> Result<Listed, Stop> {
        let all = entries_at(removal.fs, dir, self.job.control.abort_flag()).map_err(|error| {
            if error.kind() == io::ErrorKind::NotADirectory {
                self.stopped_by_swap(rel, &changed(), DELETE_STOPPED)
            } else {
                self.interrupted(error)
            }
        })?;

        removal.budget.admit(&all)?;

        let mut listed = Listed {
            entries: Vec::new(),
            skipped: 0,
            has_probe: false,
            bytes: 0,
        };

        for entry in all {
            // The server may list the folder and its parent: not items.
            if entry.name == "." || entry.name == ".." {
                continue;
            }

            if is_remote_name(&entry.name) && check_server_target(&entry.name).is_ok() {
                listed.bytes += entry.name.len();
                listed.entries.push(entry);
            } else {
                listed.skipped += 1;
            }
        }

        removal.budget.hold(&listed);

        Ok(listed)
    }

    /// Counts `item`, which is in `dir` and is `rel` for the report, and what is below it: every entry is one item of no
    /// bytes. A folder that cannot be listed is left to the removal, which reports it; one that is no longer a folder ends the
    /// job, as it does in the removal.
    pub(super) fn scan_removal(
        &mut self,
        removal: &mut Removal<'_>,
        dir: &RemotePath,
        (item, rel): (&RemoteEntry, &str),
        depth: usize,
    ) -> Result<(), Stop> {
        self.found(0);

        if item.meta.kind != RemoteKind::Dir || depth >= MAX_DEPTH {
            return Ok(());
        }

        let path = dir.join(&item.name)?;
        let listed = match self.list_removal(removal, &path, rel) {
            Err(Stop::Failed(error)) if !ends_the_scan(&error) => return Ok(()),
            Err(stop) => return Err(stop),
            Ok(listed) => listed,
        };

        let scanned = self.scan_removals(removal, (&path, rel), &listed, depth);
        removal.budget.release(&listed);

        scanned
    }

    fn scan_removals(
        &mut self,
        removal: &mut Removal<'_>,
        (path, rel): (&RemotePath, &str),
        listed: &Listed,
        depth: usize,
    ) -> Result<(), Stop> {
        for child in &listed.entries {
            self.checkpoint()?;

            let child_rel = format!("{rel}/{}", child.name);

            self.scan_removal(removal, path, (child, &child_rel), depth + 1)?;
        }

        Ok(())
    }
}

/// Whether the failure of a listing in the scan ends the job: a walk that would hold more than it may, and a swap.
fn ends_the_scan(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::OutOfMemory || is_marked(error, Why::Ends)
}
