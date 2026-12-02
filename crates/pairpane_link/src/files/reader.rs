//! A file of a device opened for reading: the answer to a `read` request, taken by a task that fills a small buffer while
//! the caller reads from it on its own thread.
//!
//! The task keeps at most [`BUFFERED_FRAMES`] frames (1 MiB) ahead, so a caller that reads slowly holds back the other
//! device. A read that is cancelled has taken nothing from the buffer. What the caller has read is hashed here, and the
//! read that would return the end of the file checks it against the BLAKE3 the device sent after the last byte: a file
//! that arrived changed is `InvalidData` and never a clean end.
//!
//! A read that loses its connection half way (the connection is lost, the stream is reset, or nothing arrives within
//! the stall limit) goes on from where it was: see [`resume`]. A cancel that ends the wait for the device leaves the
//! read as it was, lost, and the next read goes on from the same place.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use iroh::endpoint::RecvStream;
use pairpane_core::vfs::{RemoteMeta, RemoteReader};
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::bridge::TICK;
use super::client::{Active, Inner, next};
use super::error::{cancelled, damaged, lost, unexpected};
use super::frame::{MAX_CONTROL, STREAM_ABORT};
use super::proto::{Message, Trailer};

mod resume;

/// The frames the task may be ahead of the caller.
const BUFFERED_FRAMES: usize = 4;

/// What the task hands over.
enum Item {
    Data(Vec<u8>),
    Done(Trailer),
    Failed(io::Error),
}

/// The reader of one file.
pub(super) struct DeviceReader {
    handle: Handle,
    inner: Arc<Inner>,
    path: String,
    items: mpsc::Receiver<Item>,
    pump: JoinHandle<()>,
    /// The frame being read from, and how much of it is read.
    current: Vec<u8>,
    at: usize,
    /// The hash of what was read of the current answer, which is what the device hashes in its trailer.
    hasher: blake3::Hasher,
    /// How many bytes of the file the caller has read, and where in the file the current answer starts.
    bytes: u64,
    from: u64,
    /// What the file was when it was opened, which a read that goes on after a lost connection must find again.
    opened: RemoteMeta,
    /// What the file is as far as is known: what it was when opened, then what the device says it is at the end.
    meta: RemoteMeta,
    /// Since when the connection is lost, while no byte has come after it (see [`resume`]).
    lost_since: Option<Instant>,
    /// Why the answer was lost, while the read has not gone on from it: a cancel that ended the wait for the device
    /// leaves the read as it was, and the next `read` goes on from the same place.
    lost: Option<io::Error>,
    ended: bool,
    /// What the read failed with, kept so every later read says the same.
    failure: Option<(io::ErrorKind, String)>,
    _active: Active,
}

impl DeviceReader {
    /// Starts taking the answer of an opened read of `path` from `recv`; `meta` is what the file was when it was opened.
    pub(super) fn start(inner: &Arc<Inner>, path: String, recv: RecvStream, meta: RemoteMeta, active: Active) -> Self {
        let handle = inner.handle.clone();
        let (pump, items) = spawn_pump(&handle, recv, inner.limits().stall);

        Self {
            handle,
            inner: Arc::clone(inner),
            path,
            items,
            pump,
            current: Vec::new(),
            at: 0,
            hasher: blake3::Hasher::new(),
            bytes: 0,
            from: 0,
            opened: meta,
            meta,
            lost_since: None,
            lost: None,
            ended: false,
            failure: None,
            _active: active,
        }
    }

    /// The next item, waiting in steps of [`TICK`] so a cancel is seen. An item is taken from the channel only when it is
    /// returned, so a read that is cancelled loses nothing.
    fn next_item(&mut self, cancel: &AtomicBool) -> io::Result<Item> {
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(cancelled());
            }

            match self.handle.block_on(async { timeout(TICK, self.items.recv()).await }) {
                Ok(Some(item)) => return Ok(item),
                Ok(None) => return Err(lost()),
                Err(_) => {}
            }
        }
    }

    /// The end of the file, once the hash of what was read of the answer is that of what the device sent.
    fn finish(&mut self, trailer: &Trailer) -> io::Result<()> {
        let hash = std::mem::take(&mut self.hasher).finalize().to_hex();
        if trailer.bytes != self.bytes - self.from || trailer.blake3 != hash.as_str() {
            return Err(damaged());
        }

        self.meta = trailer.meta.into();
        self.ended = true;

        Ok(())
    }

    fn fail(&mut self, error: io::Error) -> io::Error {
        self.failure = Some((error.kind(), error.to_string()));

        error
    }

    /// What to do with an answer that failed: go on from where it was when the connection was lost, and else fail. A cancel
    /// is not a failure of the read. A read that has given no byte yet is not gone on with: a device that gives an answer up
    /// before its first byte (a disk that hangs) is not a connection that dropped, and the caller opens the file again.
    fn recover(&mut self, error: io::Error, cancel: &AtomicBool) -> io::Result<()> {
        if self.bytes == 0 || !resume::is_lost(&error) {
            return Err(self.fail(error));
        }

        let cause = io::Error::new(error.kind(), error.to_string());

        match self.resume(cancel, error) {
            Ok(()) => Ok(()),
            // The read is not over: it is still the one that lost its connection, and goes on when it is asked to.
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                self.lost = Some(cause);

                Err(error)
            }
            Err(error) => Err(self.fail(error)),
        }
    }
}

impl RemoteReader for DeviceReader {
    fn read(&mut self, buf: &mut [u8], cancel: &AtomicBool) -> io::Result<usize> {
        if let Some((kind, text)) = &self.failure {
            return Err(io::Error::new(*kind, text.clone()));
        }
        if buf.is_empty() {
            return Ok(0);
        }

        loop {
            if self.at < self.current.len() {
                let count = buf.len().min(self.current.len() - self.at);
                buf[..count].copy_from_slice(&self.current[self.at..self.at + count]);
                self.hasher.update(&buf[..count]);
                self.at += count;
                self.bytes += count as u64;

                return Ok(count);
            }
            if self.ended {
                return Ok(0);
            }
            if let Some(cause) = self.lost.take() {
                self.recover(cause, cancel)?;
                continue;
            }

            match self.next_item(cancel)? {
                Item::Data(frame) => {
                    self.lost_since = None;
                    (self.current, self.at) = (frame, 0);
                }
                Item::Done(trailer) => {
                    return match self.finish(&trailer) {
                        Ok(()) => Ok(0),
                        Err(error) => Err(self.fail(error)),
                    };
                }
                Item::Failed(error) => self.recover(error, cancel)?,
            }
        }
    }

    fn meta(&mut self) -> io::Result<RemoteMeta> {
        Ok(self.meta)
    }
}

impl Drop for DeviceReader {
    fn drop(&mut self) {
        // The task drops the stream, which tells the other device to stop sending.
        self.pump.abort();
    }
}

/// Starts the task that takes the frames of an answer from `recv`, and the channel it passes them on in.
fn spawn_pump(handle: &Handle, recv: RecvStream, stall: Duration) -> (JoinHandle<()>, mpsc::Receiver<Item>) {
    let (send, items) = mpsc::channel(BUFFERED_FRAMES);

    (handle.spawn(pump(recv, send, stall)), items)
}

/// Takes the frames of the answer and passes them on, ending with the trailer or with what went wrong. It stops when the
/// reader is gone.
async fn pump(mut recv: RecvStream, send: mpsc::Sender<Item>, stall: Duration) {
    let last = loop {
        match next(&mut recv, MAX_CONTROL, stall).await {
            Ok(super::client::Got::Data(frame)) => {
                if send.send(Item::Data(frame)).await.is_err() {
                    break None;
                }
            }
            Ok(super::client::Got::Message(Message::End(Some(trailer)))) => break Some(Item::Done(trailer)),
            Ok(super::client::Got::Message(_)) => break Some(Item::Failed(unexpected())),
            Err(error) => break Some(Item::Failed(error)),
        }
    };

    if let Some(last) = last {
        let _ = send.send(last).await;
    }

    // Nothing more is wanted of the stream (when it ended whole this does nothing).
    let _ = recv.stop(STREAM_ABORT);
}
