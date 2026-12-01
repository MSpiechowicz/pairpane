//! One line of a `LIST` listing, for a server with no `MLSD`: the Unix `ls -l` form and the DOS form, through the parser of
//! the FTP library. There is no standard for either, so a line that is not understood is skipped.
//!
//! A time here is inexact: no zone is given (the server's own is meant) and the time of day of an old file is missing.

use std::borrow::Cow;
use std::time::UNIX_EPOCH;

use pairpane_core::vfs::RemoteKind;
use suppaftp::list::{File, ListParser, PosixPexQuery};

use super::mlsx::Parsed;

/// The permission characters of an `ls -l` line.
const PERMISSIONS: &[u8] = b"-rwxsStT";

/// A line that starts with the type of a device, a socket or a pipe is read as a file (the library has no such type);
/// returns whether it was one, and the line to parse.
fn normalized(line: &str) -> (bool, Cow<'_, str>) {
    let bytes = line.as_bytes();
    let special = matches!(bytes.first(), Some(b'c' | b'b' | b'p' | b's'))
        && bytes.len() > 10
        && bytes[1..10].iter().all(|byte| PERMISSIONS.contains(byte));

    if special {
        (true, Cow::Owned(format!("-{}", &line[1..])))
    } else {
        (false, Cow::Borrowed(line))
    }
}

/// The permission bits (`0o777`) an `ls -l` line shows.
fn mode_of(file: &File) -> u32 {
    [PosixPexQuery::Owner, PosixPexQuery::Group, PosixPexQuery::Others]
        .into_iter()
        .fold(0, |mode, who| {
            let bits = u32::from(file.can_read(who)) * 4
                + u32::from(file.can_write(who)) * 2
                + u32::from(file.can_execute(who));

            (mode << 3) | bits
        })
}

/// The item a line describes, or `None` for a line that is not an entry (`total 12`, a message, anything else).
pub(super) fn parse(line: &str) -> Option<Parsed> {
    let (special, text) = normalized(line);
    let (file, unix) = match ListParser::parse_posix(&text) {
        Ok(file) => (file, true),
        Err(_) => (ListParser::parse_dos(line).ok()?, false),
    };
    let kind = if special {
        RemoteKind::Other
    } else if file.is_directory() {
        RemoteKind::Dir
    } else if file.is_symlink() {
        RemoteKind::Link
    } else {
        RemoteKind::File
    };

    Some(Parsed {
        name: file.name().to_owned(),
        kind,
        size: u64::try_from(file.size()).ok(),
        modified_ms: file
            .modified()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|since| i64::try_from(since.as_millis()).ok()),
        mode: unix.then(|| mode_of(&file)),
        target: file.symlink().and_then(|target| target.to_str()).map(str::to_owned),
        dots: false,
    })
}
