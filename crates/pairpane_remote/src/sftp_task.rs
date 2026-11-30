//! The task of a file being written (see [`SftpWriter`](crate::sftp_write::SftpWriter)): it takes the answers to the
//! writes in order, ends the file when the writer says so, and closes, and removes, a file whose writer is dropped
//! before that. It runs on the runtime of the site, keeps the connection from closing for being idle until it is over,
//! and every step of it ends by itself: each answer has the request limit from the time its write was sent, and each
//! other request has the limit from its own start (the flush to the server's disk, which takes longer the more it has to
//! write, has the time `sync_limit` gives for the bytes written).

use std::future::Future;
use std::io;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use pairpane_core::vfs::{Finished, RemoteMeta, WriteEnd};
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::rawsession::PendingWrite;
use russh_sftp::protocol::{FileAttributes, SftpHandle};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::error::{cancelled, from_sftp};
use crate::link::Link;
use crate::runtime::limited;
use crate::sftp::meta_of;
use crate::sftp_write::{Kept, Shared};
use crate::site::OwnedLease;

/// The permission bits a file is given.
const MODE_BITS: u32 = 0o777;

/// The speed a server's disk is taken to flush at, at the least, in bytes a second.
const SYNC_RATE: u64 = 20 * 1024 * 1024;

/// The longest a flush is waited for, however large the file.
const SYNC_MOST: Duration = Duration::from_secs(30 * 60);

/// How long the flush of a file of `bytes` bytes is waited for: the request limit `base`, or, for a file that a disk would
/// take longer than that to flush at [`SYNC_RATE`], the time that takes, to [`SYNC_MOST`].
pub(crate) fn sync_limit(base: Duration, bytes: u64) -> Duration {
    Duration::from_secs(bytes / SYNC_RATE).min(SYNC_MOST).max(base)
}

/// What the writer tells its task.
pub(crate) enum Message {
    /// A write of that many bytes was sent at that time; its answer is to be taken.
    Written(PendingWrite, Instant, usize),
    /// All is written: end the file as `WriteEnd` says, and give the answer on the channel.
    Finish(WriteEnd, Sender<Finished>),
}

/// Tells the writer that its task is over, however it ended (a runtime that is shut down drops it without ending it).
struct Over(Arc<Shared>);

impl Drop for Over {
    fn drop(&mut self) {
        self.0.end();
    }
}

pub(crate) struct Task {
    link: Arc<Link>,
    handle: SftpHandle,
    path: String,
    limit: Duration,
    shared: Arc<Shared>,
    /// Held until the file is closed (and removed, when it is not to stay).
    _lease: OwnedLease,
    _over: Over,
}

/// What a file that was ended well says.
struct Sealed {
    meta: RemoteMeta,
    meta_set: io::Result<()>,
    synced: bool,
}

impl Task {
    pub(crate) fn new(
        link: Arc<Link>,
        handle: SftpHandle,
        path: String,
        limit: Duration,
        shared: Arc<Shared>,
        lease: OwnedLease,
    ) -> Self {
        Self {
            link,
            handle,
            path,
            limit,
            _over: Over(Arc::clone(&shared)),
            shared,
            _lease: lease,
        }
    }

    pub(crate) async fn run(self, mut inbox: UnboundedReceiver<Message>) {
        let mut ended = false;
        let mut kept = false;
        let mut written = 0_u64;

        while let Some(message) = inbox.recv().await {
            match message {
                Message::Written(pending, sent, bytes) => {
                    written += bytes as u64;
                    self.acknowledge(pending, sent).await;
                }
                Message::Finish(end, reply) => {
                    let finished = self.finish(&end, written).await;
                    let wanted = self.shared.answer();

                    ended = true;
                    kept = wanted && finished.meta.is_ok();

                    if wanted {
                        // A writer that is gone has nothing to be told.
                        let _ = reply.send(finished);
                    }

                    break;
                }
            }
        }

        // The writer was dropped before the end: every answer has been taken, and the file is still open.
        if !ended {
            let _ = self.close().await;
        }

        if kept {
            return;
        }

        // A file that did not end well is removed once its writer is dropped (it may be told so by its caller first).
        while inbox.recv().await.is_some() {}

        let _ = self.call(self.link.sftp.remove(self.path.clone())).await;
    }

    /// Takes the answer to a write that was sent at `sent`.
    async fn acknowledge(&self, pending: PendingWrite, sent: Instant) {
        let left = self.limit.saturating_sub(sent.elapsed());
        let answer = limited(left, async { pending.await.map(|_| ()).map_err(from_sftp) }).await;

        if let Err(error) = answer {
            self.shared.fail(&error);
        }

        self.shared.release_slot();
    }

    /// Ends the file; it is closed whatever happens.
    async fn finish(&self, end: &WriteEnd, written: u64) -> Finished {
        let sealed = match self.shared.failure() {
            Some(error) => Err(error),
            None => self.seal(end, written).await,
        };
        let closed = self.close().await;

        match sealed {
            Ok(sealed) => Finished {
                meta: closed.map(|()| sealed.meta),
                meta_set: sealed.meta_set,
                synced: sealed.synced,
            },
            Err(error) => Finished {
                meta: Err(Kept::of(&error).error()),
                meta_set: Err(error),
                synced: false,
            },
        }
    }

    /// The attributes, the flush where it is asked for and the server can, and what the server says of the file.
    async fn seal(&self, end: &WriteEnd, written: u64) -> io::Result<Sealed> {
        let sftp = &self.link.sftp;
        let handle = &self.handle;
        let attrs = FileAttributes {
            permissions: Some(end.mode & MODE_BITS),
            atime: end.modified_s,
            mtime: end.modified_s,
            ..FileAttributes::default()
        };

        self.live()?;

        let meta_set = self.call(sftp.fsetstat(handle.clone(), attrs)).await.map(|_| ());
        let synced = end.sync && self.link.extensions.fsync;

        if synced {
            self.live()?;
            self.call_within(sync_limit(self.limit, written), sftp.fsync(handle.clone()))
                .await?;
        }

        self.live()?;

        let attributes = self.call(sftp.fstat(handle.clone())).await?;

        Ok(Sealed {
            meta: meta_of(&attributes.attrs),
            meta_set,
            synced,
        })
    }

    /// The caller gave up on the end of the file: no step after the writes is made but the close.
    fn live(&self) -> io::Result<()> {
        if self.shared.abandoned() {
            return Err(cancelled());
        }

        Ok(())
    }

    async fn close(&self) -> io::Result<()> {
        self.call(self.link.sftp.close(self.handle.clone())).await.map(|_| ())
    }

    /// One request, with the request limit.
    async fn call<T>(&self, request: impl Future<Output = Result<T, SftpError>>) -> io::Result<T> {
        self.call_within(self.limit, request).await
    }

    /// One request, with the limit `limit`.
    async fn call_within<T>(
        &self,
        limit: Duration,
        request: impl Future<Output = Result<T, SftpError>>,
    ) -> io::Result<T> {
        limited(limit, async { request.await.map_err(from_sftp) }).await
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    const BASE: Duration = Duration::from_secs(30);

    #[test]
    fn a_small_file_is_flushed_within_the_request_limit() {
        assert_eq!(sync_limit(BASE, 0), BASE);
        assert_eq!(sync_limit(BASE, 600 * 1024 * 1024), BASE, "30 s at 20 MiB/s is 600 MiB");
    }

    #[test]
    fn a_large_file_is_given_the_time_its_size_needs_at_twenty_mebibytes_a_second() {
        let gibibyte = 1024 * 1024 * 1024;

        assert_eq!(sync_limit(BASE, gibibyte), Duration::from_secs(51));
        assert_eq!(sync_limit(BASE, 10 * gibibyte), Duration::from_secs(512));
    }

    #[test]
    fn the_wait_has_an_end_however_large_the_file() {
        assert_eq!(sync_limit(BASE, u64::MAX), SYNC_MOST);
        assert_eq!(
            sync_limit(Duration::from_secs(5), 0),
            Duration::from_secs(5),
            "never below the base"
        );
    }
}
