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
//! - any of them may be an `{"error":kind}` instead, at any point, which ends the answer.

use std::io;

use pairpane_core::vfs::{RemoteKind, RemoteMeta};
use serde::{Deserialize, Serialize};

use super::error::fail;

/// What a request asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Request {
    ReadDir { path: String },
    Stat { path: String },
    Lstat { path: String },
    Read { path: String, offset: u64 },
}

impl Request {
    /// The path the request is about.
    pub(super) fn path(&self) -> &str {
        match self {
            Self::ReadDir { path } | Self::Stat { path } | Self::Lstat { path } | Self::Read { path, .. } => path,
        }
    }

    /// The request in a frame's payload. An `op` that is not known is [`WireError::Unsupported`], anything else that does
    /// not fit the shape of a request is [`WireError::InvalidInput`].
    pub(super) fn parse(bytes: &[u8]) -> Result<Self, WireError> {
        let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| WireError::InvalidInput)?;

        let known = matches!(
            value.get("op").and_then(serde_json::Value::as_str),
            Some("readDir" | "stat" | "lstat" | "read")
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
        }
    }
}

/// What an answer says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Message {
    Entries(Vec<WireEntry>),
    Meta(Option<WireMeta>),
    Opened { meta: WireMeta },
    End(Option<Trailer>),
    Error(WireError),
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
