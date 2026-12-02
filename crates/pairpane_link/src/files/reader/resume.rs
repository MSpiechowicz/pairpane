//! A read that goes on after its connection was lost.
//!
//! A read is lost when the connection is lost, the stream is reset, the answer ends inside a frame or nothing arrives
//! within the stall limit. Only a read that has given the caller a byte goes on: a device that gives its answer up
//! before the first byte (a disk that hangs) is not a connection that dropped, and the caller opens the file again.
//! Anything else ends the read as before: a file that arrived damaged, and what the device answers (`notFound`,
//! `permissionDenied`), and so does a site that was closed or a device that does not have this one paired. A device
//! that answers `busy` is tried again, as one that cannot be reached is.
//!
//! The frames of an answer come in order, so the failure is the last item: when it is taken, the caller has read every
//! byte that arrived, and the read goes on from the number of bytes the caller has read. A new `read` is sent for that
//! offset on the connection the site keeps (a new one when it is lost), every second until the window is over. The
//! window is the stall limit of the site, 30 seconds unless a test shortens it, counted from the loss; a byte that
//! arrives after the read went on starts it again. The attempts end earlier with the first error that is not a lost
//! connection, a device that cannot be reached or one that is busy for now. When the window is over the read fails as
//! it did when it lost the connection. A cancel ends the wait with `Interrupted` and leaves the read lost: the next
//! `read` goes on again, with the window counted from the first loss.
//!
//! What the caller has read is hashed for the answer it came in, and every answer ends with the hash of its own bytes:
//! the last answer is checked as a file that was read whole is. The answers that ended in a loss have no trailer, so
//! the bytes of the file before the offset are checked by the file itself: the read goes on only when the device opens
//! it with the same kind, size and modification time as when it was opened first, and else fails with `InvalidData` and
//! never joins two files. What is not seen is a file that was rewritten in place between the loss and the new `read`
//! with the same size and the same time; the bytes read before the loss are not hashed again.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pairpane_core::vfs::RemoteMeta;
use tokio::time::timeout;

use super::{DeviceReader, spawn_pump};
use crate::files::bridge::{TICK, call};
use crate::files::client_fs::open;
use crate::files::error::{cancelled, damaged, lost, timed_out, unreachable};

/// How long it is before the read is sent again.
const RETRY_EVERY: Duration = Duration::from_secs(1);

/// Whether `error` is a read losing its connection, which is gone on from, and not something the device or the caller did.
pub(super) fn is_lost(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::TimedOut
            | io::ErrorKind::UnexpectedEof
    )
}

/// Whether `error` says the device could not be reached (the site being closed has the same kind and another text), or
/// has no room for the call for now (a disk that is slow to answer, or as many connections of this computer as it
/// allows).
fn is_unreachable(error: &io::Error) -> bool {
    match error.kind() {
        io::ErrorKind::ResourceBusy => true,
        io::ErrorKind::NotConnected => error.to_string() == unreachable().to_string(),
        _ => false,
    }
}

/// Whether the file is the one that was opened first: the same kind, size and modification time.
fn is_same_file(opened: &RemoteMeta, now: &RemoteMeta) -> bool {
    (opened.kind, opened.size, opened.modified_ms) == (now.kind, now.size, now.modified_ms)
}

impl DeviceReader {
    /// Goes on from the bytes the caller has read, after the read was lost with `cause`. Gives `cause` when the window is
    /// over, and `Interrupted` as soon as `cancel` is set.
    pub(super) fn resume(&mut self, cancel: &AtomicBool, cause: io::Error) -> io::Result<()> {
        let window = self.inner.limits().stall;
        let since = *self.lost_since.get_or_insert_with(Instant::now);

        while since.elapsed() < window {
            match self.reopen(cancel, window.saturating_sub(since.elapsed())) {
                Ok(()) => return Ok(()),
                Err(error) if is_lost(&error) || is_unreachable(&error) => {}
                Err(error) => return Err(error),
            }

            pause(cancel, RETRY_EVERY.min(window.saturating_sub(since.elapsed())))?;
        }

        Err(cause)
    }

    /// Sends the read again from the first byte the caller has not read, within `within`, and takes the answer if it is for
    /// the file that was opened.
    fn reopen(&mut self, cancel: &AtomicBool, within: Duration) -> io::Result<()> {
        let (inner, path, offset) = (Arc::clone(&self.inner), self.path.clone(), self.bytes);

        let (recv, meta) = call(&self.handle, Some(cancel), async move {
            let attempt = inner.once(move |conn, limits| async move {
                // An answer that does not come is a connection that is not alive: the site is told so, and makes a new one.
                open(conn, path, offset, limits).await.map_err(|error| {
                    if error.kind() == io::ErrorKind::TimedOut {
                        lost()
                    } else {
                        error
                    }
                })
            });

            timeout(within, attempt).await.map_err(|_| timed_out())?
        })?;

        if !is_same_file(&self.opened, &meta.into()) {
            return Err(damaged());
        }

        self.pump.abort();
        (self.pump, self.items) = spawn_pump(&self.handle, recv, self.inner.limits().stall);
        self.current.clear();
        self.at = 0;
        self.hasher = blake3::Hasher::new();
        self.from = offset;

        Ok(())
    }
}

/// Waits for `wait`, looking at `cancel` every [`TICK`].
fn pause(cancel: &AtomicBool, wait: Duration) -> io::Result<()> {
    let until = Instant::now() + wait;

    while let Some(left) = until.checked_duration_since(Instant::now()) {
        if cancel.load(Ordering::Acquire) {
            return Err(cancelled());
        }

        std::thread::sleep(TICK.min(left));
    }

    Ok(())
}
