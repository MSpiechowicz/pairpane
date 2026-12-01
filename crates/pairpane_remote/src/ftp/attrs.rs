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
//! `SITE CHMOD` and folds runs of spaces), so it is never given a path: the folder above the file is entered with `CWD` (an
//! absolute path, which is a command and not a pattern), `PWD` says that the server is in exactly that folder (a server that
//! trims or folds the path of `CWD` would be in another, and the name would be given to a file there), and only the file's
//! own name is given to `SITE CHMOD`, as `./name`, which no server reads as an option or as a home folder (`~`). The name must
//! be one that nothing can misread (see [`chmod_safe`]); a name that is not is never sent, and the mode is reported as not
//! applied, as it is when the server is not where it was sent. A file that was asked to be private is then refused by the
//! caller (see [`RemoteFs::creates_private`](pairpane_core::vfs::RemoteFs::creates_private)) instead of being left readable.
//!
//! The `CWD` is harmless to the calls that follow on the connection: every other command names its path in full (a
//! listing, [`realpath`](super::realpath) and a look at a link already enter folders the same way). The `PWD` is one more
//! round trip for each mode that is set.

use std::io;

use pairpane_core::archive::write::civil_from_days;
use pairpane_core::vfs::{RemoteKind, RemoteMeta, RemotePath, WriteEnd};
use suppaftp::Status;
use suppaftp::types::FtpError;

use super::error::{code_of, unsupported};
use super::lease::Leased;
use super::look::{by_mlst, gone, mdtm, wire};
use super::realpath::here;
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

/// Whether `name` (a file's own name, with no folder) can be given to `SITE CHMOD` as it is. An allow-list: nothing a server
/// may read as more than a name: no control character, no white space but a single ASCII space inside the name (a server may
/// fold runs of them or trim the ends), no `"` or `\` (quoting), no character a server may expand (`*`, `?`, `[`, `]`, `{`,
/// `}`), and no `-` first (an option) or `~` first (a home folder; the name is given as `./name` too).
fn chmod_safe(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '~'])
        && !name.chars().any(|c| {
            c.is_control()
                || (c.is_whitespace() && c != ' ')
                || matches!(c, '"' | '\\' | '*' | '?' | '[' | ']' | '{' | '}')
        })
        && !name.contains("  ")
        && name.trim() == name
}

/// Gives `path` the permission bits `mode` with `SITE CHMOD`: the folder above is entered and checked with `PWD`, and the name
/// is given alone, as `./name`.
///
/// # Errors
///
/// `Unsupported` when the server does not do it (or said so before), the name is one that `SITE` may misread (see the
/// module's words), or the server is not in the folder after the `CWD` (or does not say where it is); what the server's
/// refusal says otherwise (and of the `CWD`, which fails for a folder that is gone).
pub(super) fn set_mode(lease: &mut Leased, path: &RemotePath, mode: u32) -> io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.components().last()) else {
        return Err(unsupported());
    };

    if lease.site().learned.no_chmod() || !chmod_safe(name) {
        return Err(unsupported());
    }

    let wired = wire(dir.as_str())?;

    lease.ask(true, |conn| conn.stream.cwd(wired))?;

    // A server that trims or folds what it is given enters another folder than the one that was asked for, and the name
    // would be the name of a file there.
    match here(lease) {
        Ok(there) if there == dir => {}
        Err(error) if lease.spoiled() => return Err(error),
        _ => return Err(unsupported()),
    }

    let command = format!("SITE CHMOD {:03o} ./{name}", mode & MODE_BITS);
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

    // The server does not know the command (`500`, `502`, `504`): nothing is gained by asking again. The name is one that was
    // allowed (see [`chmod_safe`]), so a `500` is no complaint about the path but the server's "no such command".
    if matches!(code, 500 | 502 | 504) {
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
    fn a_name_a_server_may_read_as_more_than_a_name_is_not_given_to_site() {
        for (name, safe) in [
            ("d.txt", true),
            ("b c", true),
            ("ü ✓.txt", true),
            ("ü [", false),
            ("b*", false),
            ("what?", false),
            ("[x]", false),
            ("{x,y}", false),
            ("b  c", false),
            (" b", false),
            ("b ", false),
            ("b\u{a0}", false),
            ("b\u{a0}c", false),
            ("b\tc", false),
            ("b\u{b}c", false),
            ("b\u{c}c", false),
            ("b\u{85}c", false),
            ("b\nc", false),
            ("x \"y z\"", false),
            ("b\\c", false),
            ("-R", false),
            ("~", false),
            ("~root", false),
            ("a~b", true),
            ("a-b", true),
            ("", false),
        ] {
            assert_eq!(chmod_safe(name), safe, "{name:?}");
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
