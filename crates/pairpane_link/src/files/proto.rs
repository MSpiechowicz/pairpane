//! The messages of the files protocol, all JSON.
//!
//! A request is one JSON frame on a stream of its own; the answer comes back on the same stream. No path of this
//! computer, no target of a link, no owner and no text of the system is ever in an answer: an error is one of the kinds
//! of [`WireError`] and the side that receives it has a fixed text for each.
//!
//! - `readDir`: pages `{"entries":[…]}`, then `{"end":null}`.
//! - `stat`, `lstat`: `{"meta":{…}}`, or `{"meta":null}` when it is not there (`stat` of a link is `null`: a link is
//!   never followed).
//! - `read`: `{"opened":{"meta":{…}}}`, then frames of raw bytes, then `{"end":{"bytes":n,"blake3":"…","meta":{…}}}` with
//!   the BLAKE3 of the bytes sent (from `offset` to the end) and what the file is at the end.
//! - `realpath`: `{"path":"/…"}`, the path as it is when no link is on it (`notFound` when it is not there, `invalidInput`
//!   when a link is on it).
//! - `mkdir`, `rmdir`, `remove`, `rename` (in the same folder, never replacing) and `setFolderMeta`: `{"done":{}}`.
//! - `create`: an upload, `{"created":{}}`, then frames of raw bytes from the asking side, then its
//!   `{"finish":{"bytes":n,"blake3":"…","mode":m,"modified":s,"sync":b}}` with the end of its half of the stream, and
//!   `{"written":{"meta":{…},"metaSet":b,"synced":b}}` (see [`UploadMessage`]). Whatever ends the upload any other way
//!   removes the file.
//! - `upload`: a `create` that can be taken up again after the connection is lost. The answer is
//!   `{"uploading":{"token":"<32 lowercase hexadecimal digits>"}}` in place of `created`, and then, on the half of the stream
//!   that the device answers on, `{"have":n}` whenever a good part of the file is on the disk (and when all that was sent is):
//!   `n` is how many bytes of the file, from its start and in order, the device has written, and the hash it checks at the end
//!   covers exactly those. The asking side keeps what it has sent and is not told written, and sends no more than 8 MiB of it.
//!   The rest is as for `create`. When the connection is lost (and not closed on purpose, or the stream reset, or an error said)
//!   the device keeps the file for a minute, under the token and the asking device, and removes it when that device is unpaired,
//!   what it may reach is changed or the Inbox is, and when the service ends.
//! - `resume`: `{"op":"resume","path":…,"token":…}` on a new connection of the same device takes that file up again, for the
//!   same path and the same grant, which are looked at before a byte is written: `{"resumed":{"have":n}}`, and then the frames
//!   from byte `n` on, `have` messages, the `finish` message with the length and hash of the whole file, and `written`, as for
//!   `upload`. `notFound` when the device has no file for it under the token (never made, whole, gone, or another device's),
//!   `busy` when the token is in use on a connection (the device may not have seen the old one lost yet: try again). The file
//!   is removed when the path is not the same or the device may not write there.
//! - any of them may be an `{"error":kind}` instead, at any point, which ends the answer.
//!
//! A server that has these requests never answers `unsupported` to one: that is how an older Pairpane, which does not know
//! them, answers, and the asking side takes it for that. A Pairpane that has `create` and not `upload` is told from one that
//! has neither by what it answers `create`.

use std::io;

use pairpane_core::vfs::{RemoteKind, RemoteMeta};
use serde::{Deserialize, Serialize};

use super::error::fail;
use super::token::Token;

/// What a request asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Request {
    ReadDir {
        path: String,
    },
    Stat {
        path: String,
    },
    Lstat {
        path: String,
    },
    Read {
        path: String,
        offset: u64,
    },
    Realpath {
        path: String,
    },
    Mkdir {
        path: String,
        mode: u32,
    },
    Rmdir {
        path: String,
    },
    Remove {
        path: String,
    },
    /// `to` is the new name in the folder the item is in.
    Rename {
        path: String,
        to: String,
    },
    SetFolderMeta {
        path: String,
        mode: u32,
        modified: Option<u32>,
    },
    Create {
        path: String,
    },
    Upload {
        path: String,
    },
    Resume {
        path: String,
        token: Token,
    },
}

impl Request {
    /// The path the request is about.
    pub(super) fn path(&self) -> &str {
        match self {
            Self::ReadDir { path }
            | Self::Stat { path }
            | Self::Lstat { path }
            | Self::Read { path, .. }
            | Self::Realpath { path }
            | Self::Mkdir { path, .. }
            | Self::Rmdir { path }
            | Self::Remove { path }
            | Self::Rename { path, .. }
            | Self::SetFolderMeta { path, .. }
            | Self::Create { path }
            | Self::Upload { path }
            | Self::Resume { path, .. } => path,
        }
    }

    /// Whether an older Pairpane does not know the request (which is why it answers it `unsupported`).
    #[cfg(test)]
    pub(super) fn is_newer(&self) -> bool {
        !matches!(
            self,
            Self::ReadDir { .. } | Self::Stat { .. } | Self::Lstat { .. } | Self::Read { .. }
        )
    }

    /// The request in a frame's payload. An `op` that is not known is [`WireError::Unsupported`], anything else that does
    /// not fit the shape of a request is [`WireError::InvalidInput`].
    pub(super) fn parse(bytes: &[u8]) -> Result<Self, WireError> {
        let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| WireError::InvalidInput)?;

        let known = matches!(
            value.get("op").and_then(serde_json::Value::as_str),
            Some(
                "readDir"
                    | "stat"
                    | "lstat"
                    | "read"
                    | "realpath"
                    | "mkdir"
                    | "rmdir"
                    | "remove"
                    | "rename"
                    | "setFolderMeta"
                    | "create"
                    | "upload"
                    | "resume"
            )
        );
        if value.get("op").is_some() && !known {
            return Err(WireError::Unsupported);
        }

        serde_json::from_value(value).map_err(|_| WireError::InvalidInput)
    }
}

/// Why a request failed, the only things that go over the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum WireError {
    NotFound,
    PermissionDenied,
    InvalidInput,
    NotAFile,
    NotAFolder,
    Unsupported,
    Busy,
    Other,
    AlreadyExists,
    NotEmpty,
    /// The folder is shared to read from only.
    ReadOnly,
    /// The folder takes new files and folders only, and the item is not one this device made.
    DropBox,
    NoSpace,
    /// The bytes of an upload were not the ones its end said.
    Damaged,
}

impl WireError {
    /// The kind of an error that was made here.
    pub(super) fn of(error: &io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::NotFound,
            io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            io::ErrorKind::InvalidInput => Self::InvalidInput,
            io::ErrorKind::Unsupported => Self::Unsupported,
            io::ErrorKind::NotADirectory => Self::NotAFolder,
            io::ErrorKind::IsADirectory => Self::NotAFile,
            io::ErrorKind::QuotaExceeded | io::ErrorKind::ResourceBusy => Self::Busy,
            _ => Self::Other,
        }
    }

    /// The kind of an error of a change that was made here. What `of` says for a read, with what a change adds; it is never
    /// `Unsupported`, which is what a server that does not know the request answers.
    pub(super) fn of_write(error: &io::Error) -> Self {
        use io::ErrorKind::{
            AlreadyExists, DirectoryNotEmpty, FileTooLarge, QuotaExceeded, ReadOnlyFilesystem, StorageFull,
        };

        match error.kind() {
            AlreadyExists => Self::AlreadyExists,
            DirectoryNotEmpty => Self::NotEmpty,
            StorageFull | QuotaExceeded | FileTooLarge => Self::NoSpace,
            ReadOnlyFilesystem => Self::ReadOnly,
            io::ErrorKind::Unsupported => Self::Other,
            _ => Self::of(error),
        }
    }

    /// The error a caller gets for it: a fixed text, never the peer's.
    pub(super) fn to_io(self) -> io::Error {
        match self {
            Self::NotFound => fail(io::ErrorKind::NotFound, "it does not exist on the device"),
            Self::PermissionDenied => fail(io::ErrorKind::PermissionDenied, "the device does not allow this"),
            Self::InvalidInput => fail(io::ErrorKind::InvalidInput, "the device refused this path"),
            Self::NotAFile => fail(io::ErrorKind::InvalidInput, "that is not a file"),
            Self::NotAFolder => fail(io::ErrorKind::NotADirectory, "that is not a folder"),
            Self::Unsupported => fail(io::ErrorKind::Unsupported, "the device does not support this"),
            Self::Busy => fail(io::ErrorKind::ResourceBusy, "the device is busy; try again"),
            Self::Other => fail(io::ErrorKind::Other, "the device could not do it"),
            Self::AlreadyExists => fail(
                io::ErrorKind::AlreadyExists,
                "something with that name is already on the device",
            ),
            Self::NotEmpty => fail(
                io::ErrorKind::DirectoryNotEmpty,
                "the folder on the device is not empty",
            ),
            Self::ReadOnly => fail(
                io::ErrorKind::PermissionDenied,
                "this folder of the device is read-only",
            ),
            Self::DropBox => fail(
                io::ErrorKind::PermissionDenied,
                "the device's Inbox only takes new files and folders",
            ),
            Self::NoSpace => fail(io::ErrorKind::StorageFull, "the device is out of space"),
            Self::Damaged => fail(io::ErrorKind::InvalidData, "the file arrived damaged on the device"),
        }
    }
}

/// What an answer says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Message {
    Entries(Vec<WireEntry>),
    Meta(Option<WireMeta>),
    Opened {
        meta: WireMeta,
    },
    End(Option<Trailer>),
    Error(WireError),
    /// A path, as the device spells it.
    Path(String),
    /// A change was made.
    Done {},
    /// The file of an upload is made, and the bytes are taken.
    Created {},
    /// The file of an upload that can be taken up again is made, and the bytes are taken: the token it is asked for by.
    Uploading {
        token: Token,
    },
    /// The device has written this many bytes of the file of an upload that can be taken up again.
    Have(u64),
    /// The file of an upload is taken up again, with this many bytes written.
    Resumed {
        have: u64,
    },
    /// The file of an upload is whole and in its place: what it is, and what could be done to it.
    Written {
        meta: WireMeta,
        meta_set: bool,
        synced: bool,
    },
}

/// What the asking side says on the stream of an upload after the frames of bytes: that it has sent them all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum UploadMessage {
    Finish(UploadEnd),
}

/// How an upload ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UploadEnd {
    /// How many bytes were sent.
    pub(super) bytes: u64,
    /// The BLAKE3 of those bytes, as 64 hexadecimal digits.
    pub(super) blake3: String,
    /// The permission bits to give the file (the lowest nine are used).
    pub(super) mode: u32,
    /// The time of last modification to give it, in seconds since the Unix epoch.
    pub(super) modified: Option<u32>,
    /// Whether the file is flushed to the disk before it is answered.
    pub(super) sync: bool,
}

/// What closes a read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Trailer {
    /// How many bytes of the file were sent.
    pub(super) bytes: u64,
    /// The BLAKE3 of those bytes, as 64 hexadecimal digits.
    pub(super) blake3: String,
    /// What the file is when the last byte was read.
    pub(super) meta: WireMeta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum WireKind {
    Dir,
    File,
    Link,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct WireMeta {
    pub(super) kind: WireKind,
    pub(super) size: u64,
    pub(super) modified: Option<i64>,
    pub(super) mode: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct WireEntry {
    pub(super) name: String,
    pub(super) meta: WireMeta,
}

impl From<RemoteMeta> for WireMeta {
    fn from(meta: RemoteMeta) -> Self {
        Self {
            kind: match meta.kind {
                RemoteKind::Dir => WireKind::Dir,
                RemoteKind::File => WireKind::File,
                RemoteKind::Link => WireKind::Link,
                RemoteKind::Other => WireKind::Other,
            },
            size: meta.size,
            modified: meta.modified_ms,
            mode: meta.mode,
        }
    }
}

impl From<WireMeta> for RemoteMeta {
    fn from(meta: WireMeta) -> Self {
        Self {
            kind: match meta.kind {
                WireKind::Dir => RemoteKind::Dir,
                WireKind::File => RemoteKind::File,
                WireKind::Link => RemoteKind::Link,
                WireKind::Other => RemoteKind::Other,
            },
            size: if meta.kind == WireKind::Dir { 0 } else { meta.size },
            modified_ms: meta.modified,
            mode: meta.mode,
        }
    }
}
