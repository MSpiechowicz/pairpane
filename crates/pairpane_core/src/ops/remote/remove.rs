//! A deletion: items of a server folder removed from it for good.
//!
//! Each item is removed as what it is, and nothing a link leads to is touched: a link is removed as the link, a file or
//! any other item that is not a folder with `remove_file`, and a folder only after what is in it, and only when a new look
//! at it finds it empty. What is in the way of that (a name that cannot be asked for, an item that failed, something new)
//! keeps the folder, and an item that failed keeps its parents without a word of their own.
//!
//! Every removal goes through the checks of a move (see `home`): the folder it is in is seen to be where the walk went
//! right before it and right after, so a folder swapped for a link is never emptied. A removal is not repeated, as it may
//! have been done: it says the item may still be on the server. A cancel stops before the next removal; one that is
//! sent is still checked after (see [`Home::confirm_after`]). What the walk looks at is in `remove_walk`.
//!
//! A swap that is seen ends the job at once: each further removal would be another chance for a swap to win the race
//! between the check and the server's removal, so the item is reported, and nothing more is removed.
//!
//! A name that a server on Windows reads as another item (see [`check_server_target`]) is never sent: a name that was chosen
//! is an item that failed, and one that is listed is skipped like a name that is not plain, which keeps its folder.
//!
//! Residual: the job removes whatever has the chosen names in the folder when it runs, not what the user saw. A job that was
//! queued behind another that replaced one of them (an upload of the same name, say) removes the new item.

use std::io;

use crate::model::JobPhase;
use crate::vfs::{RemoteEntry, RemoteFs, RemoteKind, RemotePath, is_remote_name};

use super::super::RemoteJob;
use super::super::copy::in_context;
use super::super::report::refusal;
use super::super::transfer::{MAX_DEPTH, Run, Stop};
use super::home::Home;
use super::remove_walk::changed;
use super::strikes::Strikes;
use super::up_local::check_server_target;
use super::walk::{Budget, entries_at};
use super::words::{DELETE, DELETE_STOPPED};

/// What a deletion carries from one item to the next.
pub(super) struct Removal<'j> {
    pub(super) fs: &'j dyn RemoteFs,
    /// Items in a row that failed for want of an answer.
    strikes: Strikes,
    /// Where the items are, and where that is for the server.
    home: Home,
    /// What the walk holds.
    pub(super) budget: Budget,
}

impl Run<'_> {
    /// Runs the deletion that `job` describes.
    pub(super) fn remove_remote(&mut self, job: &RemoteJob) -> Result<(), Stop> {
        let mut removal = Removal {
            fs: &*job.fs,
            strikes: Strikes::default(),
            home: Home::of(&*job.fs, &job.dir, Some(&DELETE), self.job.control.abort_flag()).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    self.interrupted(gone())
                } else {
                    self.interrupted(error)
                }
            })?,
            budget: Budget::deleting(self.inner.hooks.walk_limits),
        };
        let items = self.look_up_removals(&mut removal, &job.dir)?;

        self.phase(JobPhase::Scanning);
        for item in &items {
            self.checkpoint()?;
            self.scan_removal(&mut removal, &job.dir, (item, &item.name), 0)?;
        }

        removal.budget.restart();
        self.phase(JobPhase::Removing);
        for item in &items {
            self.checkpoint()?;
            let path = job.dir.join(&item.name)?;

            let done = self.remove_node(&mut removal, &path, (item.meta.kind, &item.name), 0);
            self.settle_item(&mut removal.strikes, &item.name, done)?;
        }

        Ok(())
    }

    /// What the server says of each item of the job, as it is (a link is a link). One that is gone fails.
    fn look_up_removals(&mut self, removal: &mut Removal<'_>, dir: &RemotePath) -> Result<Vec<RemoteEntry>, Stop> {
        let job = self.job;
        let mut items = Vec::new();

        for name in &job.request.names {
            self.checkpoint()?;

            if !is_remote_name(name) {
                self.skipped += 1;
                continue;
            }

            if check_server_target(name).is_err() {
                self.item_failed(&mut removal.strikes, name, unsafe_name())?;
                continue;
            }

            let seen = dir.join(name).and_then(|path| removal.fs.lstat(&path));

            match seen {
                Ok(Some(meta)) => {
                    removal.strikes.answered();
                    items.push(RemoteEntry {
                        name: name.clone(),
                        meta,
                    });
                }
                Ok(None) => self.item_failed(&mut removal.strikes, name, gone())?,
                Err(error) => self.item_failed(&mut removal.strikes, name, error)?,
            }
        }

        Ok(items)
    }

    /// Removes the item `path` of the kind `kind`, which is `rel` for the report: a folder with what is in it.
    fn remove_node(
        &mut self,
        removal: &mut Removal<'_>,
        path: &RemotePath,
        (kind, rel): (RemoteKind, &str),
        depth: usize,
    ) -> Result<(), Stop> {
        self.begin_file(rel, 0);

        let done = if kind == RemoteKind::Dir {
            self.remove_tree(removal, path, rel, depth)
        } else {
            self.remove_checked(removal, path, rel, false)
        };
        self.end_file();

        done
    }

    fn remove_tree(
        &mut self,
        removal: &mut Removal<'_>,
        path: &RemotePath,
        rel: &str,
        depth: usize,
    ) -> Result<(), Stop> {
        if depth >= MAX_DEPTH {
            return Err(refusal(io::ErrorKind::InvalidInput, "the folders are nested too deeply").into());
        }

        let listed = self.list_removal(removal, path, rel)?;
        let marks = (self.failures(), self.skipped);

        self.skipped += listed.skipped;

        let emptied = self.remove_inside(removal, path, rel, &listed.entries, depth);
        removal.budget.release(&listed);
        emptied?;

        // What is left is told by a new look, not by what was listed: only an empty folder is removed.
        self.checkpoint()?;
        let abort = self.job.control.abort_flag();
        let left = match entries_at(removal.fs, path, abort) {
            Ok(left) => left,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return self.note_gone(rel),
            Err(error) if error.kind() == io::ErrorKind::NotADirectory => {
                return Err(self.stopped_by_swap(rel, &changed(), DELETE_STOPPED));
            }
            Err(error) => {
                let what = "What is left in the folder could not be listed, so it stays on the server";

                return Err(self.interrupted(in_context(what, &error)));
            }
        };

        if left.iter().any(|entry| entry.name != "." && entry.name != "..") {
            // Told only when nothing explains it: not an item that failed or was skipped.
            if (self.failures(), self.skipped) == marks {
                self.fail(
                    rel,
                    &refusal(io::ErrorKind::Other, "Kept the folder: something new is in it"),
                );
            }

            return Ok(());
        }

        self.remove_checked(removal, path, rel, true)
    }

    /// Removes each of `children`, the entries of the folder `path`, which is `rel`. A child that fails is reported alone.
    fn remove_inside(
        &mut self,
        removal: &mut Removal<'_>,
        path: &RemotePath,
        rel: &str,
        children: &[RemoteEntry],
        depth: usize,
    ) -> Result<(), Stop> {
        for child in children {
            self.checkpoint()?;
            let child_path = path.join(&child.name)?;
            let child_rel = format!("{rel}/{}", child.name);

            let done = self.remove_node(removal, &child_path, (child.meta.kind, &child_rel), depth + 1);
            self.settle_item(&mut removal.strikes, &child_rel, done)?;
        }

        Ok(())
    }

    /// Removes `path`, a folder when `folder`: only when the folder it is in is where the walk went (see
    /// [`Home::confirm`]), and checked again right after. A removal that is lost is not repeated.
    fn remove_checked(
        &mut self,
        removal: &Removal<'_>,
        path: &RemotePath,
        rel: &str,
        folder: bool,
    ) -> Result<(), Stop> {
        let parent = path
            .parent()
            .ok_or_else(|| refusal(io::ErrorKind::InvalidInput, "the top folder of a server is not removed"))?;

        // A pause ends before the looks: they must be of the moment of the removal.
        self.checkpoint()?;

        if let Err(error) = removal.home.confirm(removal.fs, &parent, self.job.control.abort_flag()) {
            return Err(self.swapped_or_interrupted(rel, error, DELETE_STOPPED));
        }

        let removed = if folder {
            removal.fs.remove_dir(path)
        } else {
            removal.fs.remove_file(path)
        };

        match removed {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return self.note_gone(rel),
            Err(error) => return Err(in_context("It may still be on the server", &error).into()),
        }

        if let Err(error) = removal.home.confirm_after(removal.fs, &parent, self.after_check()) {
            return Err(self.swapped_or_unchecked(rel, error, DELETE_STOPPED));
        }

        Ok(())
    }

    /// Notes that the item `rel` was gone when its removal was asked for, which is what was wanted: the job goes on.
    #[allow(
        clippy::unnecessary_wraps,
        reason = "the end of an item that is settled with `?` or returned"
    )]
    fn note_gone(&mut self, rel: &str) -> Result<(), Stop> {
        self.fail(
            rel,
            &refusal(io::ErrorKind::NotFound, "It was already gone from the server"),
        );

        Ok(())
    }
}

/// The error of a chosen name that a server on Windows reads as another item.
fn unsafe_name() -> io::Error {
    refusal(
        io::ErrorKind::InvalidInput,
        "This name cannot be deleted safely: a server on Windows reads it as another item",
    )
}

/// The error of an item that is not there.
fn gone() -> io::Error {
    refusal(io::ErrorKind::NotFound, "This item or its folder no longer exists.")
}
