//! The errors of the files protocol: always an `io::Error` with a fixed text, as the other remote sites give. A text never
//! holds a path, a name or anything the other device sent, and the kind says what happened.

use std::io;

/// An error of `kind` with a text that is the same every time.
pub(super) fn fail(kind: io::ErrorKind, text: &'static str) -> io::Error {
    io::Error::new(kind, text)
}

/// The connection is gone: the next call may open it again.
pub(super) fn lost() -> io::Error {
    fail(
        io::ErrorKind::ConnectionAborted,
        "the connection to the device was lost",
    )
}

/// What a read of a stream that was reset with [`STREAM_PARK`](super::frame::STREAM_PARK) carries, so it is told from any other
/// reset.
#[derive(Debug)]
struct StreamParked;

impl std::fmt::Display for StreamParked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the device stopped answering")
    }
}

impl std::error::Error for StreamParked {}

/// The other side reset the stream to say that it goes on with the file on another stream, and wants it kept: the kind
/// is that of any other reset.
pub(super) fn stream_parked() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionReset, StreamParked)
}

/// Whether `error` is [`stream_parked`].
pub(super) fn is_stream_parked(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<StreamParked>())
}

/// A step took longer than its limit.
pub(super) fn timed_out() -> io::Error {
    fail(io::ErrorKind::TimedOut, "the device did not answer in time")
}

/// The caller asked to stop a call that was waiting for the device.
pub(super) fn cancelled() -> io::Error {
    fail(io::ErrorKind::Interrupted, "the read was cancelled")
}

/// The site was closed, or the service that runs it was shut down.
pub(super) fn closed() -> io::Error {
    fail(io::ErrorKind::NotConnected, "the connection to the device is closed")
}

/// The device sent something that is not part of the protocol.
pub(super) fn unexpected() -> io::Error {
    fail(io::ErrorKind::InvalidData, "the device sent something unexpected")
}

/// What was read does not match the hash the device sent after it.
pub(super) fn damaged() -> io::Error {
    fail(io::ErrorKind::InvalidData, "the file arrived damaged")
}

/// The device does not have this one paired (or has it paired no more).
pub(super) fn not_paired() -> io::Error {
    fail(
        io::ErrorKind::PermissionDenied,
        "the device does not have this computer paired",
    )
}

/// The device answers hello but does not speak the files protocol: its Pairpane is older.
pub(super) fn needs_update() -> io::Error {
    fail(
        io::ErrorKind::Unsupported,
        "update Pairpane on that device to browse its files",
    )
}

/// The words of the refusal of a change (and of a move) to a device whose Pairpane does not know how to take them.
pub(super) const UPDATE_TO_CHANGE: &str = "update Pairpane on that device to change its files";

/// What an error of the kind `Unsupported` carries when it says the device is an older Pairpane, so it is told from any
/// other.
#[derive(Debug)]
struct OldDevice;

impl std::fmt::Display for OldDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(UPDATE_TO_CHANGE)
    }
}

impl std::error::Error for OldDevice {}

/// The device answers files requests but not the ones that change them: its Pairpane is older.
pub(super) fn needs_update_to_change() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, OldDevice)
}

/// Whether `error` is [`needs_update_to_change`].
pub(super) fn is_old_device(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<OldDevice>())
}

/// The device made the file whole but did not give it the permissions or the time.
pub(super) fn meta_not_set() -> io::Error {
    fail(io::ErrorKind::Other, "the device did not take the permissions or time")
}

/// The device could not be reached.
pub(super) fn unreachable() -> io::Error {
    fail(io::ErrorKind::NotConnected, "the device could not be reached")
}

/// A cap on the entries of a listing was passed.
pub(super) fn too_many() -> io::Error {
    fail(io::ErrorKind::InvalidData, "the folder has too many entries")
}

/// The names of a listing add up to more than is taken.
pub(super) fn too_large() -> io::Error {
    fail(io::ErrorKind::Other, "the folder is too large to list")
}

/// The device has as many connections (or calls under way) from this computer as it allows. The kind is `ResourceBusy`,
/// which the app tells from `QuotaExceeded`, the kind of its own limit on the sites that are open.
pub(super) fn busy() -> io::Error {
    fail(
        io::ErrorKind::ResourceBusy,
        "the device has too many connections from this computer open",
    )
}

/// An upload that was cut off by a lost connection could not be taken up again: the device no longer has the file, or what it
/// has is not what was sent. The kind is that of a lost connection, which is what the caller of the upload sees.
pub(super) fn not_resumed() -> io::Error {
    fail(
        io::ErrorKind::ConnectionAborted,
        "the connection to the device was lost and the upload could not be taken up again",
    )
}
