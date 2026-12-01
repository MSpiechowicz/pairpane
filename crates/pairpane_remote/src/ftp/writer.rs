//! A file of an FTP server opened for writing: [`RemoteWriter`] over one `STOR` transfer.
//!
//! The writer holds a connection of the site for the whole transfer, as a reader does: FTP has no other way to store a file
//! in order. The bytes are written to a data socket that does not block (see [`poll`]); each write of at most [`CHUNK`] bytes
//! is watched on the clock (see [`watch`](super::watch)) as a read is, and a server that stops reading ends the write with a
//! timeout after the request limit without progress. The first failure is kept, and every later call returns it.
//!
//! The file is whole when the server says so, and only then: [`finish`](RemoteWriter::finish) ends the data connection in
//! order (see [`close`](super::close)), and takes the server's reply (`226` or `250`, a missing reply is a failure; the reader
//! may take a file whose reply was lost for a whole one, an upload may not). Then the server is asked what it holds, and the
//! size must be the number of bytes that were sent: a server that took fewer (a stream cut on the way, a full disk that was
//! not reported) is a failed file. Over TLS the closing message of the data is sent by the client, and the size is asked on
//! the control connection, which is encrypted as well; a server that lies about the size is only found by the read-back of
//! an upload that verifies. Only then are the mode and the time set (see [`attrs`](super::attrs)); a part that was not
//! applied is in [`Finished::meta_set`], and nothing is ever flushed to the disk ([`Finished::synced`] is `false`).
//! A file that was asked to be private and was left readable (the server did not take the mode) is the caller's to refuse:
//! [`RemoteFs::creates_private`](pairpane_core::vfs::RemoteFs::creates_private) is `false` here, and `meta.mode` says what the
//! server holds.
//!
//! A write that fails because the server closed the data connection (reset, broken pipe) reads the server's reply on the
//! control connection for [`REPLY_WAIT`], which may say why (`452`, `552`: no room); a server that says nothing is a lost
//! connection.
//!
//! A writer that is dropped before it was finished whole, or whose finish gave no `meta`, ends the transfer if it is on its
//! way (the control connection is cut first, so that nothing waits for the server's reply) and removes the file in the
//! background on a new connection (see [`remove_later`]).

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pairpane_core::vfs::{Finished, RemoteMeta, RemotePath, RemoteWriter, WriteEnd};

use super::attrs;
use super::change::remove_later;
use super::close::{self, Sink};
use super::conn::Transfer;
use super::error::from_io;
use super::lease::Leased;
use super::poll;
use super::site::FtpSite;
use crate::error::{cancelled, closed, fail, timed_out};
use crate::sftp_write::Kept;

/// The most bytes one watched write carries: a write that is given more is made in parts, each with the request limit.
const CHUNK: usize = 32 * 1024;

/// How long a failed write waits for the server to say why it closed the data connection.
const REPLY_WAIT: Duration = Duration::from_secs(1);

/// An open file; dropping it before it was finished whole removes the file.
pub(super) struct FtpWriter {
    site: Arc<FtpSite>,
    /// Held until the transfer is over: the connection is not used for anything else meanwhile.
    lease: Option<Leased>,
    transfer: Option<Transfer>,
    path: RemotePath,
    /// How long a write may wait for the server to take bytes (see [`poll`]).
    wait: Duration,
    /// How many bytes the server has been given, to compare with the size it says it holds.
    sent: u64,
    /// The first failure, for the calls that come after it.
    failed: Option<Kept>,
    /// The finish gave a `meta`: the file stays where it is.
    kept: bool,
}

/// What a call after the end says.
fn finished() -> io::Error {
    fail(io::ErrorKind::Other, "the file was finished already")
}

impl FtpWriter {
    pub(super) fn new(mut lease: Leased, transfer: Transfer, path: RemotePath) -> Self {
        Self {
            site: Arc::clone(lease.site()),
            wait: lease.conn().request(),
            lease: Some(lease),
            transfer: Some(transfer),
            path,
            sent: 0,
            failed: None,
            kept: false,
        }
    }

    /// The write or the end failed with `error` of the data connection (a stop, a limit, the socket, the TLS): the
    /// connection is closed, and later calls fail the same way.
    fn broke(&mut self, cause: io::Error) -> io::Error {
        let error = if cause.kind() == io::ErrorKind::Interrupted {
            cancelled()
        } else {
            self.said(&cause).unwrap_or_else(|| from_io(&cause))
        };
        let error = match self.lease.as_mut() {
            Some(lease) => lease.data_failed(error),
            None => error,
        };

        self.abandon();
        self.failed.get_or_insert_with(|| Kept::of(&error));

        error
    }

    /// What the server says of why it closed the data connection that `cause` (a reset, a broken pipe) found closed: its last
    /// reply, waited for [`REPLY_WAIT`] at the most. `None` for any other failure, and for no reply.
    fn said(&mut self, cause: &io::Error) -> Option<io::Error> {
        if !matches!(
            cause.kind(),
            io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
        ) {
            return None;
        }

        let transfer = self.transfer.take()?;

        self.lease.as_mut()?.reply_after_loss(transfer, REPLY_WAIT)
    }

    fn abandon(&mut self) {
        if let (Some(transfer), Some(lease)) = (self.transfer.take(), self.lease.as_mut()) {
            lease.abandon(transfer);
        }
    }

    /// Writes `buf` in parts, each watched (see the module's words).
    fn send(&mut self, buf: &[u8], cancel: &AtomicBool) -> io::Result<()> {
        let (Some(lease), Some(transfer)) = (self.lease.as_mut(), self.transfer.as_mut()) else {
            return Err(finished());
        };

        for part in buf.chunks(CHUNK) {
            let watch = lease.conn().watch(self.wait);
            let written = poll::write_all(&mut Sink::of(transfer), part, cancel, self.wait);

            if watch.end() {
                return Err(timed_out());
            }

            written?;
            self.sent += part.len() as u64;
        }

        Ok(())
    }

    /// Whether the writer may go on: not after a failure, not when the site is closed, not after the end, and not when the
    /// user asked to stop.
    fn check(&mut self, cancel: &AtomicBool) -> io::Result<()> {
        if let Some(kept) = &self.failed {
            return Err(kept.error());
        }

        if self.site.is_closed() {
            return Err(self.broke(closed()));
        }

        if self.transfer.is_none() {
            return Err(finished());
        }

        if cancel.load(Ordering::Relaxed) {
            return Err(self.broke(cancelled()));
        }

        Ok(())
    }

    /// The end of the file, as far as it can fail: the data ended in order, the server's reply, what the server holds, the
    /// mode and the time.
    fn conclude(&mut self, end: &WriteEnd, cancel: &AtomicBool) -> io::Result<(RemoteMeta, io::Result<()>)> {
        self.check(cancel)?;

        if let (Some(lease), Some(transfer)) = (self.lease.as_mut(), self.transfer.as_mut()) {
            close::end(lease, transfer, cancel).map_err(|error| self.broke(error))?;
        }

        let (Some(lease), Some(transfer)) = (self.lease.as_mut(), self.transfer.take()) else {
            return Err(finished());
        };

        lease.finish(transfer)?;

        // The file is there now, whole or not: what the looks were told of its folder is not so any more.
        lease.site().lookups.forget();

        let mut meta = attrs::written(lease, &self.path)?;

        if meta.size != self.sent {
            return Err(fail(
                io::ErrorKind::InvalidData,
                "the file on the server is not as large as what was sent",
            ));
        }

        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }

        let set = attrs::apply(lease, &self.path, &mut meta, end);

        Ok((meta, set))
    }
}

impl RemoteWriter for FtpWriter {
    fn write(&mut self, buf: &[u8], cancel: &AtomicBool) -> io::Result<()> {
        if buf.is_empty() {
            return Ok(());
        }

        self.check(cancel)?;

        self.send(buf, cancel).map_err(|error| self.broke(error))
    }

    fn finish(&mut self, end: &WriteEnd, cancel: &AtomicBool) -> Finished {
        let concluded = self.conclude(end, cancel);

        // The connection goes back to the site whatever came of it.
        self.lease = None;

        match concluded {
            Ok((meta, meta_set)) => {
                self.kept = true;

                Finished {
                    meta: Ok(meta),
                    meta_set,
                    synced: false,
                }
            }
            Err(error) => Finished {
                meta: Err(error),
                meta_set: Ok(()),
                synced: false,
            },
        }
    }
}

impl Drop for FtpWriter {
    fn drop(&mut self) {
        self.abandon();

        if !self.kept {
            remove_later(&self.site, self.path.clone());
        }
    }
}
