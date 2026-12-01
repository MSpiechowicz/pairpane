//! A download: the items of a server folder written into a folder of this computer.
//!
//! Before the first write the job looks at the server twice over: whether the server's folder is the target folder (or the
//! target is inside what is copied) is told by a file it lays in the target and looks for on the server (`Alias`), and what
//! there is to copy is counted. Then the items are walked, a folder made (with its mode and time last) and each file handed
//! to `down_file`. What fails is reported against its item; a server that is gone, or does not answer three items in a row,
//! fails the job. A move removes a folder from the server when it is empty. What the walk looks at on the server is in
//! `walk`, and what the job has put here itself in `own`.
//!
//! A move that sees a folder of the server swapped, right before a removal or right after it (see `Home`), ends the job at
//! once (see `Run::stopped_by_swap`): each further removal would be another chance for the swap to win the race between the
//! check and the server's removal. The copies already made stay, as they are whole.

use std::io;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::listing::platform;
use crate::model::JobPhase;
use crate::vfs::{RemoteEntry, RemoteFs, RemoteKind, RemotePath};

use super::super::RemoteJob;
use super::super::copy::in_context;
use super::super::meta;
use super::super::open;
use super::super::origin::Origin;
use super::super::partial::Partial;
use super::super::report::{Why, is_marked, refusal};
use super::super::transfer::{MAX_DEPTH, Run, Stop};
use super::down_file::not_marked;
use super::home::{CANCEL_GRACE, Home};
use super::own::{Own, same_name};
use super::strikes::Strikes;
use super::walk::{Budget, Listed, refuse_inside};
use super::words::{DOWNLOAD, DOWNLOAD_STOPPED};
use super::{random_name, usable_here};

/// The permission bits of a folder whose server states none.
const DEFAULT_FOLDER_MODE: u32 = 0o755;

/// What a download carries from one item to the next.
pub(super) struct Down<'j> {
    pub(super) fs: &'j dyn RemoteFs,
    /// The name of the file laid in the target folder (see [`Alias`]).
    pub(super) probe: &'j str,
    /// Items in a row that failed for want of an answer.
    strikes: Strikes,
    /// Where the items are, and where that is for the server.
    pub(super) home: Home,
    /// What the walk holds.
    pub(super) budget: Budget,
    /// What the job has written here.
    pub(super) own: Own,
    /// The marker every file written here gets: it came from a server (see `origin`).
    pub(super) origin: Origin,
}

/// A file laid in the target folder, with a name nothing else has: found in a folder of the server, it shows that this
/// folder is the target, or holds it. Removed when dropped, however the job ends.
struct Alias {
    name: String,
    _file: Partial,
}

impl Run<'_> {
    pub(super) fn download(&mut self, job: &RemoteJob) -> Result<(), Stop> {
        // Before anything is written here or removed there: a move needs what the server does not tell.
        if self.moving() && !job.fs.can_move() {
            return Err(refusal(io::ErrorKind::Unsupported, job.fs.move_refusal()).into());
        }

        let request = &self.job.request;

        platform::check_folder(&request.to).map_err(|reason| refusal(io::ErrorKind::InvalidInput, reason))?;
        let to = self.target_folder(&request.to)?;

        let alias = self.lay_alias(&to)?;
        let mut down = Down {
            fs: &*job.fs,
            probe: &alias.name,
            strikes: Strikes::default(),
            home: Home::of(
                &*job.fs,
                &job.dir,
                self.moving().then_some(&DOWNLOAD),
                self.job.control.abort_flag(),
            )
            .map_err(|error| self.interrupted(error))?,
            budget: Budget::new(self.inner.hooks.walk_limits),
            own: Own::default(),
            origin: Origin::downloaded(),
        };

        // The target is made and the probe laid; nothing of the server is written yet, and a refusal here undoes both.
        refuse_if_alias(&down, &job.dir.join(down.probe)?, self.moving())?;
        let items = self.look_up(&mut down, &job.dir)?;

        self.phase(JobPhase::Scanning);
        for item in &items {
            self.checkpoint()?;
            self.scan_remote(&mut down, &job.dir, (item, &item.name), 0)?;
        }

        down.budget.restart();
        self.phase(JobPhase::Copying);
        for item in &items {
            self.checkpoint()?;
            let path = job.dir.join(&item.name)?;

            let done = self.download_node(&mut down, (&path, &to), item, &item.name, 0);
            self.settle_item(&mut down.strikes, &item.name, done)?;
        }

        Ok(())
    }

    /// Lays the file that tells an alias in the target folder `to`. Its name is random and says nothing of this computer:
    /// the server sees it when the target is its own folder.
    fn lay_alias(&self, to: &Path) -> Result<Alias, Stop> {
        let name = random_name("-probe")?;
        let path = to.join(&name);

        drop(open::create_new(&path)?);

        Ok(Alias {
            name,
            _file: Partial::new(path),
        })
    }

    /// What the server says of each item of the job; one that is gone fails, and one that is not a file or a folder, or
    /// has a name that cannot be used here, is skipped. In a move, a name a server on Windows reads as another item fails
    /// with that reason.
    fn look_up(&mut self, down: &mut Down<'_>, dir: &RemotePath) -> Result<Vec<RemoteEntry>, Stop> {
        let job = self.job;
        let mut items = Vec::new();

        for name in &job.request.names {
            self.checkpoint()?;

            if !usable_here(name) {
                self.skipped += 1;
                continue;
            }

            // Chosen by the user, so it is said why it stays (a listed one is skipped, as a name that cannot be used is).
            if !self.usable_for_job(name) {
                self.item_failed(&mut down.strikes, name, read_as_another())?;
                continue;
            }

            let seen = match dir.join(name) {
                Ok(path) => down
                    .fs
                    .lstat(&path)
                    .and_then(|meta| meta.ok_or_else(|| io::ErrorKind::NotFound.into())),
                Err(error) => Err(error),
            };

            match seen {
                Ok(meta) if matches!(meta.kind, RemoteKind::Dir | RemoteKind::File) => {
                    down.strikes.answered();
                    items.push(RemoteEntry {
                        name: name.clone(),
                        meta,
                    });
                }
                Ok(_) => self.skipped += 1,
                Err(error) => self.item_failed(&mut down.strikes, name, error)?,
            }
        }

        Ok(items)
    }

    /// The flag of a cancel and the time the check after a removal goes on once it is raised (see [`Home::confirm_after`]).
    pub(super) fn after_check(&self) -> (&AtomicBool, Duration) {
        (
            self.job.control.abort_flag(),
            self.inner.hooks.check_grace.unwrap_or(CANCEL_GRACE),
        )
    }

    /// What the check after the removal of `rel` that failed with `error` ends the item with. On a cancelled job the removal
    /// is reported first (a cancel must not hide it) and the job is cancelled; else the item fails with `error`.
    pub(super) fn removed_unchecked(&mut self, rel: &str, error: io::Error) -> Stop {
        if self.job.control.is_cancelled() {
            self.fail(rel, &error);

            Stop::Cancelled
        } else {
            Stop::Failed(error)
        }
    }

    /// Downloads `item` (the entry of the server folder whose path is `remote`) into the folder `to`.
    fn download_node(
        &mut self,
        down: &mut Down<'_>,
        (remote, to): (&RemotePath, &Path),
        item: &RemoteEntry,
        rel: &str,
        depth: usize,
    ) -> Result<(), Stop> {
        if item.meta.kind == RemoteKind::Dir {
            return self.download_folder(down, (remote, to), item, rel, depth);
        }

        self.begin_file(rel, item.meta.size);
        let done = self.download_file(down, remote, to, &item.name, rel);
        self.end_file();

        done
    }

    fn download_folder(
        &mut self,
        down: &mut Down<'_>,
        (remote, to): (&RemotePath, &Path),
        item: &RemoteEntry,
        rel: &str,
        depth: usize,
    ) -> Result<(), Stop> {
        if depth >= MAX_DEPTH {
            return Err(refusal(io::ErrorKind::InvalidInput, "the folders are nested too deeply").into());
        }

        // Listed before the folder is made here: one that cannot be read leaves no empty folder behind. A move that finds it
        // swapped ends the job: the removals that would follow are more chances for the swap to win the race.
        let listed = match self.list(down, remote) {
            Err(Stop::Failed(error)) if self.moving() && is_marked(&error, Why::Moved) => {
                return Err(self.stopped_by_swap(rel, &error, DOWNLOAD_STOPPED));
            }
            other => other?,
        };
        let done = self.download_below(down, (remote, &self.local(to, &item.name)), &listed, (item, rel), depth);

        down.budget.release(&listed);

        done
    }

    /// The contents `listed` of the folder `item` of the server, whose path is `remote`, written into `target`.
    fn download_below(
        &mut self,
        down: &mut Down<'_>,
        (remote, target): (&RemotePath, &Path),
        listed: &Listed,
        (item, rel): (&RemoteEntry, &str),
        depth: usize,
    ) -> Result<(), Stop> {
        refuse_inside(listed)?;
        self.skipped += listed.skipped;

        let created = self.make_folder(target, true)?;

        if created {
            // Marked while it is empty, before anything is written into it (see `origin`). A folder that cannot be is
            // removed again (it is empty, and `remove_dir` removes nothing else), so the item is not copied at all.
            let marked = if self.inner.hooks.fail_marker {
                Err(io::Error::other(
                    "the marker could not be written (a test asked for it)",
                ))
            } else {
                down.origin.put_on_folder(target)
            };
            if let Err(error) = marked {
                // A folder that cannot be removed either (something was put in it meanwhile) stays this job's own, so a
                // later item of the same name is not merged into it unmarked.
                if std::fs::remove_dir(target).is_ok() {
                    self.created.finish(target);
                } else {
                    self.mark_own(&mut down.own, target);
                }

                return Err(not_marked(&error).into());
            }

            self.mark_own(&mut down.own, target);
        } else if self.is_own(&down.own, target) {
            // Another folder of the server has this name here: its items are not merged into this one.
            return Err(same_name().into());
        }

        for child in &listed.entries {
            self.checkpoint()?;
            let path = remote.join(&child.name)?;
            let child_rel = format!("{rel}/{}", child.name);

            let done = self.download_node(down, (&path, target), child, &child_rel, depth + 1);
            self.settle_item(&mut down.strikes, &child_rel, done)?;
        }

        // Last, as adding the contents changes the folder's time (a folder that was there already is left as it is).
        if created {
            let mode = item.meta.mode.unwrap_or(DEFAULT_FOLDER_MODE);

            if let Err(error) = meta::apply_entry_folder(target, Some(mode), item.meta.modified_ms) {
                self.fail(rel, &error);
            }
        }

        // Its copy is whole by now: it is kept whatever the removal of the server's folder ends with, so a cancel during
        // that removal (once the server has removed it) does not take the only copy left of an empty folder.
        if created {
            self.created.finish(target);
        }

        if self.moving() {
            self.remove_folder(down, remote, rel)?;
        }

        Ok(())
    }

    /// Removes the folder `remote` from the server once a move emptied it: what was skipped or failed keeps it. Only when
    /// the folder it is in is still where the walk went (see [`Home::confirm`]). A folder that is kept for want of an
    /// answer is reported, a swap that is seen ends the job, and so does a cancel.
    fn remove_folder(&mut self, down: &Down<'_>, remote: &RemotePath, rel: &str) -> Result<(), Stop> {
        self.checkpoint()?;

        let Some(parent) = remote.parent() else {
            return Ok(());
        };
        let abort = self.job.control.abort_flag();

        if let Err(error) = down.home.confirm(down.fs, &parent, abort) {
            return match self.stopped_if_moved(rel, &error, DOWNLOAD_STOPPED) {
                Some(stop) => Err(stop),
                None => self.report(rel, error),
            };
        }

        let left = match down.entries_of(remote, abort) {
            Ok(left) => left,
            Err(error) => {
                let what =
                    "The folder was copied, but what is left in it could not be listed, so it stays on the server";

                if is_marked(&error, Why::Moved) {
                    return Err(self.stopped_by_swap(rel, &in_context(what, &error), DOWNLOAD_STOPPED));
                }

                return self.report(rel, in_context(what, &error));
            }
        };

        if !left.iter().all(|entry| entry.name == "." || entry.name == "..") {
            return Ok(());
        }

        if let Err(error) = down.fs.remove_dir(remote) {
            let what = if error.kind() == io::ErrorKind::NotFound {
                "The folder was copied, but it was already gone from the server"
            } else {
                "The folder was copied, but it may still be on the server"
            };

            self.fail(rel, &in_context(what, &error));

            return Ok(());
        }

        let Err(error) = down.home.confirm_after(down.fs, &parent, self.after_check()) else {
            return Ok(());
        };

        if let Some(stop) = self.stopped_if_moved(rel, &error, DOWNLOAD_STOPPED) {
            return Err(stop);
        }

        // The removal could not be checked: that is for this folder alone.
        match self.removed_unchecked(rel, error) {
            Stop::Failed(error) => self.report(rel, error),
            stopped => Err(stopped),
        }
    }
}

/// Fails the job when the server's file `probe` is there: the target folder is the folder of the items.
///
/// A server that cannot be asked about the name (`Unsupported`: an FTP server with no `MLST` whose `SIZE` it does not do) is
/// taken to have no such file in a copy only. There the server is only read from, the probe only tells that the target is
/// inside the folder of the items, and an alias it did not tell reaches the ordinary question about a target that exists.
/// A move removes from the server what it copied, and an alias that was not told could remove the only copy: it is refused,
/// before anything is written here or removed there. Every other failure is still the job's.
fn refuse_if_alias(down: &Down<'_>, probe: &RemotePath, moving: bool) -> Result<(), Stop> {
    let found = match down.fs.lstat(probe) {
        Err(error) if !moving && error.kind() == io::ErrorKind::Unsupported => None,
        other => other?,
    };

    if found.is_some() {
        return Err(refusal(
            io::ErrorKind::InvalidInput,
            "the folder of the items is the target folder",
        )
        .into());
    }

    Ok(())
}

/// The error of a chosen item of a move whose name a server on Windows reads as another item: it is not taken.
fn read_as_another() -> io::Error {
    refusal(
        io::ErrorKind::InvalidInput,
        "This name cannot be moved safely: a server on Windows reads it as another item",
    )
}
