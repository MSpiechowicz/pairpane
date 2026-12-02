//! A new file of a device, being written: the answer to an `upload` (or a `create`) request, kept open while the caller hands
//! over the bytes, which a task of the runtime sends in frames of [`MAX_DATA`] bytes while the caller goes on (see
//! [`writer_pump`](super::writer_pump)).
//!
//! The task keeps at most [`BUFFERED_FRAMES`] frames (1 MiB) ahead, so a caller that writes faster than the network takes
//! is held back. What the caller hands over is hashed here, and ends with the BLAKE3 and the number of bytes, which the
//! device checks against what it received. The device may stop the upload at any point (the disk is full, it may not write
//! here any more) and says so on the stream, which the task hears while it sends; the first failure is kept and every later
//! call returns it. A writer that is dropped before the file is finished resets the stream, and the device removes the
//! file. A connection that is lost is the same end for an upload made with `create`; one made with `upload` goes on after a
//! new connection (see [`writer_resume`](super::writer_resume)), and fails with the lost connection when it cannot.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iroh::endpoint::{RecvStream, SendStream};
use pairpane_core::vfs::{Finished, RemoteKind, RemoteWriter, WriteEnd};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::bridge::TICK;
use super::client::{Active, Limits};
use super::error::{cancelled, fail, lost, meta_not_set, unexpected};
use super::frame::MAX_DATA;
use super::proto::UploadEnd;
use super::writer_pump::{Command, Failure, Reply, Resume, pump};
use crate::link::ctx::lock;

/// The frames the task may be ahead of the caller.
const BUFFERED_FRAMES: usize = 4;

/// The writer of one file.
pub(super) struct DeviceWriter {
    handle: Handle,
    commands: mpsc::Sender<Command>,
    pump: JoinHandle<()>,
    failure: Failure,
    /// The bytes handed over and not sent yet: less than [`MAX_DATA`].
    chunk: Vec<u8>,
    hasher: blake3::Hasher,
    bytes: u64,
    finished: bool,
    _active: Active,
}

impl DeviceWriter {
    /// Starts sending the file of an upload that was opened (its first answer is read) on the halves of its stream; `resume`
    /// is what it takes to go on after a lost connection, for an upload that can.
    pub(super) fn start(
        handle: &Handle,
        streams: (SendStream, RecvStream),
        resume: Option<Resume>,
        (limits, active): (Limits, Active),
    ) -> Self {
        let (commands, taken) = mpsc::channel(BUFFERED_FRAMES);
        let failure = Failure::default();
        let pump = handle.spawn(pump(streams, resume, taken, limits, Arc::clone(&failure)));

        Self {
            handle: handle.clone(),
            commands,
            pump,
            failure,
            chunk: Vec::with_capacity(MAX_DATA),
            hasher: blake3::Hasher::new(),
            bytes: 0,
            finished: false,
            _active: active,
        }
    }

    /// What the task failed with, or a lost connection when it ended without saying.
    fn failed(&self) -> io::Error {
        match &*lock(&self.failure) {
            Some((kind, text)) => io::Error::new(*kind, text.clone()),
            None => lost(),
        }
    }

    /// Hands a command to the task, waiting in steps of [`TICK`] while it is behind, so a cancel is seen.
    fn hand_over(&self, command: Command, cancel: &AtomicBool) -> io::Result<()> {
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(cancelled());
            }

            match self
                .handle
                .block_on(async { timeout(TICK, self.commands.reserve()).await })
            {
                Ok(Ok(permit)) => {
                    permit.send(command);

                    return Ok(());
                }
                // The task ended: it says why.
                Ok(Err(_)) => return Err(self.failed()),
                Err(_) => {}
            }
        }
    }

    /// Sends what is held back, as a frame.
    fn send_chunk(&mut self, cancel: &AtomicBool) -> io::Result<()> {
        if self.chunk.is_empty() {
            return Ok(());
        }

        let chunk = std::mem::replace(&mut self.chunk, Vec::with_capacity(MAX_DATA));

        self.hand_over(Command::Data(chunk), cancel)
    }

    /// The end of the file, as far as the device says it: after the last byte was sent and the device has checked them.
    fn end_file(&mut self, end: &WriteEnd, cancel: &AtomicBool) -> io::Result<Reply> {
        if self.finished {
            return Err(fail(io::ErrorKind::Other, "the file is finished"));
        }
        self.finished = true;

        if cancel.load(Ordering::Acquire) {
            return Err(cancelled());
        }

        self.send_chunk(cancel)?;

        let (reply, mut answer) = oneshot::channel();
        let hash = std::mem::take(&mut self.hasher).finalize().to_hex().to_string();
        let end = UploadEnd {
            bytes: self.bytes,
            blake3: hash,
            mode: end.mode,
            modified: end.modified_s,
            sync: end.sync,
        };
        self.hand_over(Command::Finish(end, reply), cancel)?;

        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(cancelled());
            }

            match self.handle.block_on(async { timeout(TICK, &mut answer).await }) {
                Ok(Ok(result)) => return self.whole(result?),
                Ok(Err(_)) => return Err(self.failed()),
                Err(_) => {}
            }
        }
    }

    /// Whether there is something to write: an error when the file is finished, the upload failed or the call is cancelled.
    fn may_write(&self, buf: &[u8], cancel: &AtomicBool) -> io::Result<bool> {
        let refused = if self.finished {
            fail(io::ErrorKind::Other, "the file is finished")
        } else if buf.is_empty() {
            return Ok(false);
        } else if lock(&self.failure).is_some() {
            self.failed()
        } else if cancel.load(Ordering::Acquire) {
            cancelled()
        } else {
            return Ok(true);
        };

        Err(refused)
    }

    /// The reply, once it says a file as large as what was sent.
    fn whole(&self, reply: Reply) -> io::Result<Reply> {
        if reply.meta.kind != RemoteKind::File || reply.meta.size != self.bytes {
            return Err(unexpected());
        }

        Ok(reply)
    }
}

impl RemoteWriter for DeviceWriter {
    fn write(&mut self, buf: &[u8], cancel: &AtomicBool) -> io::Result<()> {
        if !self.may_write(buf, cancel)? {
            return Ok(());
        }

        self.hasher.update(buf);
        self.bytes += buf.len() as u64;

        let mut rest = buf;
        while !rest.is_empty() {
            let (head, tail) = rest.split_at((MAX_DATA - self.chunk.len()).min(rest.len()));

            self.chunk.extend_from_slice(head);
            rest = tail;

            if self.chunk.len() == MAX_DATA {
                self.send_chunk(cancel)?;
            }
        }

        Ok(())
    }

    fn finish(&mut self, end: &WriteEnd, cancel: &AtomicBool) -> Finished {
        match self.end_file(end, cancel) {
            Ok(reply) => Finished {
                meta: Ok(reply.meta),
                meta_set: if reply.meta_set { Ok(()) } else { Err(meta_not_set()) },
                synced: reply.synced,
            },
            Err(error) => Finished {
                meta: Err(io::Error::new(error.kind(), error.to_string())),
                meta_set: Err(error),
                synced: false,
            },
        }
    }
}

impl Drop for DeviceWriter {
    fn drop(&mut self) {
        // The task drops its half of the stream, which is reset unless the file was finished: the device removes the file.
        self.pump.abort();
    }
}
