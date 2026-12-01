//! What an upload does to get one file onto the server as a temporary file: the file is made new (never opened if it
//! exists), the bytes of the local file are pumped into it, it is finished (its mode, its time, a flush for a move), checked
//! to be whole, and, when the job verifies, read back and hashed.
//!
//! The temporary file is guarded in two ways. Until it is finished, the writer that holds it removes it when dropped (that
//! is the contract of `RemoteWriter`); once finished, it is left to the [`Discard`], which is made before the file is asked
//! for and removes it unless it is put in place. A writer on a connection that was lost cannot remove its file, and a
//! connection lost while the server makes the file leaves one that no writer holds: the [`Discard`], whose call is made on
//! the connection that comes next, removes both. So no path out (an error, a cancel, a panic) leaves a `.part` on the server
//! that can be reached again. The removal of the file of an item that failed or was cancelled is eventual, not done when
//! the item ends (see [`Discard`]).
//!
//! The local file is pumped for exactly the size it had when it was opened: fewer bytes, or one more, mean it changed while
//! it was read, and nothing is put in place.

use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::atomic::AtomicBool;

use crate::model::JobPhase;
use crate::vfs::{RemoteFs, RemoteKind, RemoteMeta, RemotePath, RemoteWriter, WriteEnd};

use super::super::report::refusal;
use super::super::task::Tally;
use super::super::transfer::{Run, Stop};
use super::random_name;
use super::read_back::{NOT_AS_LARGE_AS_HERE, hash_of};
use super::up::Up;
use super::words::NOT_KEPT_PRIVATE;

/// Names tried for a file laid on the server before giving up.
const MAX_NAMES: u32 = 10;

/// The mode a temporary file is made with: nobody else reads it before it is whole.
pub(super) const PRIVATE_MODE: u32 = 0o600;

/// The permission bits of the group and of others: a mode with none of them is private.
pub(super) const OTHERS: u32 = 0o077;

/// The permission to read for the file's owner: the job is that owner on the server, and cannot read its own file back
/// without it.
pub(super) const OWNER_READ: u32 = 0o400;

/// Whether the file that was finished with `end` is readable by others against what was asked: the mode was a private one, the
/// server does not make a private file private (`RemoteFs::creates_private`), did not take the mode (`unset`), and `meta`, what
/// it holds, does not show a mode without permission for the group and others.
fn left_open(fs: &dyn RemoteFs, end: &WriteEnd, unset: bool, meta: &RemoteMeta) -> bool {
    unset && !fs.creates_private() && end.mode & OTHERS == 0 && meta.mode.is_none_or(|mode| mode & OTHERS != 0)
}

/// A file of the server that this job made, or may have made, removed again (best effort, see `RemoteFs::discard_file`) when
/// this is dropped, unless it was put in place (`keep`).
///
/// Dropping it makes one call to the server, and when the connection was lost, that call opens a new one. That is meant: a
/// writer on a lost connection cannot remove its file, and this is what does, on the connection that comes next. The call
/// is bounded (`discard_file` ends at its request limit at the latest, an SFTP one in the background after the call
/// returns, and a connection attempt ends at its own limit), it fails with an error that is dropped, and it is made on the
/// way out of a panic too: an implementation does not panic for a server that is gone. The removal of a file that a failed or
/// cancelled item leaves is therefore eventual: it is asked for before the item ends, and the server does it a moment later.
pub(super) struct Discard<'a> {
    fs: &'a dyn RemoteFs,
    path: RemotePath,
    pub(super) keep: bool,
}

impl<'a> Discard<'a> {
    pub(super) fn new(fs: &'a dyn RemoteFs, path: RemotePath) -> Self {
        Self { fs, path, keep: false }
    }
}

impl Discard<'_> {
    /// Removes the file now, and waits for the answer (bounded by the limit of the call). When that fails the guard stays
    /// armed: it asks the server to remove the file in the background when it is dropped.
    pub(super) fn remove_now(&mut self) {
        if self.fs.remove_file(&self.path).is_ok() {
            self.keep = true;
        }
    }
}

impl Drop for Discard<'_> {
    fn drop(&mut self) {
        if !self.keep {
            let _ = self.fs.discard_file(&self.path);
        }
    }
}

/// A file made new in `dir`: its name, its path, the writer that holds it and the guard that removes it.
pub(super) struct Made<'a> {
    pub(super) name: String,
    pub(super) path: RemotePath,
    pub(super) writer: Box<dyn RemoteWriter>,
    /// Armed before the file was asked for: a connection that is lost while the server makes it leaves a file that no
    /// writer holds, and this removes it.
    pub(super) guard: Discard<'a>,
}

/// Makes a file new in `dir` with a random name that ends in `ending`, private to its owner. A name that is taken (by anyone:
/// nothing there is ever opened) is skipped and another tried; any other failure is the caller's, with the file that may
/// have been made guarded for removal all the same.
pub(super) fn create_unique<'a>(fs: &'a dyn RemoteFs, dir: &RemotePath, ending: &str) -> io::Result<Made<'a>> {
    for _ in 0..MAX_NAMES {
        let name = random_name(ending)?;
        let path = dir.join(&name)?;

        // Before the call: whether it took effect is not known when the connection is lost during it.
        let mut guard = Discard::new(fs, path.clone());

        match fs.create_new(&path, PRIVATE_MODE) {
            Ok(writer) => {
                return Ok(Made {
                    name,
                    path,
                    writer,
                    guard,
                });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                // Not ours: the name was taken, and what is there is not removed.
                guard.keep = true;
            }
            Err(error) => return Err(error),
        }
    }

    Err(refusal(
        io::ErrorKind::AlreadyExists,
        "no free name was found for a temporary file",
    ))
}

/// The bytes a [`Run::pump`] moves, as a `Write` that hands them to the writer of a file of the server.
///
/// It never fails with `Interrupted`: `write_all` retries that for ever. A write the server's writer interrupted for a
/// cancel is an error of another kind, and `interrupted` says it was that.
struct Sink<'a> {
    writer: &'a mut dyn RemoteWriter,
    cancel: &'a AtomicBool,
    interrupted: bool,
}

impl Write for Sink<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.writer.write(buf, self.cancel) {
            Ok(()) => Ok(buf.len()),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                self.interrupted = true;

                Err(refusal(io::ErrorKind::Other, "the write was interrupted"))
            }
            Err(error) => Err(error),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A temporary file of the server, finished and whole as far as the server says.
pub(super) struct Sent<'a> {
    pub(super) temp: RemotePath,
    /// Removes the file unless it is put in place.
    pub(super) leftover: Discard<'a>,
    /// The server did not take the mode and time.
    pub(super) meta_unset: bool,
    /// The file was given the permission to be read by its owner, which its own mode lacks, for the check that reads it back.
    pub(super) mode_raised: bool,
}

impl Run<'_> {
    /// Writes the local file `file` (`size` bytes, as it was when it was opened) to a new temporary file in `dir`, and
    /// finishes it as `end` says. Returns the file with the guard that removes it.
    pub(super) fn send<'u>(
        &mut self,
        up: &Up<'u>,
        file: &mut File,
        (dir, size): (&RemotePath, u64),
        end: &WriteEnd,
    ) -> Result<Sent<'u>, Stop> {
        // A private file for a server that has said it cannot give a mode, and makes files with its own: it would be open to
        // others while it is sent, and cannot be made private after. It is refused before a byte is sent or a file is made.
        if !up.fs.creates_private() && end.mode & OTHERS == 0 && up.fs.can_set_mode() == Some(false) {
            return Err(refusal(io::ErrorKind::Unsupported, NOT_KEPT_PRIVATE).into());
        }

        let Made {
            path: temp,
            mut writer,
            guard: leftover,
            ..
        } = create_unique(up.fs, dir, ".part").map_err(|error| self.interrupted(error))?;

        let sent = self.push(file, &mut *writer, size)?;
        self.checkpoint()?;

        // A file that is read back is given the permission to read it: one made unreadable to its owner (as a file of mode
        // 0o200 is) could not be read by the server's own user. It keeps that permission: the mode is never set afterwards
        // by the path of the file, as what is at that path may be another file by then (a hard link put in its place).
        let verifying = sent.is_some();
        let written = WriteEnd {
            mode: if verifying { end.mode | OWNER_READ } else { end.mode },
            ..*end
        };

        let finished = writer.finish(&written, self.job.control.abort_flag());
        let meta = match finished.meta {
            Ok(meta) => meta,
            // The writer removes a file it did not finish whole when it is dropped here.
            Err(error) => return Err(self.interrupted(error)),
        };

        // From here the writer leaves the file where it is.
        drop(writer);

        if !whole(&meta, size) {
            return Err(refusal(io::ErrorKind::InvalidData, NOT_AS_LARGE_AS_HERE).into());
        }

        // The copy is not left to be read by others on a server that made it with its own defaults and did not take the mode:
        // `leftover` removes it as this returns.
        if left_open(up.fs, &written, finished.meta_set.is_err(), &meta) {
            return Err(refusal(io::ErrorKind::Unsupported, NOT_KEPT_PRIVATE).into());
        }

        if let Some(hash) = sent {
            self.check_sent(up.fs, &temp, size, hash)?;
        }

        Ok(Sent {
            temp,
            leftover,
            meta_unset: finished.meta_set.is_err(),
            mode_raised: written.mode != end.mode,
        })
    }

    /// Pumps exactly `size` bytes of `file` into `writer`, and finds out that there is no byte more. Returns the hash of what
    /// was sent when the job verifies.
    fn push(
        &mut self,
        file: &mut File,
        writer: &mut dyn RemoteWriter,
        size: u64,
    ) -> Result<Option<blake3::Hash>, Stop> {
        if !self.job.request.verify {
            self.push_into(file, writer, size, &mut crc32fast::Hasher::new())?;

            return Ok(None);
        }

        let mut hasher = blake3::Hasher::new();
        self.push_into(file, writer, size, &mut hasher)?;

        Ok(Some(hasher.finalize()))
    }

    fn push_into(
        &mut self,
        file: &mut File,
        writer: &mut dyn RemoteWriter,
        size: u64,
        seen: &mut impl Tally,
    ) -> Result<(), Stop> {
        let mut sink = Sink {
            writer,
            cancel: self.job.control.abort_flag(),
            interrupted: false,
        };

        let pumped = self.pump(&mut Read::take(&mut *file, size), &mut sink, size, seen);
        if sink.interrupted {
            return Err(self.interrupted(io::ErrorKind::Interrupted.into()));
        }

        if pumped? < size {
            return Err(refusal(io::ErrorKind::UnexpectedEof, "the file got shorter while it was copied").into());
        }
        if has_more(file)? {
            return Err(refusal(io::ErrorKind::InvalidData, "the file got longer while it was copied").into());
        }

        Ok(())
    }

    /// Fails unless the temporary file `temp` hashes, read back from the server, as what was sent.
    fn check_sent(&mut self, fs: &dyn RemoteFs, temp: &RemotePath, size: u64, sent: blake3::Hash) -> Result<(), Stop> {
        self.phase(JobPhase::Verifying);
        let stored = self.hash_remote(fs, temp, size);
        self.phase(JobPhase::Copying);

        // A test can make every copy differ, to see a mismatch handled.
        if stored? != sent || self.inner.hooks.corrupt_verify {
            return Err(refusal(io::ErrorKind::InvalidData, "the copy does not match the original").into());
        }

        Ok(())
    }

    /// The BLAKE3 hash of the file `path` of the server, which must be `size` bytes.
    fn hash_remote(&mut self, fs: &dyn RemoteFs, path: &RemotePath, size: u64) -> Result<blake3::Hash, Stop> {
        let mut stopped = None;
        let cancel = self.job.control.abort_flag();

        // The read stops with an error that is not the caller's to tell when the job is cancelled: the stop is kept.
        let hashed = hash_of(fs, path, (size, NOT_AS_LARGE_AS_HERE), cancel, &mut || {
            if let Err(cancelled) = self.checkpoint() {
                stopped = Some(Stop::from(cancelled));

                return Err(io::ErrorKind::Interrupted.into());
            }
            self.tick(false);

            Ok(())
        });

        match (stopped, hashed) {
            (Some(stop), _) => Err(stop),
            (None, Ok(hash)) => Ok(hash),
            (None, Err(error)) => Err(self.interrupted(error)),
        }
    }
}

/// Whether the server says that `meta` is a whole file of `size` bytes.
pub(super) fn whole(meta: &RemoteMeta, size: u64) -> bool {
    meta.kind == RemoteKind::File && meta.size == size
}

/// Whether `file` holds a byte more at the place it is read to.
fn has_more(file: &mut File) -> io::Result<bool> {
    let mut byte = [0_u8; 1];

    loop {
        match file.read(&mut byte) {
            Ok(count) => return Ok(count > 0),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}
