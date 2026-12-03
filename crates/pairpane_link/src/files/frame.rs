//! The frames of the files protocol: `[type: u8][length: u32 big-endian][payload]`. A `J` frame holds one JSON message,
//! a `D` frame raw bytes of a file (1 to [`MAX_DATA`]). The length is checked against the limit of the kind of frame
//! before anything is allocated, so a peer cannot make this side take memory by claiming a long frame.
//!
//! The reads here have no time limit of their own: the caller wraps each in the limit that fits what it waits for.

use std::io;

use iroh::endpoint::{ReadError, ReadExactError, RecvStream, SendStream, VarInt, WriteError};
use serde::Serialize;

use super::error::{fail, lost, stream_parked};

/// The type byte of a JSON frame.
pub(crate) const JSON: u8 = b'J';
/// The type byte of a frame of file bytes.
pub(crate) const DATA: u8 = b'D';

/// The bytes before a payload: the type and the length.
pub(super) const HEADER: usize = 5;

/// The longest request.
pub(super) const MAX_REQUEST: usize = 16 * 1024;
/// The longest page of a listing.
pub(super) const MAX_PAGE: usize = 1024 * 1024;
/// The longest of every other JSON message.
pub(super) const MAX_CONTROL: usize = 64 * 1024;
/// The most file bytes in one frame.
pub(crate) const MAX_DATA: usize = 256 * 1024;

/// What a stream is reset or stopped with when the other side is to stop: the code carries nothing.
pub(crate) const STREAM_ABORT: VarInt = VarInt::from_u32(1);

/// What the sending half of an upload that can be taken up again is reset with when this computer gives up that stream
/// because nothing went through it within the stall limit, and goes on with the file on another stream: the device
/// parks the file (as it does when the connection is lost) instead of removing it, as it does for any other reset.
/// The connection is not touched, for the other calls that are on it.
pub(super) const STREAM_PARK: VarInt = VarInt::from_u32(2);

/// One frame that was read.
pub(crate) enum Frame {
    Json(Vec<u8>),
    Data(Vec<u8>),
}

/// The header of a frame of `length` payload bytes.
pub(crate) fn header(kind: u8, length: usize) -> [u8; HEADER] {
    let length = u32::try_from(length).unwrap_or(u32::MAX).to_be_bytes();

    [kind, length[0], length[1], length[2], length[3]]
}

/// Reads the next frame; `None` when the stream ended cleanly before a frame. A JSON frame longer than `json_limit`, a
/// data frame that is empty or longer than [`MAX_DATA`] and a type that is not known are `InvalidData`, raised before
/// the payload is read. A stream that ends inside a frame is `UnexpectedEof`.
pub(crate) async fn read_frame(recv: &mut RecvStream, json_limit: usize) -> io::Result<Option<Frame>> {
    let mut head = [0u8; HEADER];
    match recv.read_exact(&mut head).await {
        Ok(()) => {}
        Err(ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(error) => return Err(from_read_exact(&error)),
    }

    let length = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    let limit = match head[0] {
        JSON => json_limit,
        DATA => MAX_DATA,
        _ => return Err(fail(io::ErrorKind::InvalidData, "the frame has an unknown type")),
    };
    if length > limit || (head[0] == DATA && length == 0) {
        return Err(fail(io::ErrorKind::InvalidData, "the frame has a wrong size"));
    }

    let mut payload = vec![0u8; length];
    recv.read_exact(&mut payload)
        .await
        .map_err(|error| from_read_exact(&error))?;

    Ok(Some(if head[0] == JSON {
        Frame::Json(payload)
    } else {
        Frame::Data(payload)
    }))
}

/// Writes `message` as one JSON frame; a message longer than `limit` is not written (`InvalidData`).
pub(crate) async fn write_json(send: &mut SendStream, message: &impl Serialize, limit: usize) -> io::Result<()> {
    let body =
        serde_json::to_vec(message).map_err(|_| fail(io::ErrorKind::InvalidData, "a message cannot be written"))?;
    if body.len() > limit {
        return Err(fail(io::ErrorKind::InvalidData, "a message is too long"));
    }

    let mut frame = Vec::with_capacity(HEADER + body.len());
    frame.extend_from_slice(&header(JSON, body.len()));
    frame.extend_from_slice(&body);

    send.write_all(&frame).await.map_err(|error| from_write(&error))
}

/// Writes a whole frame that was made in place (its first [`HEADER`] bytes are the header).
pub(super) async fn write_whole(send: &mut SendStream, frame: &[u8]) -> io::Result<()> {
    send.write_all(frame).await.map_err(|error| from_write(&error))
}

fn from_read_exact(error: &ReadExactError) -> io::Error {
    match error {
        ReadExactError::FinishedEarly(_) => fail(io::ErrorKind::UnexpectedEof, "the answer ended early"),
        ReadExactError::ReadError(error) => from_read(error),
    }
}

/// Why a read of a stream failed, in the words of this crate.
pub(super) fn from_read(error: &ReadError) -> io::Error {
    match error {
        ReadError::ConnectionLost(_) => lost(),
        ReadError::Reset(code) if *code == STREAM_PARK => stream_parked(),
        ReadError::Reset(_) => fail(io::ErrorKind::ConnectionReset, "the device stopped answering"),
        ReadError::ClosedStream | ReadError::ZeroRttRejected => lost(),
    }
}

/// Why a write to a stream failed, in the words of this crate.
pub(super) fn from_write(error: &WriteError) -> io::Error {
    match error {
        WriteError::ConnectionLost(_) | WriteError::ClosedStream | WriteError::ZeroRttRejected => lost(),
        WriteError::Stopped(_) => fail(io::ErrorKind::ConnectionReset, "the device stopped taking the answer"),
    }
}
