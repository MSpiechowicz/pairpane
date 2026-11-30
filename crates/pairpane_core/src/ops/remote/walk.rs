//! What a download walks on the server, and what it takes care of while it does.
//!
//! A folder is looked at before it is listed (a folder swapped for a link since it was listed is never read), and what
//! the walk holds is bounded: the entries of the folders it is inside of, and in all those it lists. A move checks where
//! a folder is before it removes anything from it (see [`Home`]). A deletion walks the same way, and looks at a folder by
//! the same rule ([`entries_at`]), with a budget of its own words ([`Budget::deleting`]).

use std::io;
use std::sync::atomic::AtomicBool;

use crate::vfs::{RemoteEntry, RemoteFs, RemoteKind, RemotePath};

use super::super::report::{Why, is_marked, marked, refusal};
use super::super::transfer::{MAX_DEPTH, Run, Stop};
use super::down::Down;
use super::words::DOWNLOAD_STOPPED;

/// Entries of the folders a walk is inside of (listed, and not walked through yet).
const HELD_ENTRIES: usize = 2_000_000;

/// Bytes of the names of those entries.
const HELD_NAME_BYTES: usize = 256 * 1024 * 1024;

/// Entries listed in one walk over the whole job (the scan, and then the copy).
const WALKED_ENTRIES: usize = 20_000_000;

/// The error of a walk that would hold more than it may; it fails the job, not an item. `message` says what the job does.
fn too_large(message: &'static str) -> io::Error {
    refusal(io::ErrorKind::OutOfMemory, message)
}

/// The error of a folder that is not the one that was walked to.
pub(super) fn changed() -> io::Error {
    refusal(io::ErrorKind::Other, "it changed while it was being copied")
}

/// [`changed`], marked as a swap of a folder (see [`Why::Moved`]): a move ends the job on it.
fn swapped() -> io::Error {
    marked(io::ErrorKind::Other, Why::Moved, "it changed while it was being copied")
}

/// What a walk may hold, and what it holds.
pub(super) struct Budget {
    most: (usize, usize, usize),
    /// What the error says when a limit is passed.
    too_large: &'static str,
    entries: usize,
    bytes: usize,
    walked: usize,
}

impl Budget {
    /// The budget of a walk that copies, within `limits` (those of the engine when `None`).
    pub(super) fn new(limits: Option<(usize, usize, usize)>) -> Self {
        Self::with(limits, "the folder on the server is too large to copy at once")
    }

    /// The budget of a walk that deletes, within `limits` (those of the engine when `None`).
    pub(super) fn deleting(limits: Option<(usize, usize, usize)>) -> Self {
        Self::with(limits, "the folder on the server is too large to delete at once")
    }

    fn with(limits: Option<(usize, usize, usize)>, too_large: &'static str) -> Self {
        Self {
            most: limits.unwrap_or((HELD_ENTRIES, HELD_NAME_BYTES, WALKED_ENTRIES)),
            too_large,
            entries: 0,
            bytes: 0,
            walked: 0,
        }
    }

    /// A walk starts over: the scan is done, and the copy lists the same folders again.
    pub(super) fn restart(&mut self) {
        self.walked = 0;
    }

    /// Counts the raw listing `all`, and fails when holding it would pass a limit.
    pub(super) fn admit(&mut self, all: &[RemoteEntry]) -> io::Result<()> {
        let (held, bytes, walked) = self.most;
        let names = all.iter().map(|entry| entry.name.len()).sum::<usize>();

        if self.entries.saturating_add(all.len()) > held
            || self.bytes.saturating_add(names) > bytes
            || self.walked.saturating_add(all.len()) > walked
        {
            return Err(too_large(self.too_large));
        }

        self.walked += all.len();

        Ok(())
    }

    /// The walk holds `listed` until [`Budget::release`].
    pub(super) fn hold(&mut self, listed: &Listed) {
        self.entries += listed.entries.len();
        self.bytes += listed.bytes;
    }

    /// The walk is done with `listed`, which it held.
    pub(super) fn release(&mut self, listed: &Listed) {
        self.entries = self.entries.saturating_sub(listed.entries.len());
        self.bytes = self.bytes.saturating_sub(listed.bytes);
    }
}

/// A folder of the server as the download sees it: what it holds that can be copied, and how many it left out.
pub(super) struct Listed {
    pub(super) entries: Vec<RemoteEntry>,
    pub(super) skipped: u32,
    /// The folder holds the file laid in the target folder, of any kind (see `Alias`).
    pub(super) has_probe: bool,
    /// Bytes of the names of `entries`.
    pub(super) bytes: usize,
}

/// The entries of the folder `dir` of the server `fs`, once it is seen to be a folder (and not a link, which a listing would
/// follow), listed as the server says (`.` and `..` included, if it lists them).
///
/// # Errors
///
/// [`io::ErrorKind::NotFound`] when nothing is at `dir`; [`io::ErrorKind::NotADirectory`] when something that is not a
/// folder is (a link included), with a fixed text; the server's own error otherwise.
pub(super) fn entries_at(fs: &dyn RemoteFs, dir: &RemotePath, cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
    match fs.lstat(dir)? {
        Some(meta) if meta.kind == RemoteKind::Dir => fs.read_dir(dir, cancel),
        Some(_) => Err(refusal(io::ErrorKind::NotADirectory, "it is not a folder")),
        None => Err(io::ErrorKind::NotFound.into()),
    }
}

impl Down<'_> {
    /// [`entries_at`] for the download: what is not a folder is a folder that changed while it was being copied (a swap, which
    /// a move ends the job on).
    pub(super) fn entries_of(&self, dir: &RemotePath, cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
        entries_at(self.fs, dir, cancel).map_err(|error| {
            if error.kind() == io::ErrorKind::NotADirectory {
                swapped()
            } else {
                error
            }
        })
    }
}

impl Run<'_> {
    /// The entries of the server's folder `dir` that can be copied. What the listing holds stays counted in the budget until
    /// [`Budget::release`].
    pub(super) fn list(&mut self, down: &mut Down<'_>, dir: &RemotePath) -> Result<Listed, Stop> {
        let all = down
            .entries_of(dir, self.job.control.abort_flag())
            .map_err(|error| self.interrupted(error))?;

        down.budget.admit(&all)?;

        let has_probe = all.iter().any(|entry| entry.name == down.probe);
        let mut listed = Listed {
            entries: Vec::new(),
            skipped: 0,
            has_probe,
            bytes: 0,
        };

        for entry in all {
            // The server may list the folder and its parent: not items.
            if entry.name == "." || entry.name == ".." {
                continue;
            }

            let copyable = matches!(entry.meta.kind, RemoteKind::Dir | RemoteKind::File);
            if copyable && self.usable_for_job(&entry.name) {
                listed.bytes += entry.name.len();
                listed.entries.push(entry);
            } else {
                listed.skipped += 1;
            }
        }

        down.budget.hold(&listed);

        Ok(listed)
    }

    /// Counts what is to be copied below `item`, which is in `dir` and is `rel` for the report, and refuses the job when the
    /// target is among it. A folder that cannot be listed is left to the copy, which reports it; but a move that finds the
    /// folder swapped ends the job at once (see [`Run::stopped_by_swap`]).
    pub(super) fn scan_remote(
        &mut self,
        down: &mut Down<'_>,
        dir: &RemotePath,
        (item, rel): (&RemoteEntry, &str),
        depth: usize,
    ) -> Result<(), Stop> {
        if item.meta.kind == RemoteKind::File {
            self.found(item.meta.size);

            return Ok(());
        }
        if depth >= MAX_DEPTH {
            return Ok(());
        }

        let path = dir.join(&item.name)?;
        let listed = match self.list(down, &path) {
            Ok(listed) => listed,
            Err(Stop::Failed(error)) if self.moving() && is_marked(&error, Why::Moved) => {
                return Err(self.stopped_by_swap(rel, &error, DOWNLOAD_STOPPED));
            }
            Err(Stop::Failed(error)) if error.kind() != io::ErrorKind::OutOfMemory => return Ok(()),
            Err(stop) => return Err(stop),
        };

        let scanned = self.scan_children(down, (&path, rel), &listed, depth);
        down.budget.release(&listed);

        scanned
    }

    fn scan_children(
        &mut self,
        down: &mut Down<'_>,
        (path, rel): (&RemotePath, &str),
        listed: &Listed,
        depth: usize,
    ) -> Result<(), Stop> {
        refuse_inside(listed)?;

        for child in &listed.entries {
            self.checkpoint()?;
            let child_rel = format!("{rel}/{}", child.name);

            self.scan_remote(down, path, (child, &child_rel), depth + 1)?;
        }

        Ok(())
    }
}

/// Fails the job when `listed` holds the probe: the target folder is inside a folder that is copied.
pub(super) fn refuse_inside(listed: &Listed) -> Result<(), Stop> {
    if listed.has_probe {
        return Err(refusal(
            io::ErrorKind::InvalidInput,
            "a folder cannot be copied or moved into itself",
        )
        .into());
    }

    Ok(())
}
