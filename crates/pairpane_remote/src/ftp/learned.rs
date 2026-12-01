//! What a site has found out about its server that decides what it may do: whether the file facts it gives are exact (a move
//! needs them) and whether it keeps a file's mode.

use std::sync::atomic::{AtomicBool, Ordering};

/// The findings of a site, shared by its connections. They only change one way, and a stale read costs a refusal at worst.
pub(super) struct Learned {
    exact: AtomicBool,
    no_chmod: AtomicBool,
}

impl Learned {
    /// For a site whose first connection has `MLST` or has not.
    pub(super) fn new(first_has_mlst: bool) -> Self {
        Self {
            exact: AtomicBool::new(first_has_mlst),
            no_chmod: AtomicBool::new(false),
        }
    }

    /// The server tells a file's exact size and time (`MLST`): what a move needs. Taken from the first connection, and lost
    /// when a later one lacks it (a server that has it on one connection and not on another cannot be told by).
    pub(super) fn exact(&self) -> bool {
        self.exact.load(Ordering::Relaxed)
    }

    /// A connection that was opened later has no `MLST`.
    pub(super) fn lacks_mlst(&self) {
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
