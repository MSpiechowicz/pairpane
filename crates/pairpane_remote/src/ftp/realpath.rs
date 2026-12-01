//! `realpath` over FTP: the server is asked to go into the folder (`CWD`) and says where it is (`PWD`).
//!
//! What `PWD` says is the server's spelling of the folder, the way a caller compares it with where it expects the folder to
//! be. A server that keeps the path it was given (a link is not resolved) shows a folder that was swapped for a link as the
//! folder it was; the residuals are in [`RemoteFs`](pairpane_core::vfs::RemoteFs).

use std::io;

use pairpane_core::vfs::RemotePath;
use suppaftp::Status;

use super::error::is_refusal;
use super::fs::refine_missing;
use super::lease::Leased;
use super::look::wire;
use crate::error::fail;

/// The path in the reply of `PWD` (`257 "/a ""b""" is the folder`): the text in the first quotes, where a doubled quote is
/// one quote. `None` when the reply has no quoted text.
fn quoted(reply: &str) -> Option<String> {
    let mut chars = reply.split_once('"')?.1.chars().peekable();
    let mut path = String::new();

    while let Some(c) = chars.next() {
        match c {
            '"' if chars.peek() == Some(&'"') => {
                chars.next();
                path.push('"');
            }
            '"' => return Some(path),
            other => path.push(other),
        }
    }

    // No closing quote.
    None
}

/// The path of a folder from the reply of `PWD`, without a trailing `/` (the root keeps its own).
///
/// # Errors
///
/// `Unsupported` for a reply that has no path, or one that is not absolute.
fn folder_in(reply: &[u8]) -> io::Result<RemotePath> {
    let path = std::str::from_utf8(reply)
        .ok()
        .and_then(quoted)
        .filter(|path| !path.is_empty())
        .map(|path| match path.trim_end_matches('/') {
            "" => "/".to_owned(),
            trimmed => trimmed.to_owned(),
        })
        .and_then(|path| RemotePath::new(&path).ok());

    path.ok_or_else(|| {
        fail(
            io::ErrorKind::Unsupported,
            "the server does not tell where this folder is",
        )
    })
}

/// Where the connection is now, by `PWD`.
///
/// # Errors
///
/// `Unsupported` for a reply that tells no folder, what the server's refusal says otherwise.
pub(super) fn here(lease: &mut Leased) -> io::Result<RemotePath> {
    let reply = lease.ask(false, |conn| conn.stream.custom_command("PWD", &[Status::PathCreated]))?;

    folder_in(&reply.body)
}

/// Where the folder `path` is, by `CWD` and `PWD`. `NotFound` when the server cannot go into it. A server that refuses with a
/// code of its own (one that is not `450` or `550`) is looked at: a path that is not there is `NotFound`, and a file is
/// `NotADirectory`.
pub(super) fn realpath(lease: &mut Leased, path: &RemotePath) -> io::Result<RemotePath> {
    let wire = wire(path.as_str())?;

    lease.ask(true, |conn| conn.stream.cwd(wire)).map_err(|error| {
        if is_refusal(&error) {
            refine_missing(lease, path, error)
        } else {
            error
        }
    })?;

    here(lease)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn folder(reply: &str) -> Option<String> {
        folder_in(reply.as_bytes()).ok().map(|path| path.to_string())
    }

    #[test]
    fn the_path_is_what_is_quoted_and_a_doubled_quote_is_one() {
        assert_eq!(
            folder("257 \"/a/b\" is the current folder\r\n"),
            Some("/a/b".to_owned())
        );
        assert_eq!(folder("257 \"/say \"\"hi\"\"\"\r\n"), Some("/say \"hi\"".to_owned()));
        assert_eq!(folder("257 \"/a \"\"b\" and \"c\"\r\n"), Some("/a \"b".to_owned()));
        assert_eq!(folder("257 \"/with space/\" ok\r\n"), Some("/with space".to_owned()));
    }

    #[test]
    fn the_root_stays_the_root_and_a_trailing_slash_goes() {
        assert_eq!(folder("257 \"/\" is the root\r\n"), Some("/".to_owned()));
        assert_eq!(folder("257 \"//\"\r\n"), Some("/".to_owned()));
        assert_eq!(folder("257 \"/a//\"\r\n"), Some("/a".to_owned()));
    }

    #[test]
    fn a_reply_that_names_no_absolute_folder_is_not_taken() {
        for reply in [
            "257 /a/b is the folder\r\n",
            "257 \"/a/b is the folder\r\n",
            "257 \"relative/dir\" is the folder\r\n",
            "257 \"\" nothing\r\n",
            "257 \"/a/../b\"\r\n",
        ] {
            let error = folder_in(reply.as_bytes()).expect_err(reply);

            assert_eq!(error.kind(), io::ErrorKind::Unsupported, "{reply}");
        }

        assert_eq!(
            folder_in(b"257 \"/\xff\"\r\n").expect_err("not text").kind(),
            io::ErrorKind::Unsupported
        );
    }
}
