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
//! plain FTP stream has no integrity to lose, and keeps the rule as it was (see [`is_whole_without_reply`]). A listing
//! that ends without the closing message fails (see [`listing`](super::listing)), as the reply is no proof that it is whole.
//!
//! The reply is not enough for the one case that remains: a secure stream that was `Cut` and a `226` that came. The server's
//! reply says what it sent, not what arrived, and someone on the way who cut the data connection after a whole number of
//! records (the file had grown since its size was announced, and the records add up to the old size) may relay the `226`
//! too. So the server is asked for the size of the file once more, on the control connection (which is protected by its
//! own TLS), and the file is taken only if that is the number of bytes that were read; a file that has another size by now
//! (or whose size cannot be had) fails, with fixed words. That costs one more exchange for each file whose stream ends
//! without the closing message; a plain stream, and one that ended with it, are not asked.
//!
//! A read is also watched on the clock (see [`watch`](super::watch)). The library's TLS keeps reading inside one call for
//! as long as the socket gives bytes that make no data (a server may send tickets without end), and a call that does not
//! return cannot look at the stop flag or at [`poll`]'s own limit. So the data connection gets a watch that lasts for one
//! read (not for the time between two): when no data has come within the request limit the connection is shut down from
//! outside, and the read ends with a timeout. During such a flood it is that limit, and not a stop, that ends the read.

use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pairpane_core::vfs::{RemoteKind, RemoteMeta, RemotePath, RemoteReader};

use super::conn::Transfer;
use super::error::from_io;
use super::fs::FtpFs;
use super::lease::Leased;
use super::look::{by_listing, current_size, follow, gone, look, mdtm, wire};
use super::poll;
use super::watch::Watch;
use crate::error::{cancelled, closed, fail, timed_out};

/// For tests: the paths of the files whose data is taken to have ended [`Ended::Cut`], whatever way it did.
#[cfg(test)]
pub(crate) static FORCE_CUT: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Opens `path`: what the server says of it, then `RETR`.
pub(super) fn open(fs: &FtpFs, path: &RemotePath) -> io::Result<Box<dyn RemoteReader>> {
    let (mut lease, (transfer, meta)) = fs.run_leased(|lease| start(lease, path))?;
    let secure = lease.conn().secure;
    let wait = lease.conn().request();

    Ok(Box::new(FtpReader {
        lease: Some(lease),
        transfer: Some(transfer),
        path: path.clone(),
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
    path: RemotePath,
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
    /// size is whole anyway if the stream's end can be trusted (see the module's words); the connection is closed then. A
    /// stream that cannot be trusted is checked with the size the server says now (see [`settle`]).
    fn finish(&mut self, ended: Ended) -> io::Result<usize> {
        let (Some(transfer), Some(lease)) = (self.transfer.take(), self.lease.as_mut()) else {
            return Ok(0);
        };
        let reply = lease.finish(transfer);
        let outcome = match settle(self.secure, ended, reply, self.received, self.meta.size) {
            Ok(Settled::Whole) => Ok(()),
            Ok(Settled::WholeWithoutReply) => {
                lease.spoil();

                Ok(())
            }
            Ok(Settled::Recheck) => recheck(current_size(lease, &self.path), self.received),
            Err(error) => Err(error),
        };

        if outcome.is_err() {
            lease.spoil();
        }

        self.lease = None;

        match outcome {
            Ok(()) => Ok(0),
            Err(error) => {
                self.failed = Some((error.kind(), error.to_string()));

                Err(error)
            }
        }
    }

    /// How a data connection that gave the end of the data ended.
    fn ended(&self) -> Ended {
        #[cfg(test)]
        if FORCE_CUT
            .lock()
            .is_ok_and(|paths| paths.iter().any(|path| path == self.path.as_str()))
        {
            return Ended::Cut;
        }

        Ended::Closed
    }

    /// A read failed with `error`: the reader fails (see [`fail`](Self::fail)), unless the user asked to stop, which is
    /// what a read that gave up after the stop is.
    fn read_failed(&mut self, error: io::Error, cancel: &AtomicBool) -> io::Error {
        let error = self.fail(error);

        if cancel.load(Ordering::Relaxed) {
            cancelled()
        } else {
            error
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

/// What the end of the data of a file comes to, with the server's reply to go by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settled {
    /// The file is whole.
    Whole,
    /// The file is whole, though the reply is missing: the connection is closed.
    WholeWithoutReply,
    /// The reply says it was sent whole, but a secure stream that was cut may have been cut by someone on the way: the
    /// size the server says now decides (see [`recheck`]).
    Recheck,
}

/// Whether a file whose data ended (`ended`) and whose last `reply` is this one is whole: see the module's words.
///
/// # Errors
///
/// The reply, when it says that the transfer failed or the file does not add up without it.
fn settle(secure: bool, ended: Ended, reply: io::Result<()>, received: u64, size: u64) -> io::Result<Settled> {
    match reply {
        Ok(()) if secure && ended == Ended::Cut => Ok(Settled::Recheck),
        Ok(()) => Ok(Settled::Whole),
        Err(error) if is_whole_without_reply(secure, ended, received, size, &error) => Ok(Settled::WholeWithoutReply),
        Err(error) => Err(error),
    }
}

/// The file is whole when its size now (`current`, or why it cannot be had) is the number of bytes that were read.
fn recheck(current: io::Result<u64>, received: u64) -> io::Result<()> {
    if current? == received {
        Ok(())
    } else {
        Err(fail(io::ErrorKind::Other, "the file changed while it was being read"))
    }
}

/// One read of the transfer within `wait` of no data, and whether the `watch` on the connection (which lasts for this
/// read) fired: the connection was shut down from outside, and what the read gave is not to be used.
fn read_watched(
    source: &mut impl Read,
    buf: &mut [u8],
    cancel: &AtomicBool,
    wait: Duration,
    watch: Watch,
) -> (io::Result<usize>, bool) {
    let read = poll::read(source, buf, cancel, wait);

    (read, watch.end())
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

        let (Some(lease), Some(transfer)) = (self.lease.as_mut(), self.transfer.as_mut()) else {
            return Ok(0);
        };
        let watch = lease.conn().watch(self.wait);
        let (read, fired) = read_watched(transfer, buf, cancel, self.wait, watch);

        if fired {
            return Err(self.read_failed(timed_out(), cancel));
        }

        match read {
            Ok(0) => self.finish(self.ended()),
            Ok(count) => {
                self.received += count as u64;

                Ok(count)
            }
            // The stop came while the read waited for the server: nothing was lost, and the reader stays as it was.
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(cancelled()),
            Err(error) if self.secure && error.kind() == io::ErrorKind::UnexpectedEof => self.finish(Ended::Cut),
            Err(error) => Err(self.read_failed(from_io(&error), cancel)),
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
#[path = "reader_tests.rs"]
mod tests;
