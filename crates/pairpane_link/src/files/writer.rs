//! A new file of a device, being written: the answer to a `create` request, kept open while the caller hands over the
//! bytes, which a task of the runtime sends in frames of [`MAX_DATA`] bytes while the caller goes on.
//!
//! The task keeps at most [`BUFFERED_FRAMES`] frames (1 MiB) ahead, so a caller that writes faster than the network takes
//! is held back. What the caller hands over is hashed here, and ends with the BLAKE3 and the number of bytes, which the
//! device checks against what it received. The device may stop the upload at any point (the disk is full, it may not write
//! here any more) and says so on the stream, which the task hears while it sends; the first failure is kept and every later
//! call returns it. A writer that is dropped before the file is finished resets the stream, and the device removes the
//! file; a connection that is lost has the same end.

use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{RecvStream, SendStream};
use pairpane_core::vfs::{Finished, RemoteKind, RemoteMeta, RemoteWriter, WriteEnd};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::bridge::TICK;
use super::client::{Active, Limits};
use super::error::{cancelled, closed, fail, lost, meta_not_set, timed_out, unexpected};
use super::frame::{self, DATA, Frame, HEADER, MAX_CONTROL, MAX_DATA, STREAM_ABORT, header};
use super::proto::{Message, UploadEnd, UploadMessage};
use crate::link::ctx::lock;

/// The frames the task may be ahead of the caller.
const BUFFERED_FRAMES: usize = 4;

/// How long the task waits to hear why the device stopped an upload, after a write to it failed.
const EXPLANATION_WAIT: Duration = Duration::from_millis(500);

/// What the caller hands to the task.
enum Command {
    Data(Vec<u8>),
    Finish(UploadEnd, oneshot::Sender<io::Result<Reply>>),
}

/// What the device says of the file when it is whole.
struct Reply {
    meta: RemoteMeta,
    meta_set: bool,
    synced: bool,
}

/// What the device said on the stream, if anything: a frame, or the end of its half.
type Said = io::Result<Option<Frame>>;

/// What the writer and the task share: the first failure of the task, kept so every later call says the same.
type Failure = Arc<Mutex<Option<(io::ErrorKind, String)>>>;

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
    /// Starts sending the file of an upload that was opened (its `created` answer is read) on the halves of its stream.
    pub(super) fn start(handle: &Handle, streams: (SendStream, RecvStream), limits: Limits, active: Active) -> Self {
        let (commands, taken) = mpsc::channel(BUFFERED_FRAMES);
        let failure = Failure::default();
        let pump = handle.spawn(pump(streams, taken, limits, Arc::clone(&failure)));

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

/// The sending half of the stream, reset when it is dropped before the upload ended.
struct Sending {
    stream: SendStream,
    ended: bool,
}

impl Drop for Sending {
    fn drop(&mut self) {
        if !self.ended {
            let _ = self.stream.reset(STREAM_ABORT);
        }
    }
}

/// Sends the frames the writer hands over, ending with the message that ends the file and what the device answers to it.
/// The first failure is kept for the writer.
async fn pump(streams: (SendStream, RecvStream), mut taken: mpsc::Receiver<Command>, limits: Limits, failure: Failure) {
    let (stream, mut recv) = streams;
    let mut send = Sending { stream, ended: false };

    if let Err(error) = sends(&mut send, &mut recv, &mut taken, limits).await {
        *lock(&failure) = Some((error.kind(), error.to_string()));
    }

    // Nothing more is wanted of the stream (when it ended whole this does nothing).
    let _ = recv.stop(STREAM_ABORT);
}

async fn sends(
    send: &mut Sending,
    recv: &mut RecvStream,
    taken: &mut mpsc::Receiver<Command>,
    limits: Limits,
) -> io::Result<()> {
    // The device says nothing until the upload ends, unless it stops it: what it says is heard whenever the task waits.
    let mut heard = pin!(frame::read_frame(recv, MAX_CONTROL));

    loop {
        let command = tokio::select! {
            biased;
            said = &mut heard => return Err(said_of(said)),
            command = taken.recv() => command,
        };

        match command {
            // The writer is gone.
            None => return Err(closed()),
            Some(Command::Data(bytes)) => {
                let mut whole = Vec::with_capacity(HEADER + bytes.len());
                whole.extend_from_slice(&header(DATA, bytes.len()));
                whole.extend_from_slice(&bytes);

                let sent = tokio::select! {
                    biased;
                    said = &mut heard => return Err(said_of(said)),
                    sent = timeout(limits.stall, frame::write_whole(&mut send.stream, &whole)) => sent,
                };

                match sent {
                    Ok(Ok(())) => {}
                    // The device stopped taking the bytes: it may have said why.
                    Ok(Err(error)) => return Err(explained(error, &mut heard).await),
                    Err(_) => return Err(timed_out()),
                }
            }
            Some(Command::Finish(end, reply)) => {
                let answer = finish_upload(send, &mut heard, end, limits).await;

                let kept = answer
                    .as_ref()
                    .err()
                    .map(|error| io::Error::new(error.kind(), error.to_string()));
                let _ = reply.send(answer);

                return kept.map_or(Ok(()), Err);
            }
        }
    }
}

/// Sends the message that ends the file and the end of the stream, and takes the answer.
async fn finish_upload(
    send: &mut Sending,
    heard: &mut (impl Future<Output = Said> + Unpin),
    end: UploadEnd,
    limits: Limits,
) -> io::Result<Reply> {
    let written = timeout(
        limits.stall,
        frame::write_json(&mut send.stream, &UploadMessage::Finish(end), MAX_CONTROL),
    )
    .await;
    match written {
        Ok(Ok(())) => {}
        Ok(Err(error)) => return Err(explained(error, heard).await),
        Err(_) => return Err(timed_out()),
    }

    send.stream.finish().map_err(|_| lost())?;
    send.ended = true;

    match timeout(limits.finish, heard).await {
        Ok(said) => reply_of(said),
        Err(_) => Err(timed_out()),
    }
}

/// What the device said while the file was being sent: it stops an upload by saying why, and anything else is not part of
/// the protocol.
fn said_of(said: Said) -> io::Error {
    match said {
        Ok(Some(Frame::Json(bytes))) => match serde_json::from_slice::<Message>(&bytes) {
            Ok(Message::Error(kind)) => kind.to_io(),
            _ => unexpected(),
        },
        Ok(Some(Frame::Data(_))) => unexpected(),
        Ok(None) => fail(io::ErrorKind::UnexpectedEof, "the answer ended early"),
        Err(error) => error,
    }
}

/// Why a write failed: what the device said of it, if it says so now, else the failure of the write.
async fn explained(error: io::Error, heard: &mut (impl Future<Output = Said> + Unpin)) -> io::Error {
    let Ok(said) = timeout(EXPLANATION_WAIT, heard).await else {
        return error;
    };

    match said {
        Ok(Some(Frame::Json(bytes))) => match serde_json::from_slice::<Message>(&bytes) {
            Ok(Message::Error(kind)) => kind.to_io(),
            _ => error,
        },
        _ => error,
    }
}

/// The answer to the end of the file.
fn reply_of(said: Said) -> io::Result<Reply> {
    let Some(Frame::Json(bytes)) = said? else {
        return Err(unexpected());
    };

    match serde_json::from_slice::<Message>(&bytes) {
        Ok(Message::Written { meta, meta_set, synced }) => Ok(Reply {
            meta: meta.into(),
            meta_set,
            synced,
        }),
        Ok(Message::Error(kind)) => Err(kind.to_io()),
        _ => Err(unexpected()),
    }
}
