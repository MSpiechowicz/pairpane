//! The parts of the path of a new folder on a server.

use std::io;

use crate::vfs::is_remote_name;

use super::super::report::refusal;
use super::super::{MAX_FOLDER_DEPTH, MAX_NAME_UNITS};
use super::check_server_name;

/// Splits the path of a new folder on a server into its parts, checking each: `a/b/c` gives `["a", "b", "c"]`.
///
/// `/` is the only separator: a `\` is part of a name for a server on Unix and a separator for one on Windows, so a name
/// that holds one is refused. Each part must be a name a server may hold ([`crate::vfs::is_remote_name`]), one that
/// [`check_server_name`] accepts and that is at most [`MAX_NAME_UNITS`] bytes (a server counts bytes, whatever this
/// computer counts). Pure: no server is asked.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidInput`] when a part is empty (`/a`, `a//b`, `a/`, or the whole path), is `.` or `..`, holds a NUL,
/// is not accepted by [`check_server_name`], or is longer than [`MAX_NAME_UNITS`] bytes, or when there are more than
/// [`MAX_FOLDER_DEPTH`] parts. The text of the error holds no part of the path.
pub fn server_folder_steps(relative: &str) -> io::Result<Vec<&str>> {
    let steps: Vec<&str> = relative.split('/').collect();

    if steps.len() > MAX_FOLDER_DEPTH {
        return Err(refused("the folder path has too many levels"));
    }

    for step in &steps {
        if step.is_empty() {
            return Err(refused(
                "the folder path must not start or end with a separator or hold an empty part",
            ));
        }
        if !is_remote_name(step) {
            return Err(refused("the folder path holds a name that is not valid"));
        }
        if step.len() > MAX_NAME_UNITS {
            return Err(refused("a folder name in the path is too long"));
        }

        check_server_name(step)?;
    }

    Ok(steps)
}

/// The error of a path that is not one, with the fixed `message`.
fn refused(message: &'static str) -> io::Error {
    refusal(io::ErrorKind::InvalidInput, message)
}
