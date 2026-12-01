//! Looking at one path: what a server says of it (`lstat`, `stat`, `read_link`), which FTP only answers well with `MLST`.
//!
//! With `MLST` a path is asked about as it is. Without it the folder above is listed (`LIST`) and the name is found in the
//! listing, which costs a listing for each path; the last listing is kept for [`FRESH`] so that a caller that looks at the
//! files of one folder one after the other lists it once. The cache is only for looks: a listing a pane asks for is always
//! read again. A listing has no exact time (see [`ls`](super::ls)), so the time of a file that is found in one is asked with
//! `MDTM` (which is UTC, to the second), the same as `open_read` says of it.
//!
//! A listing is no proof that a name is not there: some servers leave out what they hold (`vsftpd` does not list a name that
//! starts with a dot unless it is asked to), so a name that a listing does not have is asked for by `SIZE` and `CWD` before it
//! is taken to be gone. A caller that is about to change something looks at the name without the cache ([`look_fresh`]), and
//! every change clears it ([`Lookups::forget`]).

use std::collections::HashMap;
use std::io;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pairpane_core::vfs::{RemoteKind, RemoteMeta, RemotePath};

use super::fs::list;
use super::lease::Leased;
use super::listing::Listing;
use super::mlsx::{self, Parsed};
use super::time::utc_ms;
use crate::error::fail;

/// How long the listing of a folder is used for the looks at its files.
const FRESH: Duration = Duration::from_secs(2);

/// What is known of a path.
#[derive(Debug, Clone)]
pub(super) struct Found {
    pub(super) meta: RemoteMeta,
    /// Where a link leads, when the server said.
    pub(super) target: Option<String>,
    /// The size in `meta` is the server's (and not a 0 for a size it did not say).
    pub(super) sized: bool,
}

impl Found {
    fn of(parsed: &Parsed) -> Self {
        Self {
            meta: parsed.meta(),
            target: parsed.target.clone(),
            sized: parsed.size.is_some(),
        }
    }
}

/// A listing, with its names indexed.
struct Looking {
    listing: Listing,
    index: HashMap<String, usize>,
}

impl Looking {
    fn new(listing: Listing) -> Self {
        let index = listing
            .entries
            .iter()
            .enumerate()
            .map(|(place, entry)| (entry.name.clone(), place))
            .collect();

        Self { listing, index }
    }

    fn find(&self, name: &str) -> Option<Found> {
        let entry = &self.listing.entries[*self.index.get(name)?];

        Some(Found {
            meta: entry.meta,
            target: self.listing.targets.get(name).cloned(),
            sized: true,
        })
    }
}

/// The last listing a look read, and when.
#[derive(Default)]
pub(super) struct Lookups {
    last: Mutex<Option<(RemotePath, Instant, Arc<Looking>)>>,
}

impl Lookups {
    fn get(&self, dir: &RemotePath) -> Option<Arc<Looking>> {
        let last = self.last.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        last.as_ref()
            .filter(|(held, at, _)| held == dir && at.elapsed() < FRESH)
            .map(|(_, _, looking)| Arc::clone(looking))
    }

    fn put(&self, dir: RemotePath, looking: Arc<Looking>) {
        *self.last.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((dir, Instant::now(), looking));
    }

    /// Lets go of the listing: something on the server changed, and what it said is not to be used again.
    pub(super) fn forget(&self) {
        *self.last.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}

/// `path` as a command carries it: a name with a line break cannot be sent.
pub(super) fn wire(path: &str) -> io::Result<&str> {
    if path.contains(['\r', '\n', '\0']) {
        return Err(fail(io::ErrorKind::InvalidInput, "this name cannot be used over FTP"));
    }

    Ok(path)
}

/// The error of a path that is not there.
pub(super) fn gone() -> io::Error {
    fail(io::ErrorKind::NotFound, "no such file or folder")
}

/// The attributes of a folder that was only found to be one.
fn folder() -> RemoteMeta {
    RemoteMeta {
        kind: RemoteKind::Dir,
        size: 0,
        modified_ms: None,
        mode: None,
    }
}

/// The time of `path` by `MDTM` (UTC); `None` when the server does not say or the answer is no time.
pub(super) fn mdtm(lease: &mut Leased, path: &RemotePath) -> io::Result<Option<i64>> {
    let wire = wire(path.as_str())?;

    match lease.ask(true, |conn| conn.stream.mdtm(wire)) {
        Ok(time) => Ok(utc_ms(
            i64::from(time.year()),
            i64::from(time.month()),
            i64::from(time.day()),
            (
                i64::from(time.hour()),
                i64::from(time.minute()),
                i64::from(time.second()),
            ),
            i64::from(time.subsec_nanosecond()) / 1_000_000,
        )),
        Err(error) if lease.spoiled() => Err(error),
        Err(_) => Ok(None),
    }
}

/// What `MLST` says of `path`; `None` when there is no such path.
pub(super) fn by_mlst(lease: &mut Leased, path: &RemotePath) -> io::Result<Option<Found>> {
    let wire = wire(path.as_str())?;

    match lease.ask(true, |conn| conn.stream.mlst(Some(wire))) {
        Ok(line) => mlsx::parse(&line)
            .map(|parsed| Some(Found::of(&parsed)))
            .ok_or_else(|| fail(io::ErrorKind::InvalidData, "the server sent something unexpected")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The size of the file at `path` as the server says now: `MLST` when it has it, else (and for a link, which `MLST` tells only
/// of itself) `SIZE`. Never the listing of the folder, which may be a look from before.
pub(super) fn current_size(lease: &mut Leased, path: &RemotePath) -> io::Result<u64> {
    if lease.conn().features.machine
        && let Some(Found { meta, sized: true, .. }) = by_mlst(lease, path)?
        && meta.kind == RemoteKind::File
    {
        return Ok(meta.size);
    }

    let wire = wire(path.as_str())?;

    lease.ask(true, |conn| conn.stream.size(wire)).map(|size| size as u64)
}

/// What the listing of the folder of `path` says of it; `None` when there is no such folder or name in it. `cached`: the
/// listing a look read lately may be used (see [`look_fresh`] for when it must not).
///
/// No call that looks at a path has a flag to cancel with, so the listing is not cancelled; it ends within
/// [`Limits::listing_time`](super::Limits) on the clock, as every listing does.
fn listed(lease: &mut Leased, path: &RemotePath, cached: bool) -> io::Result<Option<Found>> {
    let (Some(dir), Some(name)) = (path.parent(), path.components().last()) else {
        return Ok(None);
    };
    let kept = lease.site().lookups.get(&dir).filter(|_| cached);
    let looking = match kept {
        Some(looking) => looking,
        None => {
            let never = AtomicBool::new(false);
            let listing = match list(lease, &dir, &never, true) {
                Ok(listing) => listing,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            };
            let looking = Arc::new(Looking::new(listing));

            lease.site().lookups.put(dir, Arc::clone(&looking));

            looking
        }
    };

    Ok(looking.find(name))
}

/// [`listed`], with the listing of a look from the last moments when there is one.
pub(super) fn by_listing(lease: &mut Leased, path: &RemotePath) -> io::Result<Option<Found>> {
    listed(lease, path, true)
}

/// Whether something is at `path` that a listing did not show: `SIZE` (a file), else `CWD` (a folder). Each says no with a
/// `550` (or `450`), and only that is taken for no: a server that does not do `SIZE` (`500`, `502`, `504`) or refuses it
/// leaves the look unanswered (an error, as is a failed `CWD`). What is neither a file nor a folder (a link that leads
/// nowhere) is not found by either. A caller that only reads (the engine's look at the probe of a download) takes an
/// `Unsupported` answer as "not there" itself; one that changes the server does not.
fn confirm_present(lease: &mut Leased, path: &RemotePath) -> io::Result<Option<Found>> {
    let wire = wire(path.as_str())?;

    match lease.ask(true, |conn| conn.stream.size(wire)) {
        Ok(size) => {
            let meta = RemoteMeta {
                kind: RemoteKind::File,
                size: size as u64,
                modified_ms: mdtm(lease, path)?,
                mode: None,
            };

            return Ok(Some(Found {
                meta,
                target: None,
                sized: true,
            }));
        }
        // Not a file (`550`, `450`): the folder is asked for next. Any other answer (a command the server does not do, a
        // refusal, a failed connection) is no answer to whether something is there: the look fails, and so does what
        // was about to change the server on its strength.
        Err(error) if error.kind() == io::ErrorKind::NotFound && !lease.spoiled() => {}
        Err(error) => return Err(error),
    }

    match lease.ask(true, |conn| conn.stream.cwd(wire)) {
        Ok(()) => Ok(Some(Found {
            meta: folder(),
            target: None,
            sized: false,
        })),
        Err(error) if error.kind() == io::ErrorKind::NotFound && !lease.spoiled() => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether anything is at `path`, asked as cheaply as the server allows: `MLST` when it has it, else `SIZE` and `CWD` (no
/// listing of the folder, which a caller that makes many names would pay for each time).
pub(super) fn taken(lease: &mut Leased, path: &RemotePath) -> io::Result<bool> {
    if path.is_root() {
        return Ok(true);
    }

    if lease.conn().features.machine {
        return by_mlst(lease, path).map(|found| found.is_some());
    }

    confirm_present(lease, path).map(|found| found.is_some())
}

/// What the server says of `path` itself: a link is a link. `None` when there is no such path. `cached`: see [`listed`].
fn look_with(lease: &mut Leased, path: &RemotePath, cached: bool) -> io::Result<Option<Found>> {
    if path.is_root() {
        return Ok(Some(Found {
            meta: folder(),
            target: None,
            sized: false,
        }));
    }

    if lease.conn().features.machine {
        return by_mlst(lease, path);
    }

    let Some(mut found) = listed(lease, path, cached)? else {
        return confirm_present(lease, path);
    };

    if found.meta.kind == RemoteKind::File {
        found.meta.modified_ms = mdtm(lease, path)?.or(found.meta.modified_ms);
    }

    Ok(Some(found))
}

/// What the server says of `path` itself: a link is a link. `None` when there is no such path.
pub(super) fn look(lease: &mut Leased, path: &RemotePath) -> io::Result<Option<Found>> {
    look_with(lease, path, true)
}

/// [`look`] as the server says it now: never from a listing that was read before. For a caller that is about to change what
/// it looks at.
pub(super) fn look_fresh(lease: &mut Leased, path: &RemotePath) -> io::Result<Option<Found>> {
    look_with(lease, path, false)
}

/// The attributes of what a link at `path` leads to: a folder when the server can go into it, else a file whose size and
/// time it tells. `None` when it leads nowhere.
pub(super) fn follow(lease: &mut Leased, path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
    let wire = wire(path.as_str())?;

    match lease.ask(true, |conn| conn.stream.cwd(wire)) {
        Ok(()) => return Ok(Some(folder())),
        Err(error) if lease.spoiled() => return Err(error),
        Err(_) => {}
    }

    let size = match lease.ask(true, |conn| conn.stream.size(wire)) {
        Ok(size) => size,
        Err(error) if lease.spoiled() => return Err(error),
        Err(_) => return Ok(None),
    };

    Ok(Some(RemoteMeta {
        kind: RemoteKind::File,
        size: size as u64,
        modified_ms: mdtm(lease, path)?,
        mode: None,
    }))
}

/// `stat`: [`look`], and for a link what it leads to.
pub(super) fn stat(lease: &mut Leased, path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
    match look(lease, path)? {
        Some(found) if found.meta.kind == RemoteKind::Link => follow(lease, path),
        Some(found) => Ok(Some(found.meta)),
        None => Ok(None),
    }
}

/// Where the link at `path` leads, as the server writes it in a listing.
pub(super) fn read_link(lease: &mut Leased, path: &RemotePath) -> io::Result<String> {
    let found = look(lease, path)?.ok_or_else(gone)?;

    if found.meta.kind != RemoteKind::Link {
        return Err(fail(io::ErrorKind::Other, "this is not a link"));
    }

    // The answer of `MLST` may not say where it leads; the listing of the folder may.
    let target = match found.target {
        Some(target) => Some(target),
        None => by_listing(lease, path)?.and_then(|found| found.target),
    };

    target.ok_or_else(|| {
        fail(
            io::ErrorKind::Unsupported,
            "this server does not tell where a link leads",
        )
    })
}
