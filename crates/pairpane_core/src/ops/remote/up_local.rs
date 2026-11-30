//! The side of an upload that is on this computer: finding what the job writes into inside the folders it reads, and
//! removing an original once a move has its copy on the server.
//!
//! On Unix an original is removed through the handle of its folder, with nothing followed: the entry must still be the
//! very file that was read (device and inode, by its name, and by the handle that was read from) with the size and the
//! times it had, and only then is it unlinked. The name could still be swapped between the look and the unlink; that is
//! the window every move on this computer has. On Windows the file is looked at again by its path (see
//! `copy::unchanged_since_read`), a window that is wider.

use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io;

use super::super::held::{Held, Node};
use super::super::report::refusal;
use super::super::sync_undo::remove_empty;
use super::super::task::as_text;

/// The name `name` of an item of this computer as one name a server may be sent: text, that [`check_server_name`] accepts.
pub(super) fn server_name(name: &OsStr) -> io::Result<&str> {
    let text = as_text(name)?;

    check_server_name(text)?;

    Ok(text)
}

/// Whether `name`, the name of an item of this computer, may be sent to a server as one name; the rule of every client of
/// an upload, for a name at the top and below alike, whatever this computer's own system calls it: [`check_server_target`]
/// and, besides, `LONGNA~1.TXT` is refused, for it is the short name of another item (which a check of the names this job
/// placed cannot see). A `:` elsewhere in a name (`12:30.log`) is a name like any other.
pub fn check_server_name(name: &str) -> io::Result<()> {
    check_server_target(name)?;

    if is_short_alias(name) {
        return Err(reads_as_another());
    }

    Ok(())
}

/// Whether `name`, the name of an item that is on a server or is to be, is what a server on Windows reads as that item and
/// no other: the rule of a name that is only asked for (a deletion). A server on Windows takes `\` for a separator, so
/// `a\..\..\x` would lead out of the folder it is put in; it drops trailing dots and spaces (`x.` is `x`), so a name of
/// only those is the folder itself; it takes `D:` and `D:x` for a drive (at the server's root it drops the leading `/` of
/// `/D:x`), and `a:$DATA` and `a::$INDEX_ALLOCATION` for a part of `a`. A short name such as `LONGNA~1.TXT` is not refused
/// here, for an item that is listed is the real item (see [`check_server_name`] for a name that is made). A `:` elsewhere in
/// a name (`12:30.log`) is a name like any other.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidInput`] when the name is one of those, with a fixed text that holds no part of it.
pub fn check_server_target(name: &str) -> io::Result<()> {
    if name.contains('\\') {
        return Err(refusal(
            io::ErrorKind::InvalidInput,
            "This name cannot be used on a server: it holds a backslash",
        ));
    }

    let mut letters = name.chars();
    let drive = matches!((letters.next(), letters.next()), (Some(first), Some(':')) if first.is_alphabetic());
    // A name of only dots and spaces ends in one, and so does the empty name of nothing.
    let dropped = name.is_empty() || name.ends_with(['.', ' ']);

    if dropped || drive || name.contains(":$") {
        return Err(reads_as_another());
    }

    Ok(())
}

/// The error of a name that a server on Windows reads as another place.
fn reads_as_another() -> io::Error {
    refusal(
        io::ErrorKind::InvalidInput,
        "This name cannot be used on a server: a server on Windows reads it as another place",
    )
}

/// Whether `name` has the form of a short (8.3) name Windows gives a long one, such as `LONGNA~1.TXT`: up to six
/// characters, `~` and digits, then at most a three-character extension, all ASCII without spaces.
fn is_short_alias(name: &str) -> bool {
    let (base, extension) = name.split_once('.').unwrap_or((name, ""));
    let Some((stem, number)) = base.rsplit_once('~') else {
        return false;
    };
    let plain = |part: &str| {
        part.bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'.' | b'~'))
    };

    !stem.is_empty()
        && stem.len() + 1 + number.len() <= 8
        && !number.is_empty()
        && number.bytes().all(|byte| byte.is_ascii_digit())
        && extension.len() <= 3
        && plain(stem)
        && plain(extension)
}

/// The error of an original that is not what was copied any more.
#[cfg(unix)]
fn kept() -> io::Error {
    refusal(
        io::ErrorKind::Other,
        "Kept the original: it changed while it was being moved",
    )
}

/// The error of a removal that failed, whose copy was made.
fn not_removed(error: &io::Error) -> io::Error {
    super::super::copy::in_context(
        "The copy was made, but the original may still be on this computer",
        error,
    )
}

/// Removes the original `node` (a file of the folder `parent`) of a move, once its copy is whole on the server: only while it is
/// still the file that was read, `file` open as it was and `read` what it said then.
#[cfg(unix)]
pub(super) fn remove_original(parent: &Held, node: &Node, (file, read): (&File, &Metadata)) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    use rustix::fs::{AtFlags, statat, unlinkat};

    let state = |meta: &Metadata| {
        (
            (meta.len(), meta.mtime(), meta.mtime_nsec()),
            (meta.ctime(), meta.ctime_nsec()),
        )
    };
    let now = file.metadata().map_err(|error| not_removed(&error))?;
    let named = statat(&parent.dir, &node.name, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|error| not_removed(&io::Error::from(error)))?;

    if !node.is(&named) || state(&now) != state(read) {
        return Err(kept());
    }

    unlinkat(&parent.dir, &node.name, AtFlags::empty()).map_err(|error| not_removed(&io::Error::from(error)))
}

#[cfg(windows)]
pub(super) fn remove_original(_: &Held, node: &Node, (file, read): (&File, &Metadata)) -> io::Result<()> {
    super::super::copy::unchanged_since_read(file, read, &node.path)?;

    std::fs::remove_file(&node.path).map_err(|error| not_removed(&error))
}

/// Removes the folder `node` of `parent` once a move has taken everything out of it. Only an empty folder goes: what was
/// skipped or failed keeps it, so a failure here is not one.
pub(super) fn remove_folder(parent: &Held, node: &Node) {
    let _ = remove_empty(parent, node);
}

/// Whether the folder `held` holds the file `name`: the folder is the one the job writes into (see `Probe`).
pub(super) fn holds(held: &Held, name: &str) -> io::Result<bool> {
    match held.look(name) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::{check_server_name, check_server_target, server_name};

    #[test]
    fn a_name_a_server_on_windows_reads_as_another_place_is_refused() {
        for bad in [
            "a\\..\\x",
            "...",
            ".. ",
            ". .",
            " ",
            "D:",
            "z:",
            "a::$DATA",
            "a::$index_allocation",
            "a:$DATA",
            "a:$data",
            "::$DATA",
            "D:x",
            "C:..",
            "\u{e9}:x",
            "a:$DATA.",
            "a:$DATA ",
            "x:$I30:$INDEX_ALLOCATION",
            "cost:$5",
            "LONGNA~1.TXT",
            "a~12",
            "progra~1",
            "a:b",
            "a:$dat",
            "a.",
            "a ",
            "x. .",
        ] {
            assert!(server_name(OsStr::new(bad)).is_err(), "{bad:?}");
            assert!(check_server_name(bad).is_err(), "{bad:?}");
        }

        for good in [
            "a",
            ".config",
            "1:",
            "ab:c",
            "a b",
            "..x",
            "12:30.log",
            "a$DATA",
            "cost: $5",
            "notes~",
            "a~b.txt",
            "verylongname~1.txt",
            "a~1.html5",
        ] {
            assert_eq!(server_name(OsStr::new(good)).expect(good), good);
            check_server_name(good).expect(good);
        }
    }

    #[test]
    fn a_name_that_is_only_asked_for_is_refused_when_a_server_on_windows_reads_it_as_another_item() {
        for bad in [
            "",
            "x.",
            "x ",
            "x. .",
            "...",
            "..",
            " ",
            "a\\b",
            "D:",
            "D:x",
            "a:$DATA",
            "a::$INDEX_ALLOCATION",
            "a:$DATA.",
        ] {
            assert!(check_server_target(bad).is_err(), "{bad:?}");
        }

        // A short name is the name of a real item when it is listed: only a name that is made is refused for it.
        for good in [
            "a",
            "a.b",
            ".config",
            "..x",
            "12:30.log",
            "1:",
            "a b",
            "a~1",
            "LONGNA~1.TXT",
            "cost: $5",
        ] {
            check_server_target(good).expect(good);
        }

        assert!(check_server_name("a~1").is_err());
    }
}
