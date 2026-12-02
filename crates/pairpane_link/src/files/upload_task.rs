//! The blocking half of an upload that a device makes: the task that makes the file, writes what the stream hands over,
//! hashes it, and keeps or removes the file (see [`serve_upload`](super::serve_upload)).
//!
//! The file is kept only when the stream ended as it should. A file that was already finished when the answer was given
//! up stays. An upload that can be taken up again (see [`Resumable`]) is parked instead of removed when its answer ended
//! because the connection was lost, and what it holds stays as it is: the open file, the hash of the bytes written and their
//! number (see [`parked`](super::parked)). What the hash and the count say is only ever what this task has written to the
//! file, never what the device claims.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iroh::EndpointId;
use pairpane_core::vfs::share_root::{NewFile, Written};
use tokio::sync::{mpsc, oneshot, watch};

use super::access::{self, Rights, Root};
use super::parked::{Parked, Upload};
use super::proto::{UploadEnd, WireError};
use super::serve_write::{parent_may, refs, why};
use super::space;
use super::token::Token;
use crate::link::ctx::Ctx;

/// What the stream hands to the task that writes.
pub(super) enum Chunk {
    Data(Vec<u8>),
    Finish(UploadEnd),
}

/// What the task that writes ended with: the file as it is, or why it was removed.
pub(super) type Ended = Result<Written, WireError>;

/// How the upload starts.
pub(super) enum Begin {
    /// A new file is made.
    New,
    /// A parked file is taken up again.
    Parked(Box<Parked>),
}

/// How an upload ended.
enum End {
    Over(Ended),
    /// The file waits for its device, and what was noted of it is kept.
    Parked,
}

/// What an upload that may be taken up again has besides.
pub(super) struct Resumable {
    pub(super) token: Token,
    /// Set (before the stream is let go of) when the answer ended because the connection was lost: the file is parked.
    pub(super) park: Arc<AtomicBool>,
}

/// What the blocking task knows.
pub(super) struct Task {
    pub(super) ctx: Arc<Ctx>,
    pub(super) node: EndpointId,
    pub(super) root: Root,
    pub(super) names: Vec<String>,
    /// Set when the answer is given up.
    pub(super) stop: Arc<AtomicBool>,
    /// How many bytes of the file are written, as far as the file goes.
    pub(super) progress: watch::Sender<u64>,
    pub(super) resumable: Option<Resumable>,
}

/// Whether the device may still write where it is writing: the root is the same folder and still takes what it took. Told from
/// what is in memory, with locks that a write of the sharing file holds: not for a task of the runtime to call directly.
pub(super) fn is_still_writable(ctx: &Ctx, node: &EndpointId, root: &Root) -> bool {
    access::rights_now(ctx, node, root).is_some_and(|now| now != Rights::ReadOnly && now == root.rights)
}

impl Task {
    /// Makes the file (or takes the parked one), says so with how many bytes of it are there, and writes what comes until the
    /// upload ends.
    pub(super) fn run(
        self,
        begin: Begin,
        made: oneshot::Sender<Result<u64, WireError>>,
        finished: oneshot::Sender<Ended>,
        mut wanted: mpsc::Receiver<Chunk>,
    ) {
        #[cfg(test)]
        super::guarded::hold(&self.ctx.hooks.hang_files);

        let resumed = matches!(begin, Begin::Parked(_));
        let upload = match self.start(begin) {
            Ok(upload) => upload,
            Err(kind) => {
                self.release();
                let _ = made.send(Err(kind));
                return;
            }
        };
        let id = upload.file.id().clone();

        let end = if made.send(Ok(upload.bytes)).is_err() {
            // The answer was given up while the file was made (the connection was lost, as the stream of a request that
            // the device gave up waiting for is). A new file is removed, as the file drops, and so is its place. A file
            // that was parked is parked again, as it is when the answer is given up later: what it has is not lost to a
            // device that let go of a connection that was slow to answer, and the caps and the checks are those of any
            // park.
            if resumed {
                self.keep(upload)
            } else {
                drop(upload);
                End::Over(Err(WireError::Other))
            }
        } else {
            self.write(upload, &mut wanted)
        };

        let ended = match end {
            End::Over(ended) => ended,
            // The file is held with its place, until it is taken up again or removed.
            End::Parked => {
                let _ = finished.send(Err(WireError::Other));
                return;
            }
        };

        // The file is kept or removed by now. A file that is whole may be told by another id than the one it was made
        // with (a time that is set can change it), and the device still owns it.
        self.ctx.made.end_upload(&self.node, &id);
        match &ended {
            Ok(written) => self.ctx.made.renamed(&self.node, &id, written.id.clone()),
            Err(_) => self.ctx.made.forget(&self.node, &id),
        }
        self.release();
        let _ = finished.send(ended);
    }

    /// Gives up the token of the upload, when it has one and is not parked.
    fn release(&self) {
        if let Some(resumable) = &self.resumable {
            self.ctx.parking.end(&self.node, resumable.token);
        }
    }

    /// The file to write to: a new one, or the parked one when the device may still write where it was.
    fn start(&self, begin: Begin) -> Result<Upload, WireError> {
        let file = match begin {
            Begin::New => self.new_file()?,
            Begin::Parked(parked) => return self.take_up(parked),
        };
        let id = file.id().clone();
        let owned = self.root.rights == Rights::DropBox;

        // The file has its final name from the start, and a parked one stays so for a minute (and, after a crash, for good), so
        // it is known as one from another computer from the moment it is there, not only when it is whole.
        file.mark_downloaded();

        // What a drop box is made of is what its device made: the file is its own from the moment it is there. Until it is whole
        // or gone it is told as being filled, so it is not renamed or removed meanwhile.
        self.ctx.made.begin_upload(&self.node, id.clone());
        if owned {
            self.ctx.made.add(&self.node, id);
        }

        Ok(Upload {
            file,
            hasher: blake3::Hasher::new(),
            bytes: 0,
        })
    }

    /// The parked upload, once what the device may do is looked at again: before a byte is written to it. When it may not write
    /// there any more the file is removed.
    fn take_up(&self, parked: Box<Parked>) -> Result<Upload, WireError> {
        if !is_still_writable(&self.ctx, &self.node, &self.root) {
            parked.discard(&self.ctx.made);

            return Err(WireError::PermissionDenied);
        }

        Ok(parked.upload)
    }

    /// Makes the new file, unless the disk is too full for it or the device owns as much as it may.
    fn new_file(&self) -> Result<NewFile, WireError> {
        if self.root.rights == Rights::DropBox && self.ctx.made.is_full(&self.node) {
            return Err(WireError::Busy);
        }

        let share = access::open_for_new(&self.root)?;
        let allowed = parent_may(&self.ctx, &self.node, self.root.rights);
        let file = share
            .create_file(&refs(&self.names), allowed.as_deref())
            .map_err(|error| why(&error))?;

        if self.space_is_low(&file, 0) {
            return Err(WireError::NoSpace);
        }

        Ok(file)
    }

    /// Whether the disk of the file would have less free than it must keep once `pending` bytes more are written. A disk that
    /// cannot say is taken as one that has room.
    fn space_is_low(&self, file: &NewFile, pending: u64) -> bool {
        space::as_seen(&self.ctx, file.free_space()).is_ok_and(|(free, total)| space::is_low(free, total, pending))
    }

    /// Writes the chunks until the one that ends the file. The file is removed by every way out but the last (it drops), and
    /// the one that parks it.
    fn write(&self, mut upload: Upload, wanted: &mut mpsc::Receiver<Chunk>) -> End {
        loop {
            // The stream was let go of, or the answer was given up.
            let Some(chunk) = wanted.blocking_recv() else {
                return self.cut_off(upload);
            };

            match chunk {
                Chunk::Data(data) => {
                    if let Err(kind) = self.append(&mut upload, &data) {
                        return End::Over(Err(kind));
                    }
                }
                Chunk::Finish(end) => return End::Over(self.finish(upload, &end)),
            }
        }
    }

    /// Writes one frame of bytes, and tells how far the file is.
    fn append(&self, upload: &mut Upload, data: &[u8]) -> Result<(), WireError> {
        // The frame is counted with what the other uploads are writing, until it is on the disk.
        let writing = self.ctx.reserved.hold(data.len() as u64);
        if self.space_is_low(&upload.file, writing.pending()) {
            return Err(WireError::NoSpace);
        }

        #[cfg(test)]
        super::serve_read::hold(&self.ctx.hooks.hang_write, &self.stop);

        // A plain upload is over when its answer is given up; one that may be taken up again goes on to what the stream was
        // let go of for (which is told by the channel and not by this flag).
        if self.resumable.is_none() && self.stop.load(Ordering::Relaxed) {
            return Err(WireError::Other);
        }

        upload.file.write_all(data).map_err(|error| why(&error))?;
        upload.hasher.update(data);
        upload.bytes += data.len() as u64;
        self.progress.send_replace(upload.bytes);

        Ok(())
    }

    /// The end of the file: what the device may do is looked at once more before it is kept, and its length and hash are what
    /// this task wrote.
    fn finish(&self, upload: Upload, end: &UploadEnd) -> Ended {
        if !is_still_writable(&self.ctx, &self.node, &self.root) {
            return Err(WireError::PermissionDenied);
        }

        if end.bytes != upload.bytes || end.blake3 != upload.hasher.finalize().to_hex().as_str() {
            return Err(WireError::Damaged);
        }

        // A file from another computer is known as one (again: it was marked when it was made), and in a drop box it is not made one that runs: a device makes its
        // files as it likes, but a drop box keeps the execute bits and the write of the group and the others off them.
        upload.file.mark_downloaded();
        let mode = self.root.rights.file_mode(end.mode);

        upload
            .file
            .finish(mode, end.modified, end.sync)
            .map_err(|error| why(&error))
    }

    /// What becomes of the file when nothing more comes: it is parked when the connection was lost, and else removed.
    fn cut_off(&self, upload: Upload) -> End {
        let Some(resumable) = &self.resumable else {
            return End::Over(Err(WireError::Other));
        };
        if !resumable.park.load(Ordering::Acquire) {
            return End::Over(Err(WireError::Other));
        }

        self.keep(upload)
    }

    /// Parks the file, when the device may still write where it is and the table has room; else it is removed.
    fn keep(&self, upload: Upload) -> End {
        let Some(resumable) = &self.resumable else {
            return End::Over(Err(WireError::Other));
        };
        let mut parked = Parked::new(
            self.node,
            resumable.token,
            (self.root.clone(), self.names.clone()),
            upload,
        );

        // The sharing is read before it is looked at: a change that comes after is seen by the table (see
        // `Parking::park`). A change that comes in between (of what any device may reach, not necessarily this one)
        // makes the table give the upload back, and it is looked at once more, so only a grant of this device that went
        // is a reason to remove its file.
        for _ in 0..2 {
            let epoch = self.ctx.sharing_epoch.load(Ordering::Acquire);
            if !is_still_writable(&self.ctx, &self.node, &self.root) {
                return End::Over(Err(WireError::PermissionDenied));
            }

            #[cfg(test)]
            super::guarded::hold(&self.ctx.hooks.hang_park);

            match self.ctx.parking.park(&self.ctx, parked, epoch) {
                Ok(()) => return End::Parked,
                Err(back) if self.ctx.sharing_epoch.load(Ordering::Acquire) != epoch => parked = back,
                // Not parked: the file goes as the upload does.
                Err(_) => break,
            }
        }

        End::Over(Err(WireError::Other))
    }
}
