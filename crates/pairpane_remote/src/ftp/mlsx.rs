//! One line of an `MLSD` listing or an `MLST` answer (RFC 3659): `fact=value;fact=value; name`.
//!
//! The parser of the FTP library is not used: it takes `cdir` and `pdir` for folders, fails on a link and gives a fact the
//! server left out a value (the epoch, 0, `0o777`). Here a fact that is missing or not valid is `None`, and the entry is
//! kept without it.

use pairpane_core::vfs::{RemoteKind, RemoteMeta};

use super::time::parse_modify;

/// What a listing line says of one item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Parsed {
    pub(super) name: String,
    pub(super) kind: RemoteKind,
    /// The size when the line gives one.
    pub(super) size: Option<u64>,
    pub(super) modified_ms: Option<i64>,
    pub(super) mode: Option<u32>,
    /// Where a link leads, when the line says.
    pub(super) target: Option<String>,
    /// The folder itself or its parent (`cdir`, `pdir`): not an entry of a listing.
    pub(super) dots: bool,
}

impl Parsed {
    pub(super) fn meta(&self) -> RemoteMeta {
        RemoteMeta {
            kind: self.kind,
            size: self.size.unwrap_or(0),
            modified_ms: self.modified_ms,
            mode: self.mode,
        }
    }
}

/// The type fact: `file`, `dir`, `cdir`, `pdir`, or one a system names (`OS.unix=slink:/target`, `OS.unix=symlink`).
fn kind_of(value: &str) -> (RemoteKind, Option<String>, bool) {
    let lower = value.to_ascii_lowercase();

    match lower.as_str() {
        "file" => (RemoteKind::File, None, false),
        "dir" => (RemoteKind::Dir, None, false),
        "cdir" | "pdir" => (RemoteKind::Dir, None, true),
        "os.unix=symlink" => (RemoteKind::Link, None, false),
        _ if lower.starts_with("os.unix=slink") => {
            // The same bytes in both spellings (the lower case of ASCII letters is as long).
            let target = value["os.unix=slink".len()..]
                .strip_prefix(':')
                .filter(|target| !target.is_empty())
                .map(str::to_owned);

            (RemoteKind::Link, target, false)
        }
        _ => (RemoteKind::Other, None, false),
    }
}

/// A size: digits only (no sign).
fn size_of(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    value.parse().ok()
}

/// `UNIX.mode`: three or four octal digits; the permission bits are kept (`0o777`).
fn mode_of(value: &str) -> Option<u32> {
    if !(3..=4).contains(&value.len()) || !value.bytes().all(|byte| (b'0'..=b'7').contains(&byte)) {
        return None;
    }

    u32::from_str_radix(value, 8).ok().map(|mode| mode & 0o777)
}

/// The item a line describes, or `None` when the line has no name to split or no `type` fact (it is not an entry a
/// server that follows the format sends).
pub(super) fn parse(line: &str) -> Option<Parsed> {
    let (facts, name) = line.split_once(' ')?;

    if name.is_empty() {
        return None;
    }

    let mut parsed = Parsed {
        name: name.to_owned(),
        kind: RemoteKind::Other,
        size: None,
        modified_ms: None,
        mode: None,
        target: None,
        dots: false,
    };

    let mut typed = false;

    for fact in facts.split(';').filter(|fact| !fact.is_empty()) {
        let Some((key, value)) = fact.split_once('=') else {
            continue;
        };

        match key.to_ascii_lowercase().as_str() {
            "type" => {
                (parsed.kind, parsed.target, parsed.dots) = kind_of(value);
                typed = true;
            }
            "size" => parsed.size = size_of(value),
            "modify" => parsed.modified_ms = parse_modify(value),
            "unix.mode" => parsed.mode = mode_of(value),
            _ => {}
        }
    }

    typed.then_some(parsed)
}

/// Whether the facts `MLST` gives include the size and the time of modification: the server took the choice of them
/// (`chosen`, `OPTS MLST`), or its `MLST` line of `FEAT` (`feature`) lists both.
pub(super) fn facts_in_use(chosen: bool, feature: Option<&str>) -> bool {
    chosen || feature.is_some_and(lists_size_and_time)
}

/// Whether the `MLST` line of `FEAT` (`MLST type*;size*;modify*;UNIX.mode;`) lists the size and the time of modification
/// among the facts the server has, selected (`*`) or not. A line with no list at all (a bare `MLST`, which RFC 3659 does not
/// make of a server that has facts to choose from, and which servers that give a fixed set write) says nothing against them:
/// that is the server's fixed set, and a fact missing from it shows in the answers.
pub(super) fn lists_size_and_time(feature: &str) -> bool {
    let facts = feature
        .split_once(char::is_whitespace)
        .map_or("", |(_, facts)| facts.trim());

    if facts.is_empty() {
        return true;
    }

    let has = |name: &str| {
        facts
            .split(';')
            .any(|fact| fact.trim().trim_end_matches('*').eq_ignore_ascii_case(name))
    };

    has("size") && has("modify")
}
