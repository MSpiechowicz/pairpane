//! One file of an upload: opened by its folder's handle, asked about when the server has the name, written to a temporary
//! file, checked, and put in place; for a move, the original is removed last, only when it is seen unchanged.
//!
//! A move removes the original once every one of these holds: all its bytes were sent and the server's open file shows its
//! exact size, the server flushed the file to its disk where it can, the file was renamed into place, the server says the
//! file at its name is a file of that size, the way to the folder was the same before and is the same after the rename,
//! and the file here is the very entry that was read with the size and times it had. Anything else keeps the original and
//! reports the item.
//!
//! What this cannot see: a file rewritten in place to the same size within the same time on this computer's disk is
//! the file that was read. A caller that cannot accept that copies instead of moving.

use std::fs::{File, Metadata};
use std::io;
use std::time::UNIX_EPOCH;

use crate::model::FileFacts;
use crate::vfs::{RemotePath, WriteEnd};

use super::super::copy::in_context;
use super::super::held::Node;
use super::super::report::{Why, is_marked, refusal};
use super::super::transfer::{Run, Stop};
use super::super::tree::Spot;
use super::up::Up;
use super::up_local::{remove_original, server_name};
use super::up_place::Landing;
use super::up_send::whole;
use super::words::UPLOAD_STOPPED;

/// The permission bits of a file that has none to give (this computer's own say none, on Windows).
const DEFAULT_FILE_MODE: u32 = 0o644;

impl Run<'_> {
    /// Uploads the file `at` into the folder `dir` of the server: asks what to do when its name is taken, writes a
    /// temporary file and puts it in place; a move then removes the file from this computer.
    pub(super) fn upload_file(&mut self, up: &mut Up<'_>, at: &Spot<'_>, dir: &RemotePath) -> Result<(), Stop> {
        // A name that is not text, or holds a backslash, cannot be sent as it is.
        let name = server_name(&at.node.name)?;
        let mut file = at.parent.open_file(at.node)?;

        // What the file is as it is read: a move removes it only while it is still that.
        let read = file.metadata()?;
        let size = read.len();
        let seconds = whole_seconds(&read);
        let facts = FileFacts {
            size,
            modified: seconds
                .and_then(|seconds| i64::try_from(seconds).ok())
                .map(|seconds| seconds * 1000),
            dir: false,
        };

        let landing = self.landing(up, at.rel, (dir, name), &facts)?;
        if landing == Landing::Skip {
            self.skipped += 1;

            return Ok(());
        }

        let end = WriteEnd {
            mode: self.inner.hooks.upload_mode.unwrap_or_else(|| file_mode(at.node)),
            modified_s: seconds.and_then(|seconds| u32::try_from(seconds).ok()),
            sync: self.moving(),
        };
        let mut sent = self.send(up, &mut file, (dir, size), &end)?;
        self.checkpoint()?;

        let Some(placed) = self.put_in_place(up, (at.rel, dir, name), (&facts, &sent.temp), landing)? else {
            self.skipped += 1;

            return Ok(());
        };
        sent.leftover.keep = true;
        up.own.add(&placed);

        if sent.meta_unset {
            self.fail(
                at.rel,
                &refusal(
                    io::ErrorKind::Other,
                    "It was copied, but the server did not take its permissions or time",
                ),
            );
        }

        if sent.mode_raised {
            self.fail(
                at.rel,
                &refusal(
                    io::ErrorKind::Other,
                    "It was copied, but it keeps the permission to be read by its owner, which the check needed",
                ),
            );
        }

        if self.moving() {
            self.remove_local(up, at, (dir, &placed), (&file, &read))?;
        }

        Ok(())
    }

    /// Removes the file `at` from this computer after the move of it: only when the server has all of it at `placed`, in the
    /// folder `dir` that is where the walk went, and the file here is still the one that was read (`read` is what `file`
    /// said of it when it was opened). The original is kept, and the item reported, otherwise.
    fn remove_local(
        &mut self,
        up: &Up<'_>,
        at: &Spot<'_>,
        (dir, placed): (&RemotePath, &RemotePath),
        (file, read): (&File, &Metadata),
    ) -> Result<(), Stop> {
        // A pause ends before the looks: they must be of the moment of the removal.
        self.checkpoint()?;

        let unchecked =
            |error: io::Error| in_context("Kept the original: the file on the server could not be checked", &error);
        let stored = up.fs.lstat(placed).map_err(unchecked)?;

        if !stored.as_ref().is_some_and(|meta| whole(meta, read.len())) {
            return Err(refusal(
                io::ErrorKind::Other,
                "Kept the original: the file on the server is not what was sent",
            )
            .into());
        }

        // Where the file went, once more and as late as it can be: a folder swapped for a link meanwhile would have had it
        // put in another folder.
        if let Err(error) = up.home.confirm_after(up.fs, dir, self.after_check()) {
            let kept = in_context("Kept the original", &error);

            return Err(if is_marked(&error, Why::Moved) {
                self.stopped_by_swap(at.rel, &kept, UPLOAD_STOPPED)
            } else {
                self.removed_unchecked(at.rel, kept)
            });
        }

        remove_original(at.parent, at.node, (file, read))?;

        Ok(())
    }
}

/// The time of last modification of the file `meta` says, in whole seconds since the Unix epoch; `None` before it.
fn whole_seconds(meta: &Metadata) -> Option<u64> {
    let modified = meta.modified().ok()?;

    modified.duration_since(UNIX_EPOCH).ok().map(|since| since.as_secs())
}

/// The permission bits a file is given on the server: those of the file here, without the special bits.
fn file_mode(node: &Node) -> u32 {
    if cfg!(windows) {
        DEFAULT_FILE_MODE
    } else {
        node.mode & 0o777
    }
}
