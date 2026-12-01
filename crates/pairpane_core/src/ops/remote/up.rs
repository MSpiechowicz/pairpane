//! An upload: the items of a folder of this computer written into a folder of a server.
//!
//! Before the first file is written the job looks at the server twice over: that it can tell where its folder is (see
//! `Home`), and whether the server's folder is this computer's own source folder, or is inside a folder that is copied
//! (a server on this very computer, a mounted one), which is told by a file it lays in its folder and looks for here
//! (`Probe`). Then what there is to copy is counted, and the items are walked by handle (see `tree`): a folder is made on
//! the server (with its mode and time last) and each file handed to `up_file`. What fails is reported against its item; a
//! server that is gone, or does not answer three items in a row, fails the job. A move removes a folder from this computer
//! when it is empty. A folder of the server that is seen swapped, before a write to it or after, ends the job at once (see
//! `Run::stopped_by_swap`): each further write would be another chance for the swap to win the race between the check and
//! the server's call.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::model::JobPhase;
use crate::vfs::{RemoteFs, RemoteKind, RemotePath, WriteEnd};

use super::super::RemoteJob;
use super::super::copy::in_context;
use super::super::held::{Held, Node};
use super::super::report::{Why, is_marked, refusal};
use super::super::transfer::{Run, Stop};
use super::super::tree::{Spot, Visitor};
use super::home::Home;
use super::strikes::Strikes;
use super::up_local::{holds, remove_folder, server_name};
use super::up_own::{UpOwn, same_name};
use super::up_send::{Discard, PRIVATE_MODE, create_unique};
use super::words::{MOVE_NEEDS_EXACT, UPLOAD, UPLOAD_STOPPED};

/// The permission bits of a folder that has none to give (this computer's own say none, on Windows).
const DEFAULT_FOLDER_MODE: u32 = 0o755;

/// What an upload carries from one item to the next.
pub(super) struct Up<'j> {
    pub(super) fs: &'j dyn RemoteFs,
    /// Where the target is, and where that is for the server.
    pub(super) home: Home,
    /// What the job has put on the server.
    pub(super) own: UpOwn,
    /// Items in a row that failed for want of an answer.
    pub(super) strikes: Strikes,
}

/// A file laid in the server's folder, with a name nothing else has: found in a folder of this computer, it shows that this
/// folder is the one the job writes into, or holds it. Removed when dropped, however the job ends, and by then: the folder
/// of the server is listed again when the job is over, and must not show it. (A cancelled job leaves the removal to the
/// background instead of waiting for a server that may not answer.)
struct Probe<'a> {
    name: String,
    file: Discard<'a>,
    /// Raised when the job is cancelled.
    cancelled: &'a AtomicBool,
}

impl Drop for Probe<'_> {
    fn drop(&mut self) {
        // Done here and now, bounded by the limit of the call; a removal that failed is left to the guard, which asks the
        // server to do it in the background, and is not an error of an item. A cancel does not wait for a server that does
        // not answer: it leaves the removal to the guard from the start.
        if !self.cancelled.load(Ordering::Acquire) {
            self.file.remove_now();
        }
    }
}

/// A folder of the server that the walk is inside of.
struct Frame {
    path: RemotePath,
    /// The job made the folder: it gets its mode and time when it is done.
    created: bool,
}

/// The walk of the items of an upload (see `Run::walk_items`).
struct Uploader<'j> {
    up: Up<'j>,
    /// The folder of the server the items go to.
    root: &'j RemotePath,
    /// The folders of the server below it that the walk is in.
    frames: Vec<Frame>,
    /// The name of the probe, which no folder of the items may hold.
    probe: &'j str,
    /// The walk found the target to be inside what it copies: it ends.
    refused: bool,
}

impl Uploader<'_> {
    /// The folder of the server the walk puts files in.
    fn dir(&self) -> RemotePath {
        self.frames.last().map_or(self.root, |frame| &frame.path).clone()
    }
}

impl Visitor for Uploader<'_> {
    fn file(&mut self, run: &mut Run<'_>, at: &Spot<'_>) -> Result<(), Stop> {
        run.begin_file(at.rel, at.node.size);
        let dir = self.dir();
        let done = run.upload_file(&mut self.up, at, &dir);
        run.end_file();

        if done.is_ok() {
            self.up.strikes.answered();
        }

        done
    }

    fn listed(&mut self, _: &mut Run<'_>, _: &Spot<'_>, nodes: &[Node]) -> Result<(), Stop> {
        if nodes.iter().any(|node| node.name == self.probe) {
            self.refused = true;

            return Err(refuse_inside().into());
        }

        Ok(())
    }

    fn folder(&mut self, run: &mut Run<'_>, at: &Spot<'_>) -> Result<(), Stop> {
        let dir = self.dir();
        let (path, created) = run.upload_folder(&mut self.up, at.rel, &dir, at.node)?;

        self.frames.push(Frame { path, created });
        self.up.strikes.answered();

        Ok(())
    }

    fn left(&mut self, run: &mut Run<'_>, at: &Spot<'_>) -> Result<(), Stop> {
        let frame = self.frames.pop();

        // Last, as adding the contents changes the folder's time (a folder that was there already is left as it is).
        if let Some(Frame { path, created: true }) = frame {
            run.finish_folder(&self.up, at, &path)?;
        }
        if run.moving() {
            remove_folder(at.parent, at.node);
        }

        Ok(())
    }

    fn failed(&mut self, run: &mut Run<'_>, rel: &str, error: io::Error) -> Result<(), Stop> {
        run.item_failed(&mut self.up.strikes, rel, error)
    }

    fn fatal(&self) -> bool {
        self.refused
    }
}

impl Run<'_> {
    pub(super) fn upload(&mut self, job: &RemoteJob) -> Result<(), Stop> {
        // Before anything is written to the server or removed here: a move needs what the server does not tell.
        if self.moving() && !job.fs.can_move() {
            return Err(refusal(io::ErrorKind::Unsupported, MOVE_NEEDS_EXACT).into());
        }

        let from = self.open_folders(&[&self.job.request.from])?;
        let parent = Held::root(&from)?;

        let fs = &*job.fs;
        let abort = self.job.control.abort_flag();
        let home = Home::of(fs, &job.dir, Some(&UPLOAD), abort).map_err(|error| self.interrupted(error))?;

        // Nothing is written but the probe, and a refusal here removes it.
        let probe = self.lay_probe(fs, &job.dir, abort)?;
        if holds(&parent, &probe.name)? {
            return Err(refusal(
                io::ErrorKind::InvalidInput,
                "the folder of the items is the target folder",
            )
            .into());
        }
        let items = self.look_up_items(&parent);

        self.phase(JobPhase::Scanning);
        self.scan_nodes_with(&parent, &items, (Some(&probe.name), false))?;

        self.phase(JobPhase::Copying);
        let mut walk = Uploader {
            up: Up {
                fs,
                home,
                own: UpOwn::default(),
                strikes: Strikes::default(),
            },
            root: &job.dir,
            frames: Vec::new(),
            probe: &probe.name,
            refused: false,
        };

        self.walk_items(&parent, &items, &mut walk)
    }

    /// Lays the file that tells an alias in the folder `dir` of the server. Its name is random and says nothing of this
    /// computer: the walk sees it when the folder is one of its own.
    fn lay_probe<'a>(
        &self,
        fs: &'a dyn RemoteFs,
        dir: &RemotePath,
        cancelled: &'a AtomicBool,
    ) -> Result<Probe<'a>, Stop> {
        let unwritable = |error: io::Error| {
            if error.kind() == io::ErrorKind::Interrupted {
                self.interrupted(error)
            } else {
                refusal(
                    error.kind(),
                    "Nothing was copied: the folder on the server cannot be written to",
                )
                .into()
            }
        };

        let mut made = create_unique(fs, dir, "-probe").map_err(unwritable)?;
        let end = WriteEnd {
            mode: PRIVATE_MODE,
            modified_s: None,
            sync: false,
        };
        let finished = made.writer.finish(&end, self.job.control.abort_flag());

        // A writer that did not finish removes its file when it is dropped; one that did leaves it for the guard.
        if let Err(error) = finished.meta {
            return Err(unwritable(error));
        }
        drop(made.writer);

        Ok(Probe {
            name: made.name,
            file: made.guard,
            cancelled,
        })
    }

    /// Makes the folder for `node` in `dir` of the server, or finds the one that is there (the upload then merges into it,
    /// unless this job made it). Returns its path, and whether the job made it.
    fn upload_folder(
        &mut self,
        up: &mut Up<'_>,
        rel: &str,
        dir: &RemotePath,
        node: &Node,
    ) -> Result<(RemotePath, bool), Stop> {
        let path = dir.join(server_name(&node.name)?)?;
        let created = self.ensure_folder(up, rel, (dir, &path))?;

        if created {
            up.own.add(&path);
        } else if up.own.holds(&path) {
            // Another folder of this computer has this name on the server: its items are not merged into this one.
            return Err(same_name().into());
        }

        Ok((path, created))
    }

    /// Makes the folder `path` of the folder `dir`, private to its owner until its contents are in. `false` when it was there
    /// already; an error when something else is there, a link included (nothing is written through a link). `dir` is
    /// checked to be where the walk went right before the folder is made: one swapped for a link would have it made where
    /// the link leads, and a swap that is seen ends the job (see [`Run::stopped_by_swap`]). `rel` is the folder for the report.
    fn ensure_folder(&mut self, up: &Up<'_>, rel: &str, (dir, path): (&RemotePath, &RemotePath)) -> Result<bool, Stop> {
        let fs = up.fs;
        let mut seen = fs.lstat(path)?;

        if seen.is_none() {
            let abort = self.job.control.abort_flag();

            up.home
                .confirm(fs, dir, abort)
                .map_err(|error| self.swapped_or_interrupted(rel, error, UPLOAD_STOPPED))?;

            match fs.make_dir(path, 0o700) {
                Ok(()) => return Ok(true),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => seen = fs.lstat(path)?,
                Err(error) => return Err(self.interrupted(error)),
            }
        }

        match seen {
            Some(meta) if meta.kind == RemoteKind::Dir => Ok(false),
            Some(_) => Err(refusal(
                io::ErrorKind::AlreadyExists,
                "a file or link on the server has the name of this folder",
            )
            .into()),
            None => Err(io::Error::from(io::ErrorKind::NotFound).into()),
        }
    }

    /// Gives the folder `path` that the walk made, and left, the mode and time of the folder `at` here. A failure is reported
    /// against the folder, which is whole: only a cancel, or a swap that is seen, ends the job.
    fn finish_folder(&mut self, up: &Up<'_>, at: &Spot<'_>, path: &RemotePath) -> Result<(), Stop> {
        let mode = if cfg!(windows) {
            DEFAULT_FOLDER_MODE
        } else {
            at.node.mode & 0o777
        };
        let seconds = at
            .node
            .modified
            .and_then(|millis| u32::try_from(millis.div_euclid(1000)).ok());

        // Where the folder is, right before it is given its attributes: a folder swapped for a link would take them instead.
        let abort = self.job.control.abort_flag();
        let done = match up.home.confirm(up.fs, path, abort) {
            Err(error) => Err((
                "The folder was copied, but it was not given its permissions or time",
                error,
            )),
            Ok(()) => up.fs.set_folder_meta(path, mode, seconds).map_err(|error| {
                (
                    "The folder was copied, but the server did not take its permissions or time",
                    error,
                )
            }),
        };

        match done {
            Ok(()) => Ok(()),
            Err((context, error)) if is_marked(&error, Why::Moved) => {
                Err(self.stopped_by_swap(at.rel, &in_context(context, &error), UPLOAD_STOPPED))
            }
            Err((context, error)) => self.report(at.rel, in_context(context, &error)),
        }
    }
}

/// The error of a folder of the items that holds the probe: the folder the job writes into is inside it.
fn refuse_inside() -> io::Error {
    refusal(
        io::ErrorKind::InvalidInput,
        "a folder cannot be copied or moved into itself",
    )
}
