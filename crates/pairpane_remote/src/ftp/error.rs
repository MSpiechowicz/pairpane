//! What an FTP library error or a server's reply says, as a plain error with a fixed text. The server's own words (a
//! reply can hold a path, a user or anything) are never kept: only the three digits of its code are looked at.

use std::io;

use suppaftp::ReplyTooLarge;
use suppaftp::types::{FtpError, Response};

use crate::error::{fail, lost, timed_out};

/// The code of a reply: the digits it starts with (the library maps the codes it does not know to one status).
pub(super) fn code_of(response: &Response) -> u32 {
    response
        .body
        .get(..3)
        .filter(|digits| digits.iter().all(u8::is_ascii_digit))
        .map_or_else(
            || response.status.code(),
            |digits| digits.iter().fold(0, |code, digit| code * 10 + u32::from(digit - b'0')),
        )
}

/// The TLS failed in a way that is not a certificate the system refuses.
pub(super) fn secure() -> io::Error {
    fail(io::ErrorKind::Other, "the secure connection could not be set up")
}

/// What a server that does not do what was asked says (`500`, `502`, `504`), and what a caller says of what it knows a server
/// cannot do.
pub(super) fn unsupported() -> io::Error {
    fail(io::ErrorKind::Unsupported, "the server does not support this")
}

/// What a reply that no other line here names says.
const REFUSED: &str = "the server refused it";

/// `error` is [`from_reply`]'s answer to a reply that was a plain refusal, whatever its code.
pub(super) fn is_refusal(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::Other && error.to_string() == REFUSED
}

/// What a failure of the socket of a connection says: a limit that ran out, a TLS failure, or a lost connection.
pub(super) fn from_io(cause: &io::Error) -> io::Error {
    if cause.get_ref().is_some_and(|inner| inner.is::<ReplyTooLarge>()) {
        return fail(io::ErrorKind::InvalidData, "the server's answer is too long");
    }

    if cause.get_ref().is_some_and(|inner| inner.is::<rustls::Error>()) {
        return secure();
    }

    match cause.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => timed_out(),
        _ => lost(),
    }
}

/// What the reply with `code` says. `looks` is for a call that asks about a path (a listing, a look, a read): 450 and 550
/// then say it is not there, and anywhere else they are a refusal.
pub(super) fn from_reply(code: u32, looks: bool) -> io::Error {
    match code {
        421 => lost(),
        425 => fail(io::ErrorKind::Other, "the server could not open a data connection"),
        426 => fail(io::ErrorKind::Other, "the server ended the transfer"),
        450 | 550 if looks => fail(io::ErrorKind::NotFound, "no such file or folder"),
        332 | 532 => fail(
            io::ErrorKind::Unsupported,
            "the server asks for an account, which is not supported",
        ),
        530 => fail(io::ErrorKind::PermissionDenied, "permission denied"),
        500 | 502 | 504 => unsupported(),
        552 => fail(io::ErrorKind::QuotaExceeded, "the server's storage limit is used up"),
        452 => fail(io::ErrorKind::StorageFull, "the server has no room for it"),
        553 => fail(io::ErrorKind::InvalidInput, "the server does not accept this name"),
        _ => fail(io::ErrorKind::Other, REFUSED),
    }
}

/// What a library error says (see [`from_reply`] for `looks`).
pub(super) fn from_ftp(error: &FtpError, looks: bool) -> io::Error {
    match error {
        FtpError::ConnectionError(cause) => from_io(cause),
        FtpError::SecureError(_) => secure(),
        FtpError::UnexpectedResponse(response) => from_reply(code_of(response), looks),
        FtpError::BadResponse | FtpError::InvalidAddress(_) => {
            fail(io::ErrorKind::InvalidData, "the server sent something unexpected")
        }
        FtpError::DataConnectionAlreadyOpen => fail(io::ErrorKind::Other, "the connection is in use"),
    }
}

/// The control connection is still in step with the server after `error`: it was the server's answer, and not a failure of
/// the connection (a timeout, a reset, a TLS failure, an answer that did not parse). A `421` is the server saying that it
/// is closing the connection.
pub(super) fn in_step(error: &FtpError) -> bool {
    matches!(error, FtpError::UnexpectedResponse(response) if code_of(response) != 421)
}
