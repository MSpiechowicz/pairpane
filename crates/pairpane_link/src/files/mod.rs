//! Browsing, copying and changing the files of a paired device over the link: a request and answer protocol of its own
//! on QUIC streams (ALPN [`FILES_ALPN`]).
//!
//! This computer answers ([`serve`]): a paired device sees the roots it was granted (`Inbox`, the folders the user shared
//! with it, or with full access `Home` and the whole disk), looked at again for every request; a link below a root is
//! shown and never followed. It may change what a root allows ([`access::Rights`]): the folders shared as writable and,
//! under full access, `Home` and the disk, as the user does; the Inbox is a drop box, which takes new files and folders and
//! lets the device that made them change them, and nothing else. The asking side ([`DeviceSite`]) is a
//! [`RemoteFs`](pairpane_core::vfs::RemoteFs), so a pane lists a device like a server, a copy reads from it, and an upload,
//! a rename, a deletion and a new folder work on it as on any other server; the bytes that go either way are checked
//! against a BLAKE3 sent after them.
//!
//! The wire is described in [`proto`] and [`frame`].

mod access;
mod bridge;
mod client;
mod client_fs;
mod client_write;
mod error;
pub(crate) mod frame;
mod guarded;
#[cfg(test)]
mod hostile;
mod made;
mod parked;
mod proto;
mod reader;
mod serve;
mod serve_read;
mod serve_receive;
mod serve_upload;
mod serve_write;
mod slots;
mod space;
mod taken;
mod token;
mod upload_task;
mod writer;
mod writer_pump;
mod writer_resume;

#[cfg(test)]
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
#[cfg(test)]
use std::sync::{Arc, Mutex};

pub use client::DeviceSite;
pub(crate) use guarded::MAX_BLOCKING_PER_DEVICE;
#[cfg(test)]
pub(crate) use hostile::Flood;
pub(crate) use made::Made;
#[cfg(test)]
pub(crate) use parked::NO_THREAD;
pub(crate) use parked::{Gone, Parking};
pub(crate) use serve::{serve_files, until_unpaired};
pub(crate) use slots::SlotGuard;
pub use slots::Slots;
pub(crate) use space::Reserved;
#[cfg(test)]
pub(crate) use space::floor;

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
    /// The requests that change something, and `realpath`, are answered `unsupported`, as an older Pairpane does.
    pub old_device: AtomicBool,
    /// The task that writes the file of an upload does not write while this is set (a disk that hangs).
    pub hang_write: Arc<AtomicBool>,
    /// How many milliseconds an upload may wait for the next frame, instead of the usual limit; 0 for the usual.
    pub upload_stall_ms: AtomicU64,
    /// An upload is answered as one whose file did not take the permissions and the time it was given.
    pub meta_not_set: AtomicBool,
    /// The free space of the disk, in bytes, that an upload sees instead of the real one; 0 for the real one.
    pub free_space: AtomicU64,
    /// An upload is held back after the message that ends it, until this is cleared (an end that is slow to arrive).
    pub hold_end: AtomicBool,
    /// How many milliseconds an upload that was cut off waits for its device, instead of a minute; 0 for the usual.
    pub park_window_ms: AtomicU64,
    /// `upload` and `resume` are answered `unsupported`, as a Pairpane that has `create` and nothing newer does.
    pub no_resume: AtomicBool,
    /// How many `upload` and `resume` requests were asked of this device.
    pub uploads_asked: AtomicUsize,
    /// How many milliseconds the next frame of an upload that can be taken up again is not taken, and nothing is said
    /// to the device meanwhile: a stream that went silent without being closed (the network went away, or the other
    /// side stopped reading), while the connection is alive. Cleared (to 0) when it acts.
    pub black_hole_ms: AtomicU64,
    /// How many milliseconds the first message of the next upload answer is held back, after its file is made (a device
    /// that is slow to answer, with the file taken up). Cleared (to 0) when it acts.
    pub delay_first_ms: AtomicU64,
    /// A resume is answered, and then the connection is cut and the upload parked, every time: a device that takes an
    /// upload up and drops it again.
    pub cut_after_resume: AtomicBool,
    /// An upload whose connection was lost is held, as its file is about to be parked, while this is set.
    pub hang_park: Arc<AtomicBool>,
    /// The endpoint is not closed by the end of the service while this is set (peers that are slow to answer).
    pub hang_close: AtomicBool,
}
