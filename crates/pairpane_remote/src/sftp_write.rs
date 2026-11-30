//! A file of a server opened for writing: [`RemoteWriter`] over one SFTP handle.
//!
//! One SFTP write carries at most [`CHUNK`] bytes and costs a round trip, so a writer that waited for each reply would be
//! as fast as the latency allows. [`SftpWriter`] sends a chunk as soon as it is full and goes on: up to [`WINDOW`] writes
//! (512 KiB: 16 of 32 KiB) are in flight at once, and a caller that would send a seventeenth waits until the server has
//! answered one. The replies are taken in order by a task of the file ([`crate::sftp_task`]), which also ends the file
//! (the flush, the attributes, the close) and, when the writer is dropped before that, closes and removes it. The first
//! failure is kept, and every later call of the writer returns it.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use pairpane_core::vfs::{Finished, RemoteWriter, WriteEnd};
use russh_sftp::protocol::SftpHandle;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::error::{cancelled, closed, fail, from_sftp};
use crate::link::Link;
use crate::sftp_task::{Message, Task};
use crate::site::{OwnedLease, Site};

/// The most bytes one SFTP write carries: what servers (OpenSSH among them) take in one request.
const CHUNK: usize = 32 * 1024;

/// The most writes in flight at once.
const WINDOW: usize = 16;

/// How often a call that waits looks at its cancel flag.
const TICK: Duration = Duration::from_millis(20);

/// An error that is kept to be returned more than once (an `io::Error` is not `Clone`; ours have fixed messages).
pub(crate) struct Kept {
    kind: io::ErrorKind,
    message: String,
}

impl Kept {
    pub(crate) fn of(error: &io::Error) -> Self {
        Self {
            kind: error.kind(),
            message: error.to_string(),
        }
    }

    pub(crate) fn error(&self) -> io::Error {
        io::Error::new(self.kind, self.message.clone())
    }
}

/// What the writer and the task of its file share.
#[derive(Default)]
pub(crate) struct State {
    /// Writes sent whose answer has not been taken.
    in_flight: usize,
    /// The first failure of a write, or of the end of the file.
    failure: Option<Kept>,
    /// The task is over (it ended, or the runtime was shut down before it did): nothing is taken any more.
    gone: bool,
    /// The caller gave up on the end of the file (a cancel): the task does no more than close it.
    abandoned: bool,
    /// The task has decided to answer the end of the file to the caller, who then waits for it.
    answering: bool,
}

#[derive(Default)]
pub(crate) struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Waits until a write may be sent (and counts it), or until the writer must stop: the first failure, a cancel, a task
    /// that is gone.
    fn take_slot(&self, cancel: &AtomicBool) -> io::Result<()> {
        let mut state = self.lock();

        loop {
            if let Some(failure) = &state.failure {
                return Err(failure.error());
            }

            if state.gone {
                return Err(closed());
            }

            if cancel.load(Ordering::Acquire) {
                return Err(cancelled());
            }

            if state.in_flight < WINDOW {
                state.in_flight += 1;

                return Ok(());
            }

            state = self
                .changed
                .wait_timeout(state, TICK)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    /// The answer to a write was taken, or the write was not sent after all.
    pub(crate) fn release_slot(&self) {
        let mut state = self.lock();

        state.in_flight = state.in_flight.saturating_sub(1);
        self.changed.notify_all();
    }

    /// Keeps `error` unless an earlier one is.
    pub(crate) fn fail(&self, error: &io::Error) {
        let mut state = self.lock();

        state.failure.get_or_insert_with(|| Kept::of(error));
        self.changed.notify_all();
    }

    pub(crate) fn failure(&self) -> Option<io::Error> {
        self.lock().failure.as_ref().map(Kept::error)
    }

    pub(crate) fn abandoned(&self) -> bool {
        self.lock().abandoned
    }

    pub(crate) fn end(&self) {
        self.lock().gone = true;
        self.changed.notify_all();
    }

    /// The task is about to answer the end of the file: `true` unless the caller gave up on it already.
    pub(crate) fn answer(&self) -> bool {
        let mut state = self.lock();

        if state.abandoned {
            return false;
        }

        state.answering = true;

        true
    }

    /// The caller gives up on the end of the file: `false` when the task is answering it already.
    fn abandon(&self) -> bool {
        let mut state = self.lock();

        if state.answering {
            return false;
        }

        state.abandoned = true;

        true
    }
}

/// An open file; dropping it before it is finished closes and removes it, in the background.
pub(crate) struct SftpWriter {
    link: Arc<Link>,
    site: Arc<Site>,
    handle: SftpHandle,
    shared: Arc<Shared>,
    messages: UnboundedSender<Message>,
    /// The bytes given and not yet sent: less than [`CHUNK`].
    chunk: Vec<u8>,
    /// Where in the file the next chunk goes.
    offset: u64,
    finished: bool,
}

impl SftpWriter {
    /// Starts the task of the file `path`, opened as `handle`; it keeps `lease` until the file is closed and, when it is not
    /// to stay, removed.
    pub(crate) fn start(link: Arc<Link>, site: Arc<Site>, handle: SftpHandle, path: String, lease: OwnedLease) -> Self {
        let shared = Arc::new(Shared::default());
        let (messages, inbox) = unbounded_channel();
        let task = Task::new(
            Arc::clone(&link),
            handle.clone(),
            path,
            site.config.timeouts.request,
            Arc::clone(&shared),
            lease,
        );

        site.runtime.spawn(task.run(inbox));

        Self {
            link,
            site,
            handle,
            shared,
            messages,
            chunk: Vec::with_capacity(CHUNK),
            offset: 0,
            finished: false,
        }
    }

    /// Sends `data` (at most [`CHUNK`] bytes) as the next write; waits while [`WINDOW`] writes are in flight.
    fn send(&mut self, data: &[u8], cancel: &AtomicBool) -> io::Result<()> {
        self.shared.take_slot(cancel)?;

        let sent = Instant::now();
        let pending = match self.link.sftp.write_nowait(self.handle.as_bytes(), self.offset, data) {
            Ok(pending) => pending,
            Err(error) => {
                self.shared.release_slot();

                return Err(from_sftp(error));
            }
        };

        self.offset += data.len() as u64;

        if self.messages.send(Message::Written(pending, sent, data.len())).is_err() {
            self.shared.release_slot();

            return Err(closed());
        }

        Ok(())
    }

    /// Sends what is held back, as a short write.
    fn send_rest(&mut self, cancel: &AtomicBool) -> io::Result<()> {
        if self.chunk.is_empty() {
            return Ok(());
        }

        let rest = std::mem::take(&mut self.chunk);

        self.send(&rest, cancel)
    }

    fn put(&mut self, buf: &[u8], cancel: &AtomicBool) -> io::Result<()> {
        let mut rest = buf;

        while !rest.is_empty() {
            // A whole chunk that nothing is held back before goes out from the caller's buffer.
            if self.chunk.is_empty() && rest.len() >= CHUNK {
                let (head, tail) = rest.split_at(CHUNK);

                self.send(head, cancel)?;
                rest = tail;

                continue;
            }

            let (head, tail) = rest.split_at((CHUNK - self.chunk.len()).min(rest.len()));

            self.chunk.extend_from_slice(head);
            rest = tail;

            if self.chunk.len() == CHUNK {
                self.send_rest(cancel)?;
                self.chunk.reserve(CHUNK);
            }
        }

        Ok(())
    }

    /// A connection that was lost is forgotten, so that the next call on the site opens a new one.
    fn forget_if_lost(&self, error: &io::Error) {
        if error.kind() == io::ErrorKind::ConnectionAborted {
            self.site.forget(&self.link);
        }
    }

    fn failed(&self, error: io::Error) -> io::Error {
        self.forget_if_lost(&error);

        error
    }

    /// What `finish` returns when the file did not end well.
    fn unfinished(&self, error: io::Error) -> Finished {
        let error = self.failed(error);

        Finished {
            meta: Err(Kept::of(&error).error()),
            meta_set: Err(error),
            synced: false,
        }
    }
}

impl RemoteWriter for SftpWriter {
    fn write(&mut self, buf: &[u8], cancel: &AtomicBool) -> io::Result<()> {
        if self.finished {
            return Err(fail(io::ErrorKind::Other, "the file is finished"));
        }

        if buf.is_empty() {
            return Ok(());
        }

        if let Some(error) = self.shared.failure() {
            return Err(self.failed(error));
        }

        if cancel.load(Ordering::Acquire) {
            return Err(cancelled());
        }

        self.put(buf, cancel).map_err(|error| self.failed(error))
    }

    fn finish(&mut self, end: &WriteEnd, cancel: &AtomicBool) -> Finished {
        if self.finished {
            return self.unfinished(fail(io::ErrorKind::Other, "the file is finished"));
        }

        self.finished = true;

        if cancel.load(Ordering::Acquire) {
            return self.unfinished(cancelled());
        }

        if let Err(error) = self.send_rest(cancel) {
            return self.unfinished(error);
        }

        let (reply, answer) = mpsc::channel();

        if self.messages.send(Message::Finish(*end, reply)).is_err() {
            return self.unfinished(closed());
        }

        loop {
            match answer.recv_timeout(TICK) {
                Ok(finished) => {
                    if let Err(error) = &finished.meta {
                        self.forget_if_lost(error);
                    }

                    return finished;
                }
                Err(RecvTimeoutError::Disconnected) => return self.unfinished(closed()),
                Err(RecvTimeoutError::Timeout) if cancel.load(Ordering::Acquire) => {
                    // The file is closed whatever happens; a task that has decided to answer is waited for, one that has not
                    // is told to do no more than close it.
                    if self.shared.abandon() {
                        return self.unfinished(cancelled());
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}
