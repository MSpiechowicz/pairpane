//! What is asked of a server about a file it was given, and the mode and time it is given: the facts after a write, `SITE
//! CHMOD` and `MFMT`.
//!
//! A server may say what it holds of a file once the transfer ended (`MLST`, else `SIZE` and `MDTM`); only that says that the
//! file is whole (see [`writer`](super::writer)). The mode and the time are set with the commands that exist for it, and only
//! where the server has them: `SITE CHMOD` is tried (a server that says it does not know it is not asked again, see
//! [`Learned`](super::learned::Learned)), `MFMT` only when `FEAT` lists it. The time is never set by `MDTM` with two
//! arguments, which only some servers take. A part that is not applied is an error to the caller, who reports it. Both
//! commands follow a link at the path (the residual in [`RemoteFs`](pairpane_core::vfs::RemoteFs)).
//!
//! `SITE` is a command whose argument some servers read as more than a name (ProFTPD expands wildcards in the path of
//! `SITE CHMOD` and folds runs of spaces), so a path with such a character is never sent to it: the mode is reported as not
//! applied. A file that was asked to be private is then refused by the caller (see
//! [`RemoteFs::creates_private`](pairpane_core::vfs::RemoteFs::creates_private)) instead of being left readable.

use std::io;

use pairpane_core::archive::write::civil_from_days;
use pairpane_core::vfs::{RemoteKind, RemoteMeta, RemotePath, WriteEnd};
use suppaftp::Status;
use suppaftp::types::FtpError;

use super::error::{code_of, unsupported};
use super::lease::Leased;
use super::look::{by_mlst, gone, mdtm, wire};
use crate::error::{fail, lost};

/// The permission bits a mode may carry (the file type and the special bits are the server's).
const MODE_BITS: u32 = 0o777;

/// `seconds` since the epoch as `MFMT` writes a time: `YYYYMMDDHHMMSS` in UTC.
fn mfmt_time(seconds: u32) -> String {
    let seconds = i64::from(seconds);
    let (year, month, day) = civil_from_days(seconds / 86_400);
    let in_day = seconds % 86_400;

    format!(
        "{year:04}{month:02}{day:02}{:02}{:02}{:02}",
        in_day / 3600,
        in_day % 3600 / 60,
        in_day % 60
    )
}

/// Whether `path` can be given to `SITE CHMOD` as it is: no character a server may expand (`*`, `?`, `[`, `]`, `{`, `}`), no
/// two spaces in a row (folded to one), and no name that begins or ends with white space (trimmed).
fn chmod_safe(path: &str) -> bool {
    !path.contains(['*', '?', '[', ']', '{', '}'])
        && !path.contains("  ")
        && path.split('/').all(|name| name.trim() == name)
}

/// Gives `path` the permission bits `mode` with `SITE CHMOD`.
///
/// # Errors
///
/// `Unsupported` when the server does not do it (or said so before), or the path is one that `SITE` may misread (see the
/// module's words), what the server's refusal says otherwise.
pub(super) fn set_mode(lease: &mut Leased, path: &RemotePath, mode: u32) -> io::Result<()> {
    if lease.site().learned.no_chmod() || !chmod_safe(path.as_str()) {
        return Err(unsupported());
    }

    let command = format!("SITE CHMOD {:03o} {}", mode & MODE_BITS, wire(path.as_str())?);
    let mut code = 0;
    let done = lease.ask(false, |conn| {
        let reply = conn
            .stream
            .custom_command(&command, &[Status::CommandOk, Status::RequestedFileActionOk]);

        if let Err(FtpError::UnexpectedResponse(response)) = &reply {
            code = code_of(response);
        }

        reply
    });

    // The server does not implement the command (`502`, `504`): nothing is gained by asking again. A `500` can be a command it
    // could not read (a path it did not like), so it only marks this file's mode as not kept.
    if matches!(code, 502 | 504) {
        lease.site().learned.set_no_chmod();
    }

    done.map(|_| ())
}

/// Gives `path` the time `seconds` with `MFMT`.
///
/// # Errors
///
/// `Unsupported` when the server does not list `MFMT`, what the server's refusal says otherwise.
pub(super) fn set_time(lease: &mut Leased, path: &RemotePath, seconds: u32) -> io::Result<()> {
    if !lease.conn().features.mfmt {
        return Err(unsupported());
    }

    let command = format!("MFMT {} {}", mfmt_time(seconds), wire(path.as_str())?);

    lease
        .ask(false, |conn| conn.stream.custom_command(&command, &[Status::File]))
        .map(|_| ())
}

/// The mode (when there is one to set) and the time (when there is one) of `path`, each told apart: the connection that was
/// lost by the first leaves the second not tried.
fn set_both(
    lease: &mut Leased,
    path: &RemotePath,
    mode: Option<u32>,
    modified_s: Option<u32>,
) -> (io::Result<()>, io::Result<()>) {
    let by_mode = mode.map_or(Ok(()), |mode| set_mode(lease, path, mode));
    let by_time = match modified_s {
        Some(_) if lease.spoiled() => Err(lost()),
        Some(seconds) => set_time(lease, path, seconds),
        None => Ok(()),
    };

    (by_mode, by_time)
}

/// Gives the folder `path` the mode and, with `modified_s`, the time. Ok only when every part was applied; the first
/// refusal otherwise, which is `Unsupported` for a server that can do neither.
pub(super) fn set_folder_meta(
    lease: &mut Leased,
    path: &RemotePath,
    mode: u32,
    modified_s: Option<u32>,
) -> io::Result<()> {
    let (by_mode, by_time) = set_both(lease, path, Some(mode), modified_s);

    by_mode.and(by_time)
}

/// What the server holds of the file `path` that was just written: its size and time, and the mode when it says it. `MLST`
/// when the server has it, else `SIZE` and `MDTM`. Never a listing, which may be from before.
///
/// # Errors
///
/// `NotFound` when the server holds nothing there, `InvalidData` when it holds something that is not a file, and what a
/// failed exchange says.
pub(super) fn written(lease: &mut Leased, path: &RemotePath) -> io::Result<RemoteMeta> {
    let (mut mode, mut modified) = (None, None);

    if lease.conn().features.machine {
        let found = by_mlst(lease, path)?.ok_or_else(gone)?;

        if found.meta.kind != RemoteKind::File {
            return Err(fail(
                io::ErrorKind::InvalidData,
                "the server holds something else than the file that was sent",
            ));
        }

        if found.sized {
            return Ok(found.meta);
        }

        (mode, modified) = (found.meta.mode, found.meta.modified_ms);
    }

    let wire = wire(path.as_str())?;
    let size = lease.ask(true, |conn| conn.stream.size(wire))? as u64;

    if modified.is_none() {
        modified = mdtm(lease, path)?;
    }

    Ok(RemoteMeta {
        kind: RemoteKind::File,
        size,
        modified_ms: modified,
        mode,
    })
}

/// Gives the file `path` the mode and time of `end`, and `meta` (what the server holds of it) what took. Ok only when every
/// requested part was applied: the first refusal otherwise. A mode that the server says it has already is not set again.
pub(super) fn apply(lease: &mut Leased, path: &RemotePath, meta: &mut RemoteMeta, end: &WriteEnd) -> io::Result<()> {
    let mode = end.mode & MODE_BITS;
    let (by_mode, by_time) = set_both(lease, path, (meta.mode != Some(mode)).then_some(mode), end.modified_s);

    if by_mode.is_ok() {
        meta.mode = Some(mode);
    }

    if let (Ok(()), Some(seconds)) = (&by_time, end.modified_s) {
        meta.modified_ms = Some(i64::from(seconds) * 1000);
    }

    by_mode.and(by_time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_a_server_may_read_as_more_than_a_name_is_not_given_to_site() {
        for (path, safe) in [
            ("/a/b c/d.txt", true),
            ("/a b/ü [", false),
            ("/a/b*", false),
            ("/a/what?", false),
            ("/a/[x]", false),
            ("/a/{x,y}", false),
            ("/a/b  c", false),
            ("/a/ b", false),
            ("/a /b", false),
            ("/a/b\u{a0}", false),
            ("/", true),
        ] {
            assert_eq!(chmod_safe(path), safe, "{path:?}");
        }
    }

    #[test]
    fn a_time_is_written_as_the_fourteen_digits_of_its_utc_date_and_clock() {
        for (seconds, text) in [
            (0, "19700101000000"),
            (86_399, "19700101235959"),
            (951_782_400, "20000229000000"),
            (1_700_000_000, "20231114221320"),
            (4_294_967_295, "21060207062815"),
        ] {
            assert_eq!(mfmt_time(seconds), text, "{seconds}");
        }
    }
}
