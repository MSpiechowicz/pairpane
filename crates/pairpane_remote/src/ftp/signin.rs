//! Signing in to an FTP server: `USER`, then `PASS` when the server asks for it.
//!
//! The password is only sent to the server it was given for. A user called `anonymous` (or `ftp`) is signed in with the
//! usual address as its password and nothing is asked; for any other, a server that wants a password and has none is
//! answered with a question (the connection is closed meanwhile). The library logs the user of `login` only, but a command
//! of its own that carried the password would be in its trace: the password goes through `login` alone.

use std::io;

use pairpane_core::archive::Password;
use suppaftp::types::{FtpError, FtpResult};
use suppaftp::{RustlsFtpStream, Status};

use super::error::code_of;
use super::target::FtpTarget;
use crate::error::fail;

/// What anonymous users are given as their password.
const ANONYMOUS_PASSWORD: &str = "anonymous@";

/// How the sign-in ended.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Signed {
    In,
    /// The server wants a password and none was given.
    Ask,
    /// The server did not accept the password that was given.
    Wrong,
}

/// A password that a command line cannot carry: a line break would end the command, and a NUL is not text.
pub(super) fn check_password(password: &Password) -> io::Result<()> {
    if password.as_str().contains(['\r', '\n', '\0']) {
        return Err(fail(
            io::ErrorKind::InvalidInput,
            "the password cannot be used with FTP",
        ));
    }

    Ok(())
}

/// Signs in `target.user` with `password` (or without). Errors are the library's, for the caller to say.
pub(super) fn sign_in(
    stream: &mut RustlsFtpStream,
    target: &FtpTarget,
    password: Option<&Password>,
) -> FtpResult<Signed> {
    let user = target.user.as_str();

    match password {
        Some(password) => login(stream, user, password.as_str()),
        // A server that does not take anonymous users may take this one with a password of its own.
        None if target.anonymous() => match login(stream, user, ANONYMOUS_PASSWORD)? {
            Signed::Wrong => Ok(Signed::Ask),
            signed => Ok(signed),
        },
        None => {
            let reply = stream.custom_command(format!("USER {user}"), &[Status::LoggedIn, Status::NeedPassword])?;

            if reply.status == Status::LoggedIn {
                return Ok(Signed::In);
            }

            // The server waits for a password that is not there to give: leave it.
            let _ = stream.quit();

            Ok(Signed::Ask)
        }
    }
}

/// `USER` and `PASS` by the library's own `login`, and not by `custom_command`, which logs the command it sends (the
/// password with it) at debug level; `login` logs the user alone.
///
/// The library makes short-lived copies of the password that are not zeroized (its `Command::Pass`, the line it writes, and
/// the buffers of the TLS library) and that this crate cannot reach. They live as long as the call does. What is kept
/// (the site's copy, for the connections it opens later) is a [`Password`], which is zeroized when it is dropped.
fn login(stream: &mut RustlsFtpStream, user: &str, password: &str) -> FtpResult<Signed> {
    match stream.login(user, password) {
        Ok(()) => Ok(Signed::In),
        Err(FtpError::UnexpectedResponse(response)) if code_of(&response) == 530 => Ok(Signed::Wrong),
        Err(error) => Err(error),
    }
}
