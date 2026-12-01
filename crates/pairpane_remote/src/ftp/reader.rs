//! A file of an FTP server opened for reading: [`RemoteReader`] over one `RETR` transfer.
//!
//! The reader holds a connection of the site for the whole transfer: FTP has no other way to read a file in order, and the
//! connection is busy until the server says (`226`) that it was sent. A transfer that is left unfinished (the reader is
//! dropped before the end, or a read failed) closes the connection: the control connection is cut first, so that nothing
//! waits for the server to finish sending, and a new connection is opened for the next call.
//!
//! FTP has no `fstat`: [`RemoteReader::meta`] gives what the server said when the file was opened. The file is only opened
//! once (a lost connection fails the item), and not repeated: what was read before is not read again.

use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};

use pairpane_core::vfs::{RemoteKind, RemoteMeta, RemotePath, RemoteReader};

use super::conn::Transfer;
use super::error::from_io;
use super::fs::FtpFs;
use super::look::{by_listing, follow, gone, look, mdtm, wire};
use super::site::Leased;
use crate::error::{cancelled, closed, fail};

/// Opens `path`: what the server says of it, then `RETR`.
pub(super) fn open(fs: &FtpFs, path: &RemotePath) -> io::Result<Box<dyn RemoteReader>> {
    let (mut lease, (transfer, meta)) = fs.run_leased(|lease| start(lease, path))?;
    let secure = lease.conn().secure;

    Ok(Box::new(FtpReader {
        lease: Some(lease),
        transfer: Some(transfer),
        meta,
        secure,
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

    /// The data connection ended: the server's reply says whether the whole file was sent, and the connection is put away.
    fn finish(&mut self) -> io::Result<usize> {
        let (Some(transfer), Some(lease)) = (self.transfer.take(), self.lease.as_mut()) else {
            return Ok(0);
        };

        match lease.ask(false, |_| transfer.finish()) {
            Ok(()) => {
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

impl RemoteReader for FtpReader {
    fn read(&mut self, buf: &mut [u8], cancel: &AtomicBool) -> io::Result<usize> {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }

        if let Some((kind, message)) = &self.failed {
            return Err(io::Error::new(*kind, message.clone()));
        }

        if self.lease.as_ref().is_some_and(|lease| lease.site().is_closed()) {
            return Err(self.fail(closed()));
        }

        loop {
            let Some(transfer) = self.transfer.as_mut() else {
                return Ok(0);
            };

            match transfer.read(buf) {
                Ok(0) => return self.finish(),
                Ok(count) => return Ok(count),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if self.secure && error.kind() == io::ErrorKind::UnexpectedEof => return self.finish(),
                Err(error) => {
                    let error = self.fail(from_io(&error));

                    // A read that gave up (the server is silent) after the user asked to stop is the stop, not a failure.
                    return Err(if cancel.load(Ordering::Relaxed) {
                        cancelled()
                    } else {
                        error
                    });
                }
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
