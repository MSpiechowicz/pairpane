//! FTP and FTPS sites: browsing and downloading from a server that speaks FTP, behind the same `RemoteFs` as SFTP.
//!
//! - FTPS is explicit (`AUTH TLS`, `PBSZ 0`, `PROT P`: the sign-in and the data are encrypted) and the default; plain FTP
//!   is only used when the user chose it. A server that cannot do TLS is never talked to in the clear in place of FTPS, and
//!   a certificate the system does not trust is refused (see [`tls`]).
//! - A site keeps up to [`MAX_CONNECTIONS`] control connections (a listing or a download holds one until it ends; FTP has
//!   one transfer at a time on a connection). They open when needed, with the sign-in the user gave, and close when idle
//!   (see [`site`]).
//! - Listings are read by [`listing`] with limits of its own, line by line: `MLSD` when the server offers it (see
//!   [`mlsx`]), `LIST` otherwise (see [`ls`]). What a server sends is never trusted to be well formed.
//! - A socket that timed out is never used again (on Windows a read that timed out may have left the socket in an unknown
//!   state), and neither is a connection that left a transfer unfinished.
//! - Errors have fixed texts (see [`error`]): never the server's own words, host, user, password or a path.
//!
//! Not supported: implicit FTPS (port 990), active mode, a proxy, client certificates, changing the server (a later
//! change of this package) and names in an encoding other than UTF-8.

mod conn;
mod error;
mod fs;
mod hooks;
mod listing;
mod look;
mod ls;
mod mlsx;
mod open;
mod reader;
mod signin;
mod site;
mod target;
mod time;
mod tls;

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
pub(crate) use site::FtpSite;
pub(crate) use target::{FtpTarget, check};

use crate::names::MAX_NAME_BYTES;
use crate::sftp::MAX_ENTRIES;

/// The port of an FTP server when none is given.
pub(crate) const FTP_PORT: u16 = 21;

/// The most control connections one site holds open at once.
pub(crate) const MAX_CONNECTIONS: usize = 3;

/// What a listing from a server may take, so that a faulty or hostile one cannot hang the app or fill its memory.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// The longest line taken; a longer one is skipped to its end.
    pub(crate) line: usize,
    /// The most bytes of one listing, the skipped lines included.
    pub(crate) listing: u64,
    /// The most entries of one listing.
    pub(crate) entries: usize,
    /// The most bytes of names of one listing.
    pub(crate) name_bytes: usize,
}

impl Limits {
    pub(crate) const STANDARD: Self = Self {
        line: 8 * 1024,
        listing: 256 * 1024 * 1024,
        entries: MAX_ENTRIES,
        name_bytes: MAX_NAME_BYTES,
    };
}
