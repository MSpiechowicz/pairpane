//! The data connection of an upload, as far as the bytes and the end of it go: [`Sink`], which is written to without ever
//! blocking, and [`end`], which closes the connection in order.
//!
//! The library's own end of a transfer is made for a socket that blocks: closing a TLS stream sends the closing message with
//! one write, which on a socket that does not block may find it full and drop the message (or the last of the data), and the
//! drain that waits for the server's side to close uses a read limit that a socket that does not block ignores. So the end is
//! made here, with the waits of [`poll`]:
//!
//! 1. The TLS handshake is finished. It is made by the first read or write, and an empty file has none.
//! 2. What is held back (the records not yet sent) is sent.
//! 3. For TLS, the closing message (`close_notify`) is queued and sent. It is what tells the server that the data ended, and
//!    not a connection that was cut.
//! 4. The sending side of the socket is closed.
//! 5. What the server still sends (its own closing message, tickets) is read until it closes its side, for [`DRAIN`] at the
//!    most: closing a socket that has unread data resets the connection, which a server can take for a failed upload (`426`).
//!
//! What follows is the library's: it drops the stream (its closing message is then already sent, and asking again does
//! nothing) and reads the reply of the server (see [`Leased::finish`]).

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use rustls::{ClientConnection, StreamOwned};
use suppaftp::{DataStream, TlsStream};

use super::conn::Transfer;
use super::lease::Leased;
use super::poll;
use crate::error::timed_out;

/// How long the end of an upload waits for the server to close its side of the data connection.
const DRAIN: Duration = Duration::from_secs(2);

type Tls = StreamOwned<ClientConnection, TcpStream>;

/// The data connection of a transfer: written to and read from without blocking, and without holding bytes back.
pub(super) enum Sink<'a> {
    Plain(&'a mut TcpStream),
    Secure(&'a mut Tls),
}

impl<'a> Sink<'a> {
    pub(super) fn of(transfer: &'a mut Transfer) -> Self {
        match transfer.get_mut() {
            DataStream::Tcp(socket) => Self::Plain(socket),
            DataStream::Ssl(stream) => Self::Secure(stream.mut_ref()),
        }
    }

    fn socket(&self) -> &TcpStream {
        match self {
            Self::Plain(socket) => socket,
            Self::Secure(tls) => &tls.sock,
        }
    }

    /// Finishes the handshake of a TLS connection, as far as the socket lets it go (`WouldBlock` when it waits for the
    /// server).
    fn shake(&mut self) -> io::Result<()> {
        let Self::Secure(tls) = self else {
            return Ok(());
        };

        while tls.conn.is_handshaking() {
            if tls.conn.complete_io(&mut tls.sock)? == (0, 0) {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }

        Ok(())
    }

    /// Queues the closing message of TLS (once: a second call changes nothing).
    fn close_notify(&mut self) {
        if let Self::Secure(tls) = self {
            tls.conn.send_close_notify();
        }
    }
}

/// Sends the records of a TLS connection that are queued, all of them or `WouldBlock`.
///
/// A write that left some behind (the socket was full) would let the queue grow to the library's limit, and a queue at its
/// limit takes no byte (a write of nothing, which is a lost connection to [`poll::write_all`]). So no write is made before
/// the queue is empty.
fn send_queued(tls: &mut Tls) -> io::Result<()> {
    while tls.conn.wants_write() {
        if tls.conn.write_tls(&mut tls.sock)? == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
    }

    Ok(())
}

impl Write for Sink<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(socket) => socket.write(buf),
            Self::Secure(tls) => {
                send_queued(tls)?;

                tls.write(buf)
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(socket) => socket.flush(),
            Self::Secure(tls) => send_queued(tls),
        }
    }
}

impl Read for Sink<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(socket) => socket.read(buf),
            Self::Secure(tls) => tls.read(buf),
        }
    }
}

/// Reads what the server sends until it closes its side, a failure, or [`DRAIN`] has passed: none of it matters, and an end
/// that was not clean is told by the server's reply.
fn drain(sink: &mut Sink<'_>, cancel: &AtomicBool) -> io::Result<()> {
    let started = Instant::now();
    let mut buf = [0_u8; 1024];

    while let Some(left) = DRAIN.checked_sub(started.elapsed()) {
        match poll::read(sink, &mut buf, cancel, left) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
            Err(_) => break,
        }
    }

    Ok(())
}

/// The steps of [`end`].
fn close(sink: &mut Sink<'_>, cancel: &AtomicBool, wait: Duration) -> io::Result<()> {
    poll::run(cancel, wait, || sink.shake())?;
    poll::flush(sink, cancel, wait)?;

    sink.close_notify();
    poll::flush(sink, cancel, wait)?;

    sink.socket().shutdown(Shutdown::Write)?;

    drain(sink, cancel)
}

/// Ends the data connection of the upload `transfer` in order (see the module's words), within the request limit of each
/// step on the connection of `lease`, and on the clock altogether.
///
/// # Errors
///
/// `Interrupted` once `cancel` is set, `TimedOut` when a step makes no progress for the request limit, and what the socket or
/// the TLS says otherwise (the connection is then not fit to be used again).
pub(super) fn end(lease: &mut Leased, transfer: &mut Transfer, cancel: &AtomicBool) -> io::Result<()> {
    let wait = lease.conn().request();
    let watch = lease.conn().watch(wait * 3 + DRAIN);
    let closed = close(&mut Sink::of(transfer), cancel, wait);

    if watch.end() {
        return Err(timed_out());
    }

    closed
}
