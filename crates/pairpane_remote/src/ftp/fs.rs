//! [`RemoteFs`] over an FTP site: the calls a pane's listing, a download and an upload make, each on a connection of the site
//! that it holds until it is done.
//!
//! Every call ends in time on the clock, whatever pace the server keeps (see [`watch`](super::watch)): an exchange on the
//! control connection within the request limit, a listing within [`Limits::listing_time`](super::Limits), and a call that is
//! waiting when the site is closed at once.
//!
//! Reads are repeated once on a new connection when the old one turns out to be lost (the connections that were put away
//! are let go of too: a server that dropped one has probably dropped them all). What changes the server (a new file, a
//! rename, a folder, a removal, the mode and time of a folder) is never repeated: see [`change`](super::change), and
//! [`writer`](super::writer) for a file that is being written. A move is only allowed to a server that tells a file's exact
//! size and time and is reached over FTPS ([`RemoteFs::can_move`]): one with `MLST` and its size and time facts. Plain FTP is
//! copy-only, whatever the server tells: the facts a move compares before it removes the original can be changed on the way.

use std::io;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pairpane_core::ops::{MOVE_NEEDS_EXACT, MOVE_NEEDS_SECURE};
use pairpane_core::vfs::{RemoteEntry, RemoteFs, RemoteKind, RemoteMeta, RemotePath, RemoteReader, RemoteWriter};
use suppaftp::Status;

use crate::error::{fail, timed_out};
use crate::held::site_identity;

use super::error::is_refusal;
use super::lease::Leased;
use super::listing::{Format, Listing, Reading, read};
use super::look::{self, wire};
use super::site::FtpSite;
use super::{change, reader, realpath};

/// The calls of one site. Blocking, and safe to call from several threads.
pub(crate) struct FtpFs {
    pub(super) site: Arc<FtpSite>,
}

impl FtpFs {
    pub(crate) fn new(site: Arc<FtpSite>) -> Self {
        Self { site }
    }

    /// Runs `op` on a connection of the site. When the connection turns out to be gone, it is run once more on a new one.
    /// The connection is returned with the result, for what outlives the call (an open file).
    pub(super) fn run_leased<T>(&self, mut op: impl FnMut(&mut Leased) -> io::Result<T>) -> io::Result<(Leased, T)> {
        let mut lease = self.site.lease()?;

        match op(&mut lease) {
            Ok(value) => Ok((lease, value)),
            Err(error) if error.kind() == io::ErrorKind::ConnectionAborted => {
                lease.spoil();
                drop(lease);
                self.site.forget_idle();

                let mut fresh = self.site.lease()?;
                let value = op(&mut fresh)?;

                Ok((fresh, value))
            }
            Err(error) => Err(error),
        }
    }

    fn run<T>(&self, op: impl FnMut(&mut Leased) -> io::Result<T>) -> io::Result<T> {
        self.run_leased(op).map(|(_, value)| value)
    }
}

/// Lists `dir` on the connection: `CWD`, then `MLSD` (or `LIST` for a server with no `MLSD`) without an argument, so that
/// no name of the folder can be taken for an option. `targets`: keep where the links lead.
pub(super) fn list(lease: &mut Leased, dir: &RemotePath, cancel: &AtomicBool, targets: bool) -> io::Result<Listing> {
    let path = wire(dir.as_str())?;

    lease.ask(true, |conn| conn.stream.cwd(path))?;

    let machine = lease.conn().features.machine;
    let command = if machine { "MLSD" } else { "LIST" };
    let (_, mut transfer) = lease.ask(true, |conn| {
        conn.data(|stream| stream.custom_data_command(command, &[Status::AboutToSend, Status::AlreadyOpen]))
    })?;
    let how = Reading {
        format: if machine { Format::Machine } else { Format::Unix },
        limits: lease.site().limits,
        cancel,
        wait: lease.conn().request(),
        targets,
        secure: lease.conn().secure,
    };

    // The data connection is watched for the whole listing: a server that sends a byte per read never trips the limit of one.
    let watch = lease.conn().watch(how.limits.listing_time);
    let read = read(&mut transfer, &how);
    let fired = watch.end();

    match read {
        Ok(listing) if !fired => {
            lease.finish(transfer)?;

            Ok(listing)
        }
        other => {
            let error = match other {
                Err(error) if !fired => error,
                _ => timed_out(),
            };
            let error = lease.data_failed(error);

            lease.abandon(transfer);

            Err(error)
        }
    }
}

/// `dir` could not be entered: say so when it is a file (or leads to one), and not that it is not there (or, for a server
/// that answers `CWD` on a file with a code of its own, that it refused). A refusal for something that is not there at all
/// (a path inside a file, for such a server) says that it is not there.
///
/// A refusal of a folder stays what it was: only a look that finds something that is not a folder, or nothing, changes the
/// answer. Where the look itself is refused (a server without MLST lists the parent to look, and the parent is a file the
/// server will not enter either), the path cannot be a folder there: it is not there. Either way nothing is written on the
/// strength of this answer: a job that needs the folder is refused.
pub(super) fn refine_missing(lease: &mut Leased, dir: &RemotePath, error: io::Error) -> io::Error {
    if !(error.kind() == io::ErrorKind::NotFound || is_refusal(&error)) || lease.spoiled() {
        return error;
    }

    match look::stat(lease, dir) {
        Ok(Some(meta)) if meta.kind != RemoteKind::Dir => fail(io::ErrorKind::NotADirectory, "this is not a folder"),
        Ok(None) if is_refusal(&error) => look::gone(),
        Err(looked) if is_refusal(&error) && !lease.spoiled() && parent_is_no_folder(&looked) => look::gone(),
        _ => error,
    }
}

/// Whether the failed look `looked` says the parent could not be entered as a folder (a refusal of it, or that it is a file).
fn parent_is_no_folder(looked: &io::Error) -> bool {
    is_refusal(looked) || looked.kind() == io::ErrorKind::NotADirectory
}

impl RemoteFs for FtpFs {
    site_identity!();

    fn can_move(&self) -> bool {
        self.site.learned.can_move()
    }

    /// `STOR` carries no mode: a file is made with the server's own defaults and is private only once the mode is set.
    fn creates_private(&self) -> bool {
        false
    }

    /// `Some(false)` once the server has said that it does not do `SITE CHMOD`; `None` before.
    fn can_set_mode(&self) -> Option<bool> {
        self.site.learned.no_chmod().then_some(false)
    }

    fn move_refusal(&self) -> &'static str {
        if self.site.learned.exact() {
            MOVE_NEEDS_SECURE
        } else {
            MOVE_NEEDS_EXACT
        }
    }

    fn read_dir(&self, dir: &RemotePath, cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
        self.run(|lease| list(lease, dir, cancel, false).map_err(|error| refine_missing(lease, dir, error)))
            .map(|listing| listing.entries)
    }

    fn stat(&self, path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        self.run(|lease| look::stat(lease, path))
    }

    fn lstat(&self, path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        self.run(|lease| look::look(lease, path).map(|found| found.map(|found| found.meta)))
    }

    fn read_link(&self, path: &RemotePath) -> io::Result<String> {
        self.run(|lease| look::read_link(lease, path))
    }

    fn open_read(&self, path: &RemotePath) -> io::Result<Box<dyn RemoteReader>> {
        reader::open(self, path)
    }

    fn realpath(&self, path: &RemotePath) -> io::Result<RemotePath> {
        self.run(|lease| realpath::realpath(lease, path))
    }

    fn remove_file(&self, path: &RemotePath) -> io::Result<()> {
        change::remove(self, path, false)
    }

    fn remove_dir(&self, path: &RemotePath) -> io::Result<()> {
        change::remove(self, path, true)
    }

    fn create_new(&self, path: &RemotePath, _mode: u32) -> io::Result<Box<dyn RemoteWriter>> {
        change::create_new(self, path)
    }

    fn rename(&self, from: &RemotePath, to: &RemotePath) -> io::Result<()> {
        change::rename(self, from, to)
    }

    fn make_dir(&self, path: &RemotePath, mode: u32) -> io::Result<()> {
        change::make_dir(self, path, mode)
    }

    fn set_folder_meta(&self, path: &RemotePath, mode: u32, modified_s: Option<u32>) -> io::Result<()> {
        change::set_folder_meta(self, path, mode, modified_s)
    }

    fn discard_file(&self, path: &RemotePath) -> io::Result<()> {
        change::remove_later(&self.site, path.clone());

        Ok(())
    }
}
