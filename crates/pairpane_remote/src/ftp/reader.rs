//! A file of an FTP server opened for reading: [`RemoteReader`] over one `RETR` transfer.
//!
//! The reader holds a connection of the site for the whole transfer: FTP has no other way to read a file in order, and the
//! connection is busy until the server says (`226`) that it was sent. A transfer that is left unfinished (the reader is
//! dropped before the end, or a read failed) closes the connection: the control connection is cut first, so that nothing
//! waits for the server to finish sending, and a new connection is opened for the next call.
//!
//! FTP has no `fstat`: [`RemoteReader::meta`] gives what the server said when the file was opened. The file is only opened
//! once (a lost connection fails the item), and not repeated: what was read before is not read again.
//!
//! What says that a file was whole is the server's `226` (or `250`) after the data, and the exact size, which the core checks
//! of what it was given. The control connection is silent for the whole transfer, so a NAT, a firewall or the server's own
//! idle limit may have dropped it by the time the data has been sent, and the `226` is lost with it. A file whose data ended
//! after exactly the size the server announced, and whose last reply cannot be had because the control connection is lost or
//! timed out, is taken as whole (and the connection is closed): the bytes are all there, and a stream cut short would not add
//! up to the size. Any reply of the server that says the transfer failed (`426`, `451`, `550`, ...) still fails the file, as
//! does a size that is not the announced one with no reply to go by.
//!
//! How the data ended counts when it is encrypted (FTPS): that rule holds only for a stream that ended with the closing
//! message of TLS (`close_notify`). A stream that ends without it (the socket was closed, which many servers do) is also
//! what someone on the way makes of a file that has grown since its size was announced: they cut the stream after a whole
//! number of records that add up to the old size, and drop the control connection, and nothing says that the file ended
//! there. With a reply (`226`) the server says it was sent whole, and that is believed; with no reply such a file fails. A
//! plain FTP stream has no integrity to lose, and keeps the rule as it was (see [`is_whole_without_reply`]). Listings rest
//! on the server's reply alone (see [`listing`](super::listing)).

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pairpane_core::vfs::{RemoteKind, RemoteMeta, RemotePath, RemoteReader};

use super::conn::Transfer;
use super::error::from_io;
use super::fs::FtpFs;
use super::lease::Leased;
use super::look::{by_listing, follow, gone, look, mdtm, wire};
use super::poll;
use crate::error::{cancelled, closed, fail};

/// Opens `path`: what the server says of it, then `RETR`.
pub(super) fn open(fs: &FtpFs, path: &RemotePath) -> io::Result<Box<dyn RemoteReader>> {
    let (mut lease, (transfer, meta)) = fs.run_leased(|lease| start(lease, path))?;
    let secure = lease.conn().secure;
    let wait = lease.conn().request();

    Ok(Box::new(FtpReader {
        lease: Some(lease),
        transfer: Some(transfer),
        meta,
        secure,
        wait,
        received: 0,
        failed: None,
    }))
}

/// The facts of the file, which are not the ones of a link but of what it leads to, and the transfer that sends it.
fn start(lease: &mut Leased, path: &RemotePath) -> io::Result<(Transfer, RemoteMeta)> {
    let wire = wire(path.as_str())?;
    let found = look(lease, path)?.ok_or_else(gone)?;
    let mut meta = found.meta;
    let mut sized = found.sized;

    if meta.kind == RemoteKind::Link {
        meta = follow(lease, path)?.ok_or_else(gone)?;
        sized = true;
    }

    match meta.kind {
        RemoteKind::File => {}
        RemoteKind::Dir => return Err(fail(io::ErrorKind::Other, "this is a folder, not a file")),
        _ => return Err(fail(io::ErrorKind::Other, "this is not a regular file")),
    }

    if !sized {
        meta.size = size_of(lease, path)?;
    }

    if meta.modified_ms.is_none() {
        meta.modified_ms = mdtm(lease, path)?;
    }

    let transfer = lease.ask(true, |conn| conn.data(|stream| stream.retr_as_stream(wire)))?;

    Ok((transfer, meta))
}

/// The size of a file the server's look at it left out: `SIZE`, else what the listing of its folder says.
fn size_of(lease: &mut Leased, path: &RemotePath) -> io::Result<u64> {
    let wire = wire(path.as_str())?;

    match lease.ask(true, |conn| conn.stream.size(wire)) {
        Ok(size) => return Ok(size as u64),
        Err(error) if lease.spoiled() || error.kind() == io::ErrorKind::NotFound => return Err(error),
        Err(_) => {}
    }

    match by_listing(lease, path)? {
        Some(found) if found.sized => Ok(found.meta.size),
        _ => Err(fail(
            io::ErrorKind::Unsupported,
            "the server does not tell the size of this file",
        )),
    }
}

/// An open file; dropping it before the end closes the connection it holds.
struct FtpReader {
    /// Held until the transfer is over: the connection is not used for anything else meanwhile.
    lease: Option<Leased>,
    transfer: Option<Transfer>,
    meta: RemoteMeta,
    /// The TLS of the data connection ends without its closing message when the server closes the socket (see
    /// [`Reading::secure`](super::listing::Reading)).
    secure: bool,
    /// How long a read may wait for the server to send more (see [`poll`]).
    wait: Duration,
    /// How many bytes were read, to compare with the size the server announced when the data ends.
    received: u64,
    /// How the read failed, for the calls that come after it.
    failed: Option<(io::ErrorKind, String)>,
}

impl FtpReader {
    /// The read failed: the connection is closed, and later reads fail the same way.
    fn fail(&mut self, error: io::Error) -> io::Error {
        let error = match self.lease.as_mut() {
            Some(lease) => lease.data_failed(error),
            None => error,
        };

        self.abandon();
        self.failed = Some((error.kind(), error.to_string()));

        error
    }

    fn abandon(&mut self) {
        if let (Some(transfer), Some(lease)) = (self.transfer.take(), self.lease.as_mut()) {
            lease.abandon(transfer);
        }
    }

    /// The data connection ended (`ended`: how): the server's reply says whether the whole file was sent, and the
    /// connection is put away. Without a reply (the control connection is lost or timed out) a file of exactly the announced
    /// size is whole anyway if the stream's end can be trusted (see the module's words); the connection is not put away then.
    fn finish(&mut self, ended: Ended) -> io::Result<usize> {
        let (Some(transfer), Some(lease)) = (self.transfer.take(), self.lease.as_mut()) else {
            return Ok(0);
        };

        match lease.finish(transfer) {
            Ok(()) => {
                self.lease = None;

                Ok(0)
            }
            Err(error) if is_whole_without_reply(self.secure, ended, self.received, self.meta.size, &error) => {
                lease.spoil();
                self.lease = None;

                Ok(0)
            }
            Err(error) => {
                lease.spoil();
                self.lease = None;
                self.failed = Some((error.kind(), error.to_string()));

                Err(error)
            }
        }
    }
}

/// How the data of a file ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// The server closed the data connection in order: on a secure one it said so with the closing message of TLS.
    Closed,
    /// A secure data connection ended without the closing message: closed by the server, or cut by someone on the way.
    Cut,
}

/// The control connection gave no reply (it is lost, or timed out), as opposed to a reply that says no.
fn is_silent(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::ConnectionAborted | io::ErrorKind::TimedOut)
}

/// Whether a file is whole though the server's last reply could not be had (`error` is why).
///
/// It is when the data ended in order and added up to the size the server announced, and the reply is missing because the
/// control connection is lost or timed out. A secure stream that was `Cut` is not enough (see the module's words); a plain
/// one is, whatever way it ended. A reply that says the transfer failed is never missing: it is an error that is not silent.
fn is_whole_without_reply(secure: bool, ended: Ended, received: u64, size: u64, error: &io::Error) -> bool {
    received == size && is_silent(error) && (!secure || ended == Ended::Closed)
}

impl RemoteReader for FtpReader {
    fn read(&mut self, buf: &mut [u8], cancel: &AtomicBool) -> io::Result<usize> {
        // A read of nothing says nothing of the end of the data: it must not end the transfer.
        if buf.is_empty() {
            return Ok(0);
        }

        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }

        if let Some((kind, message)) = &self.failed {
            return Err(io::Error::new(*kind, message.clone()));
        }

        if self.lease.as_ref().is_some_and(|lease| lease.site().is_closed()) {
            return Err(self.fail(closed()));
        }

        let Some(transfer) = self.transfer.as_mut() else {
            return Ok(0);
        };

        match poll::read(transfer, buf, cancel, self.wait) {
            Ok(0) => self.finish(Ended::Closed),
            Ok(count) => {
                self.received += count as u64;

                Ok(count)
            }
            // The stop came while the read waited for the server: nothing was lost, and the reader stays as it was.
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(cancelled()),
            Err(error) if self.secure && error.kind() == io::ErrorKind::UnexpectedEof => self.finish(Ended::Cut),
            Err(error) => {
                let error = self.fail(from_io(&error));

                // A read that gave up after the user asked to stop is the stop, not a failure.
                Err(if cancel.load(Ordering::Relaxed) {
                    cancelled()
                } else {
                    error
                })
            }
        }
    }

    fn meta(&mut self) -> io::Result<RemoteMeta> {
        Ok(self.meta)
    }
}

impl Drop for FtpReader {
    fn drop(&mut self) {
        self.abandon();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(kind: io::ErrorKind) -> io::Error {
        io::Error::from(kind)
    }

    #[test]
    fn a_secure_stream_cut_without_its_closing_message_is_not_whole_without_a_reply() {
        for kind in [io::ErrorKind::ConnectionAborted, io::ErrorKind::TimedOut] {
            assert!(
                !is_whole_without_reply(true, Ended::Cut, 100, 100, &error(kind)),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_secure_stream_that_was_closed_in_order_is_whole_without_a_reply_when_the_size_adds_up() {
        for kind in [io::ErrorKind::ConnectionAborted, io::ErrorKind::TimedOut] {
            assert!(
                is_whole_without_reply(true, Ended::Closed, 100, 100, &error(kind)),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_plain_stream_keeps_the_rule_however_it_ended() {
        for ended in [Ended::Closed, Ended::Cut] {
            assert!(
                is_whole_without_reply(false, ended, 100, 100, &error(io::ErrorKind::ConnectionAborted)),
                "{ended:?}"
            );
        }
    }

    #[test]
    fn a_size_that_does_not_add_up_is_never_whole() {
        for (secure, ended) in [(true, Ended::Closed), (false, Ended::Closed), (false, Ended::Cut)] {
            for received in [99, 101] {
                let error = error(io::ErrorKind::ConnectionAborted);

                assert!(!is_whole_without_reply(secure, ended, received, 100, &error));
            }
        }
    }

    #[test]
    fn a_reply_that_says_no_is_never_taken_for_a_missing_one() {
        for kind in [
            io::ErrorKind::Other,
            io::ErrorKind::NotFound,
            io::ErrorKind::PermissionDenied,
        ] {
            for (secure, ended) in [(true, Ended::Closed), (false, Ended::Closed), (false, Ended::Cut)] {
                assert!(
                    !is_whole_without_reply(secure, ended, 100, 100, &error(kind)),
                    "{kind:?}"
                );
            }
        }
    }
}
