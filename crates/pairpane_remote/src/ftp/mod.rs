//! FTP and FTPS sites: browsing, downloading, uploading and changing a server that speaks FTP, behind the same `RemoteFs` as
//! SFTP.
//!
//! - FTPS is explicit (`AUTH TLS`, `PBSZ 0`, `PROT P`: the sign-in and the data are encrypted) and the default; plain FTP
//!   is only used when the user chose it. A server that cannot do TLS is never talked to in the clear in place of FTPS, and
//!   a certificate the system does not trust is refused (see [`tls`]).
//! - A site keeps up to [`MAX_CONNECTIONS`] control connections (a listing, a download or an upload holds one until it ends;
//!   FTP has one transfer at a time on a connection). They open when needed, with the sign-in the user gave, and close when idle
//!   (see [`site`]).
//! - Listings are read by [`listing`] with limits of its own, line by line: `MLSD` when the server offers it (see
//!   [`mlsx`]), `LIST` otherwise (see [`ls`]). What a server sends is never trusted to be well formed.
//! - Nothing waits for a server without end, however slowly it answers: a socket's limit is one read's, so the opening of a
//!   connection, each exchange on the control connection and each listing also have a deadline on the clock, which shuts
//!   the connection down when it passes (see [`watch`]); closing a site shuts down the connections in use. The wait for the
//!   turn to connect is limited too: when it runs out the others that connect are busy (`QuotaExceeded`, which the app
//!   shows as busy), which is not a server that was slow.
//! - Uploads, renames, new folders and removals work as on SFTP (see [`writer`], [`change`] and [`attrs`]): a file is stored
//!   under a name that was looked at first (FTP has no exclusive create), ended in order and checked against the size the
//!   server says it holds, and given its mode (`SITE CHMOD`) and time (`MFMT`) where the server has them. What the protocol
//!   cannot do is a residual on [`RemoteFs`](pairpane_core::vfs::RemoteFs). `realpath` is `CWD` and `PWD` (see
//!   [`realpath`]).
//! - A move, to or from a server, is only allowed when the server has `MLST` with its size and time facts and the site is FTPS
//!   (see [`learned`]): the original is removed after the sizes and times are compared, which only `MLST` tells exactly,
//!   and what is compared over a connection that is not encrypted can be changed on the way. Without either, a copy works and
//!   a move is refused (with the words of the one that is missing).
//! - A listing over FTPS must end with the closing message of the TLS of its data connection (`close_notify`): one that ends
//!   without it may have been cut, and an entry that it ends with could be a name that was cut short, so it fails. A server that
//!   closes its data connection without that message cannot be listed, which is a change from before uploads were supported.
//! - A socket that timed out is never used again (on Windows a read that timed out may have left the socket in an unknown
//!   state), and neither is a connection that left a transfer unfinished.
//! - Errors have fixed texts (see [`error`]): never the server's own words, host, user, password or a path.
//!
//! Not supported: implicit FTPS (port 990), active mode, a proxy, client certificates, resuming a transfer and names in an
//! encoding other than UTF-8.

mod attrs;
mod change;
mod close;
mod conn;
mod error;
mod fs;
mod hooks;
mod learned;
mod lease;
mod listing;
mod look;
mod ls;
mod mlsx;
mod open;
mod poll;
mod reader;
mod realpath;
mod signin;
mod site;
mod target;
mod time;
mod tls;
mod watch;
#[cfg(windows)]
mod win_cancel;
mod writer;

#[cfg(test)]
mod error_tests;
#[cfg(test)]
mod lines_tests;
#[cfg(test)]
mod listing_tests;
#[cfg(test)]
mod target_tests;

pub(crate) use fs::FtpFs;
pub(crate) use hooks::Hooks;
pub(crate) use open::connect;
#[cfg(test)]
pub(crate) use reader::FORCE_CUT;
pub(crate) use site::FtpSite;
pub(crate) use target::{FtpTarget, check};

use std::time::Duration;

use crate::names::MAX_NAME_BYTES;
use crate::sftp::MAX_ENTRIES;

/// The port of an FTP server when none is given.
pub(crate) const FTP_PORT: u16 = 21;

/// The most control connections one site holds open at once.
pub(crate) const MAX_CONNECTIONS: usize = 3;

/// How long a listing may take altogether: a server that sends it slowly enough never trips the limit of a read, so the
/// clock ends it (see [`watch`]).
const LISTING_TIME: Duration = Duration::from_secs(5 * 60);

/// How long a connection limit that a server's `421` lowered stays before the site tries one connection more.
const RECOVER_AFTER: Duration = Duration::from_secs(60);

/// What a listing from a server may take, so that a faulty or hostile one cannot hang the app or fill its memory (and how
/// long a site waits before it tries a connection that a server refused).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// The longest line taken; a longer one is skipped to its end.
    pub(crate) line: usize,
    /// The most bytes of one listing, the skipped lines included.
    pub(crate) listing: u64,
    /// The most entries of one listing.
    pub(crate) entries: usize,
    /// The most bytes of names of one listing, and of where its links lead.
    pub(crate) name_bytes: usize,
    /// The most time one listing takes, from the first byte to the last.
    pub(crate) listing_time: Duration,
    /// How long a lowered limit of connections lasts before one more is tried.
    pub(crate) recover: Duration,
}

impl Limits {
    pub(crate) const STANDARD: Self = Self {
        line: 8 * 1024,
        listing: 256 * 1024 * 1024,
        entries: MAX_ENTRIES,
        name_bytes: MAX_NAME_BYTES,
        listing_time: LISTING_TIME,
        recover: RECOVER_AFTER,
    };
}
