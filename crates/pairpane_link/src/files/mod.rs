//! Browsing and copying the files of a paired device over the link: a request and answer protocol of its own on QUIC
//! streams (ALPN [`FILES_ALPN`]), read-only.
//!
//! This computer answers ([`serve`]): a paired device sees the roots it was granted (`Inbox`, the folders the user shared
//! with it, or with full access `Home` and the whole disk), looked at again for every request; a link below a root is
//! shown and never followed. The asking side ([`DeviceSite`]) is a [`RemoteFs`](pairpane_core::vfs::RemoteFs), so a pane
//! lists a device like a server and a copy reads from it, the bytes checked against a BLAKE3 sent after them.
//!
//! The wire is described in [`proto`] and [`frame`].

mod access;
mod bridge;
mod client;
mod error;
mod frame;
mod guarded;
#[cfg(test)]
mod hostile;
mod proto;
mod reader;
mod serve;
mod serve_read;
mod slots;
mod taken;

#[cfg(test)]
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
#[cfg(test)]
use std::sync::{Arc, Mutex};

pub use client::DeviceSite;
pub(crate) use guarded::MAX_BLOCKING_PER_DEVICE;
#[cfg(test)]
pub(crate) use hostile::Flood;
pub(crate) use serve::serve_files;
pub use slots::Slots;

#[cfg(test)]
pub(crate) use client::Limits;
#[cfg(test)]
pub(crate) use taken::Caps;

/// The ALPN of the files protocol.
pub const FILES_ALPN: &[u8] = b"pairpane/files/1";

/// What a test changes in the answers of a device, to see how the other side deals with it.
#[cfg(test)]
#[derive(Default)]
pub struct Hooks {
    /// The request is read and never answered.
    pub stall: AtomicBool,
    /// A read is opened and then never goes on.
    pub stall_data: AtomicBool,
    /// The first byte of every frame of file bytes is changed after the hash is made.
    pub corrupt: AtomicBool,
    /// The task that reads a file does not start to read while this is set (a disk that hangs).
    pub hang_read: Arc<AtomicBool>,
    /// How many milliseconds the next piece of a file is waited for, instead of the usual limit; 0 for the usual.
    pub piece_wait_ms: AtomicU64,
    /// The calls that read the files of a root (a listing, a look, opening a file) do not return while this is set (a disk
    /// that hangs), and they cannot be stopped.
    pub hang_files: Arc<AtomicBool>,
    /// The task that reads a file is stuck in the system and does not stop when the answer is given up, while this is set.
    pub stuck_read: Arc<AtomicBool>,
    /// How many milliseconds a call that blocks is waited for, instead of the usual limit; 0 for the usual.
    pub blocking_wait_ms: AtomicU64,
    /// How many roots were opened to look at them, for all the requests so far.
    pub roots_checked: AtomicUsize,
    /// A listing is answered with this instead of the folder.
    pub flood: Mutex<Option<hostile::Flood>>,
}
