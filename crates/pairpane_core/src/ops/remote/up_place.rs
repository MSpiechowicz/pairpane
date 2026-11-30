//! Where a file of an upload goes on the server, and how it gets there: asked about when something is there already,
//! put in place by a rename that refuses to replace, and, for a replacement, by moving the old file aside first.
//!
//! A replacement is made by `replace` so that the old file is never lost and never replaced in one step. The folder is
//! checked to be where the walk went (see `Home`) before the set-aside and before each rename into place.

use std::cell::RefCell;
use std::io;

use crate::model::FileFacts;
use crate::vfs::{RemoteFs, RemoteKind, RemotePath};

use super::super::conflict::{Decision, free_entry_name};
use super::super::report::refusal;
use super::super::transfer::{Run, Stop};
use super::replace::{NotReplaced, Replaced, replace_moving_aside};
use super::up::Up;
use super::up_own::same_name;
use super::words::UPLOAD_STOPPED;

/// How many times a name that was taken meanwhile is asked about again before the item fails.
const MAX_TURNS: u32 = 10;

/// Where a file goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Landing {
    /// The name is free: the rename into place refuses to replace anything that shows up there in the meantime.
    New(RemotePath),
    /// Replace what is there, by moving it aside.
    Replace(RemotePath),
    /// Leave the file alone.
    Skip,
}

impl Run<'_> {
    /// Decides where the file `name` of the folder `dir` of the server goes, for the item `rel` whose facts are `facts`: there
    /// when the name is free, otherwise as the answer to the question says (see `decide_entry`; the file on the server cannot be
    /// compared). What the job placed itself is never asked about, and a folder, or what is not a file, is refused.
    pub(super) fn landing(
        &mut self,
        up: &Up<'_>,
        rel: &str,
        (dir, name): (&RemotePath, &str),
        facts: &FileFacts,
    ) -> Result<Landing, Stop> {
        let target = dir.join(name)?;
        let Some(existing) = up.fs.lstat(&target).map_err(|error| self.interrupted(error))? else {
            return Ok(Landing::New(target));
        };

        if up.own.holds(&target) {
            return Err(same_name().into());
        }

        let size = match existing.kind {
            RemoteKind::File => existing.size,
            RemoteKind::Link => 0,
            RemoteKind::Dir => {
                return Err(refusal(
                    io::ErrorKind::AlreadyExists,
                    "a folder on the server has the name of this file",
                )
                .into());
            }
            RemoteKind::Other => {
                return Err(refusal(
                    io::ErrorKind::AlreadyExists,
                    "something that is not a file on the server has the name of this file",
                )
                .into());
            }
        };
        let there = FileFacts {
            size,
            modified: existing.modified_ms,
            dir: false,
        };

        let lookup = Lookup::new(up.fs, dir);
        let decided = self.decide_entry(rel, facts, &there, || lookup.free(name));

        match decided {
            Ok(Decision::Replace) => Ok(Landing::Replace(target)),
            Ok(Decision::Skip) => Ok(Landing::Skip),
            Ok(Decision::Rename(free)) => Ok(Landing::New(dir.join(&free)?)),
            Err(stop) => Err(stop),
        }
    }

    /// Puts the finished temporary file `temp` in the place `landing` says, in the folder `dir`: where the name was taken
    /// since the question (or the lack of one) it is a conflict again. Returns where the file is, or `None` when the answer
    /// is to skip it.
    pub(super) fn put_in_place(
        &mut self,
        up: &Up<'_>,
        (rel, dir, name): (&str, &RemotePath, &str),
        (facts, temp): (&FileFacts, &RemotePath),
        mut landing: Landing,
    ) -> Result<Option<RemotePath>, Stop> {
        let abort = self.job.control.abort_flag();

        for _ in 0..MAX_TURNS {
            match &landing {
                Landing::Skip => return Ok(None),
                Landing::New(target) => {
                    up.home
                        .confirm(up.fs, dir, abort)
                        .map_err(|error| self.swapped_or_interrupted(rel, error, UPLOAD_STOPPED))?;

                    match up.fs.rename(temp, target) {
                        Ok(()) => return Ok(Some(target.clone())),
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(self.interrupted(error)),
                    }
                }
                Landing::Replace(target) => {
                    if self.replace(up, rel, dir, (temp, target))? {
                        return Ok(Some(target.clone()));
                    }

                    landing = Landing::New(target.clone());
                    continue;
                }
            }

            landing = self.landing(up, rel, (dir, name), facts)?;
        }

        Err(refusal(io::ErrorKind::AlreadyExists, "the name on the server kept being taken").into())
    }

    /// Replaces the file `target` with the temporary file `temp`, both in `dir` (see `replace`). Returns whether it was done:
    /// `false` when the old file was gone by the time it was to be moved aside.
    fn replace(
        &mut self,
        up: &Up<'_>,
        rel: &str,
        dir: &RemotePath,
        names: (&RemotePath, &RemotePath),
    ) -> Result<bool, Stop> {
        let abort = self.job.control.abort_flag();

        match replace_moving_aside(up.fs, &up.home, dir, names, abort) {
            Ok(Replaced::Done { old_left }) => {
                // The item is done: a failure to remove the old one is told, and does not undo it.
                if let Some(error) = old_left {
                    self.fail(rel, &error);
                }

                Ok(true)
            }
            Ok(Replaced::Gone) => Ok(false),
            Err(NotReplaced::Unchecked(error)) => Err(self.swapped_or_interrupted(rel, error, UPLOAD_STOPPED)),
            Err(NotReplaced::NotAside(error)) => Err(Stop::Failed(error)),
            Err(NotReplaced::NotPlaced { told, moved, put_back }) => {
                // A folder that was seen not to be where the walk went ends the job, whether the old file was put back or not.
                Err(if moved {
                    self.stopped_by_swap(rel, &told, UPLOAD_STOPPED)
                } else if put_back {
                    self.interrupted(told)
                } else {
                    self.removed_unchecked(rel, told)
                })
            }
        }
    }
}

/// The names of a folder of the server that are taken, looked up one at a time. The first failure of the server is kept, and
/// the server is not asked again: a lookup that failed would otherwise be repeated for every name tried.
struct Lookup<'a> {
    fs: &'a dyn RemoteFs,
    dir: &'a RemotePath,
    failure: RefCell<Option<io::Error>>,
}

impl<'a> Lookup<'a> {
    fn new(fs: &'a dyn RemoteFs, dir: &'a RemotePath) -> Self {
        Self {
            fs,
            dir,
            failure: RefCell::new(None),
        }
    }

    /// The first free name beside `name` (`name (2)` and so on); the failure of the server when it could not be told.
    fn free(&self, name: &str) -> io::Result<String> {
        let free = free_entry_name(name, |candidate| self.taken(candidate));

        match self.failure.borrow_mut().take() {
            Some(error) => Err(error),
            None => free,
        }
    }

    /// Whether `candidate` is taken: a name that cannot be looked up is, as is every name after a failure.
    fn taken(&self, candidate: &str) -> bool {
        if self.failure.borrow().is_some() {
            return true;
        }

        match self.dir.join(candidate).and_then(|path| self.fs.lstat(&path)) {
            Ok(found) => found.is_some(),
            Err(error) => {
                *self.failure.borrow_mut() = Some(error);

                true
            }
        }
    }
}
