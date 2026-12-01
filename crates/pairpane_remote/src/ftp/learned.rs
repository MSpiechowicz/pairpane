//! What a site has found out about its server that decides what it may do: whether the file facts it gives are exact and the
//! connection is encrypted (a move needs both) and whether it keeps a file's mode.

use std::sync::atomic::{AtomicBool, Ordering};

/// The findings of a site, shared by its connections. They only change one way, and a stale read costs a refusal at worst.
pub(super) struct Learned {
    exact: AtomicBool,
    /// The site is FTPS: every connection of a site is, or none is.
    secure: bool,
    no_chmod: AtomicBool,
}

impl Learned {
    /// For a site whose first connection tells exact facts or does not (see [`FtpConn::exact`](super::conn::FtpConn)), and
    /// is encrypted or is not.
    pub(super) fn new(first_exact: bool, secure: bool) -> Self {
        Self {
            exact: AtomicBool::new(first_exact),
            secure,
            no_chmod: AtomicBool::new(false),
        }
    }

    /// The server tells a file's exact size and time (`MLST` with both facts): taken from the first connection, and lost
    /// when a later one lacks it (a server that has it on one connection and not on another cannot be told by).
    pub(super) fn exact(&self) -> bool {
        self.exact.load(Ordering::Relaxed)
    }

    /// A move is allowed: the facts are exact and the connection is encrypted. What the facts say over a connection that
    /// anyone on the way can change decides nothing about the original that is removed after them.
    pub(super) fn can_move(&self) -> bool {
        self.exact() && self.secure
    }

    /// A connection that was opened later does not tell exact facts.
    pub(super) fn lacks_exact(&self) {
        self.exact.store(false, Ordering::Relaxed);
    }

    /// The server does not do `SITE CHMOD` (it said so once): no mode is asked of it again.
    pub(super) fn no_chmod(&self) -> bool {
        self.no_chmod.load(Ordering::Relaxed)
    }

    pub(super) fn set_no_chmod(&self) {
        self.no_chmod.store(true, Ordering::Relaxed);
    }
}
