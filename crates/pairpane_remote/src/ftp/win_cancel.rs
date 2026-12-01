//! Ending the read that is blocked on a socket, on Windows.
//!
//! This is one of the few modules of the workspace that may use `unsafe` (the lint is denied everywhere else): on Windows
//! `shutdown(Both)` on a socket does not end a `recv` that is already waiting on it (the call stays blocked until the
//! server sends something or the socket's own read limit runs out), so a watch that cuts a connection (see
//! [`watch`](super::watch)) also cancels the I/O that is pending on it, with `CancelIoEx`. The `recv` then fails at once
//! (the error is whatever the system says for an aborted call; the caller takes it for what it is, a connection that was
//! cut, because it asks the watch whether it fired, see [`watch`](super::watch)).
//!
//! `CancelIoEx` takes the I/O of a file object, not of one handle to it. The copy of a socket that [`TcpStream::try_clone`]
//! makes is a duplicated handle to the same object (`WSADuplicateSocket`), so the I/O the connection waits on, which is
//! issued on the connection's own handle, is the I/O that is cancelled through the copy. The copy is also what makes the
//! call safe: it is owned by the cut that calls this, so its handle is open for as long as it is used (the connection's own
//! handle may be closed and its number given to something else while a cut is still alive, and a cancel on that number would
//! end the I/O of something that is not ours).
//!
//! The cancel is best effort: with a layered network provider installed (deprecated since Windows 8, now rare) the handle
//! may not be the one the I/O was issued on, and nothing is cancelled. The read is then still ended by its own read limit,
//! as it was before this module.
#![allow(unsafe_code, reason = "the one call of CancelIoEx; see `abort_io`")]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::net::TcpStream;
use std::os::windows::io::AsRawSocket;

use windows_sys::Win32::System::IO::CancelIoEx;

/// Cancels every I/O that is pending on the socket `copy` (and on the sockets that are copies of it): a read or a write
/// that waits on it returns with an error. Nothing pending, or a socket that is closed, is not an error here.
pub(super) fn abort_io(copy: &TcpStream) {
    let raw = copy.as_raw_socket();
    let Ok(raw) = usize::try_from(raw) else {
        return;
    };
    let handle = std::ptr::with_exposed_provenance_mut(raw);

    // SAFETY: `handle` is the handle of `copy`, a socket that is open for the whole call because `copy` is borrowed (a
    // socket is a kernel object that handles refer to, and `CancelIoEx` accepts it as a file handle). A null `OVERLAPPED`
    // asks for every pending I/O on it to be cancelled; no pointer is written through or kept. A failure (nothing was
    // pending: `ERROR_NOT_FOUND`) is not acted on.
    let _ = unsafe { CancelIoEx(handle, std::ptr::null()) };
}
