//! The write side of the contract with a server: [`RemoteWriter`], a file of a server being made, and what ends it
//! ([`WriteEnd`], [`Finished`]). The file is made by [`RemoteFs::create_new`](super::RemoteFs::create_new); the
//! rest of what an upload does to a server (rename, make a folder, set a folder's mode and time, discard a file) is
//! on [`RemoteFs`](super::RemoteFs) itself.
//!
//! On an FTP server a writer has no handle: the file is stored on a data connection of its own, which the writer holds
//! until it is finished. The mode and the time are set after the transfer ended (`SITE CHMOD` and `MFMT`, where the server
//! has them), what the server says of the file is asked of it then (`MLST`, else `SIZE` and `MDTM`), and nothing is
//! flushed to the disk; see the residuals on [`RemoteFs`](super::RemoteFs).

use std::io;
use std::sync::atomic::AtomicBool;

use super::remote::RemoteMeta;

/// A file of a server opened for writing, new and empty (see [`RemoteFs::create_new`](super::RemoteFs::create_new)).
/// It keeps the server's resources until it is finished or dropped.
///
/// The bytes are handed over with [`write`](Self::write) and are not on the server, or known to be, until
/// [`finish`](Self::finish) says so: an implementation may send them ahead of the caller, and a write that fails
/// later is told by a later call. A writer is used from one thread at a time.
///
/// Dropping a writer that was not finished, or whose finish did not return a [`Finished::meta`], closes the file and
/// removes it, in the background and best effort (the server may be gone): the caller leaves no file behind by
/// dropping the writer on any path out (an error, a cancel, a panic). A writer finished with a `meta` leaves its file
/// where it is: the caller puts it in place, or removes it with
/// [`RemoteFs::discard_file`](super::RemoteFs::discard_file).
pub trait RemoteWriter: Send {
    /// Appends all of `buf` to the file, in order. Blocks while the connection is behind (an implementation sends
    /// only so much ahead), and fails with `Interrupted` once `cancel` is set. After any error, and after
    /// `Interrupted`, how much of `buf` was taken is not known: the caller stops and drops the writer. The first
    /// failure of an earlier write is the one a later call returns. Fixed messages, as for
    /// [`RemoteFs`](super::RemoteFs). An empty `buf` is a no-op.
    ///
    /// # Errors
    ///
    /// Any error of the server or the connection, or a call after [`finish`](Self::finish).
    fn write(&mut self, buf: &[u8], cancel: &AtomicBool) -> io::Result<()>;

    /// Ends the file: waits until the server has taken every byte, gives the file the mode and time `end` says, has it
    /// flushed to the disk when `end.sync` is set and the server can, reads back what the server says of the open
    /// file, and closes it. Called once; it ends at the latest with `TimedOut`, and once `cancel` is set it fails
    /// with `Interrupted` and the file is closed anyway.
    fn finish(&mut self, end: &WriteEnd, cancel: &AtomicBool) -> Finished;
}

/// How a [`RemoteWriter`]'s file ends (see [`RemoteWriter::finish`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteEnd {
    /// The permission bits to give the file, as `0o644`: only the lowest nine are used. A caller makes the file with a
    /// private mode (`0o600`) so that nobody reads it before its bytes are all there, and gives it this one here. An FTP
    /// server makes the file with its own default (the private mode is not carried), so the file may be readable until
    /// then.
    pub mode: u32,
    /// The time of last modification to give the file, in whole seconds since the Unix epoch (all SFTP carries);
    /// `None` leaves the time the server gave it, for a time that is not one of a `u32` (before 1970 or after 2106).
    pub modified_s: Option<u32>,
    /// Have the server flush the file to its disk before it is closed, where it can (on SFTP, the
    /// `fsync@openssh.com` extension). A caller that is about to remove the original of a move asks for it. A server
    /// that cannot is not an error ([`Finished::synced`] is `false`); a flush that was asked for and failed is one.
    pub sync: bool,
}

/// What [`RemoteWriter::finish`] found out.
#[derive(Debug)]
pub struct Finished {
    /// What the server says of the file, read from the open file once all was written (the size above all): `Err`
    /// when the file is not known to be whole, because a write, the flush that was asked for, the read-back or the
    /// close failed. The caller does not put such a file in place, and a writer that returned it still removes the
    /// file when dropped.
    pub meta: io::Result<RemoteMeta>,
    /// Whether the server took the mode and time of the [`WriteEnd`]. They are best effort: a failure here leaves a
    /// whole file (see `meta`) with other permissions or time than were asked, which the caller reports. A server
    /// that does not do the call is an error here too (on FTP: no `SITE CHMOD`, or no `MFMT`, for a part that was asked
    /// for, and a link at the path is followed). Of no meaning while `meta` is an error.
    pub meta_set: io::Result<()>,
    /// The server flushed the file to its disk: `false` when it was not asked to or cannot. Of no meaning while `meta` is
    /// an error.
    pub synced: bool,
}
