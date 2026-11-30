//! Where a file of an upload goes on the server, and how it gets there: asked about when something is there already,
//! put in place by a rename that refuses to replace, and, for a replacement, by moving the old file aside first.
//!
//! A replacement is made so that the old file is never lost and never replaced in one step (a server may have no rename
//! that refuses to replace, and the one that has it does not say so): the target is renamed to a random `.pairpane-` name
//! ending in `.old`, the finished temporary file is renamed to the target, and only then is the old file removed. When the
//! second rename fails, the old file is renamed back; when that fails too, it stays under its temporary name and the item
//! says so. Before the set-aside and before each rename into place the folder is checked to be where the walk went (see
//! `Home`).

use std::cell::RefCell;
use std::io;

use crate::model::FileFacts;
use crate::vfs::{RemoteFs, RemoteKind, RemotePath};

use super::super::conflict::{Decision, free_entry_name};
use super::super::copy::in_context;
use super::super::report::{Why, is_marked, refusal};
use super::super::transfer::{Run, Stop};
use super::random_name;
use super::up::Up;
use super::up_own::same_name;
use super::words::UPLOAD_STOPPED;

/// How many times a name that was taken meanwhile is asked about again before the item fails.
const MAX_TURNS: u32 = 10;

/// Names tried for the old file to be moved aside.
const MAX_ASIDE: u32 = 10;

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

/// What a replacement came to.
enum Replaced {
    Done,
    /// The old file was gone by the time it was to be moved aside: the file goes to a free name.
    Gone,
}

/// The words of a failure that leaves the old file where it was moved to.
const OLD_KEPT: &str = "The old file stays on the server under a name that starts with .pairpane- and ends with .old, and the new one was not put in place";
/// The words of a set-aside whose outcome is not known (the connection was lost, or the server did not answer): the rename may
/// have been made, and the old file may be under its temporary name.
const OLD_MAYBE: &str = "The old file may stay on the server under a name that starts with .pairpane- and ends with .old, or under its own name, and the new one was not put in place";
const OLD_LEFT: &str = "The file was replaced, but the old one stays on the server under a name that starts with .pairpane- and ends with .old";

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
                Landing::Replace(target) => match self.replace(up, rel, dir, (temp, target))? {
                    Replaced::Done => return Ok(Some(target.clone())),
                    Replaced::Gone => {
                        landing = Landing::New(target.clone());
                        continue;
                    }
                },
            }

            landing = self.landing(up, rel, (dir, name), facts)?;
        }

        Err(refusal(io::ErrorKind::AlreadyExists, "the name on the server kept being taken").into())
    }

    /// Replaces the file `target` with the temporary file `temp`, both in `dir`: the old one is moved aside, the new one put
    /// in place, and the old one removed (see the top of this file).
    fn replace(
        &mut self,
        up: &Up<'_>,
        rel: &str,
        dir: &RemotePath,
        (temp, target): (&RemotePath, &RemotePath),
    ) -> Result<Replaced, Stop> {
        let abort = self.job.control.abort_flag();

        up.home
            .confirm(up.fs, dir, abort)
            .map_err(|error| self.swapped_or_interrupted(rel, error, UPLOAD_STOPPED))?;
        let Some(aside) = set_aside(up.fs, dir, target)? else {
            return Ok(Replaced::Gone);
        };

        // From here the old file is somewhere else: whatever goes wrong puts it back.
        if let Err(error) = up.home.confirm(up.fs, dir, abort) {
            return Err(self.put_old_back(up.fs, rel, (&aside, target), error));
        }
        if let Err(error) = up.fs.rename(temp, target) {
            return Err(self.put_old_back(up.fs, rel, (&aside, target), error));
        }

        // The new file is in place and the item is done: a failure to remove the old one is told, and does not undo it.
        if let Err(error) = up.fs.remove_file(&aside) {
            self.fail(rel, &in_context(OLD_LEFT, &error));
        }

        Ok(Replaced::Done)
    }

    /// Renames the old file `aside` back to `target`, after `error` kept the new one from being put in place. Returns how the
    /// item ends: with the error, or with the words that say where the old file is when it could not be put back. A folder
    /// that was seen not to be where the walk went (`error`) ends the job, whether the old file was put back or not.
    fn put_old_back(
        &mut self,
        fs: &dyn RemoteFs,
        rel: &str,
        (aside, target): (&RemotePath, &RemotePath),
        error: io::Error,
    ) -> Stop {
        let put_back = fs.rename(aside, target).is_ok();
        let told = if put_back {
            in_context("Kept the old file: the new one could not be put in place", &error)
        } else {
            refusal(error.kind(), OLD_KEPT)
        };

        if is_marked(&error, Why::Moved) {
            self.stopped_by_swap(rel, &told, UPLOAD_STOPPED)
        } else if put_back {
            self.interrupted(told)
        } else {
            self.removed_unchecked(rel, told)
        }
    }
}

/// Renames the old file `target` of `dir` to a name of its own that nothing has. `None` when it is gone by now.
fn set_aside(fs: &dyn RemoteFs, dir: &RemotePath, target: &RemotePath) -> Result<Option<RemotePath>, Stop> {
    for _ in 0..MAX_ASIDE {
        let aside = dir.join(&random_name(".old")?)?;

        match fs.rename(target, &aside) {
            Ok(()) => return Ok(Some(aside)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(not_moved_aside(&error).into()),
        }
    }

    Err(refusal(
        io::ErrorKind::AlreadyExists,
        "no free name was found to move the old file aside",
    )
    .into())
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
