//! The side that sends: this computer's clipboard goes to a paired device on a connection of its own, one stream, in the
//! steps of [`proto`](super::proto): the offer, the answer, the content, the result.
//!
//! The size of what is sent is checked before anything is dialled, and every step has a time limit, so a device that
//! stops answering holds this call for a minute or two at the most. A device that cannot be spoken to in this
//! protocol is told apart from one that cannot be reached by saying hello to it on the link protocol, which every
//! version speaks: an answer means it is there and does not know this protocol (it needs to be updated), the close that
//! says it does not have this device paired means that, and no answer means it is out of reach.

use std::sync::Arc;
use std::time::{Duration, Instant};

use iroh::EndpointId;
use iroh::endpoint::{Connection, ConnectionError, SendStream};
use tokio::time::timeout;

use super::proto::{Answer, Failure, Finish, Kind, MAX_ANSWER, MAX_OFFER, Offer, Refusal};
use super::state::{FRAME_WAIT, SINK_WAIT, TOTAL_WAIT};
use super::{CLIP_ALPN, ClipContent, ClipOrigin};
use crate::error::{Error, Result};
use crate::files::frame::{DATA, Frame, MAX_DATA, header, read_frame, write_json};
use crate::link::ctx::Ctx;
use crate::link::hello::{self, Probe};
use crate::wire::{CLOSE_BUSY, CLOSE_DONE, CLOSE_NOT_ALLOWED};

/// How long a connection may take to be set up, and an answer to the offer to come.
const STEP_WAIT: Duration = Duration::from_secs(10);

/// How long the result is waited for: the sink of the other device is given [`SINK_WAIT`], and a little more is allowed
/// for the answer to come back.
const RESULT_WAIT: Duration = Duration::from_secs(SINK_WAIT.as_secs() + 5);

/// How long the other end is waited for when the connection was lost, to see what it closed it with.
const CLOSE_WAIT: Duration = Duration::from_millis(500);

/// Why a step failed.
enum Fail {
    /// The step failed in a way that says what to tell the user.
    Told(Error),
    /// The stream or the connection broke: how the other device closed the connection says why.
    Broken,
}

impl From<Error> for Fail {
    fn from(error: Error) -> Self {
        Self::Told(error)
    }
}

/// Sends `content` to the paired device `node`, as the offer `origin` says. [`Error::UnknownDevice`] when it is not
/// paired here, [`Error::ClipRejected`] and [`Error::ClipTooLarge`] for a clipboard that is empty or too large, and for
/// an automatic one [`Error::ClipSyncOff`] when the clipboard is not kept in step with the device (here, as the user
/// may have turned that off since the content was read), all before anything is dialled.
pub(crate) async fn send(ctx: &Arc<Ctx>, node: EndpointId, content: &ClipContent, origin: ClipOrigin) -> Result<()> {
    let parts = content.parts()?;

    let checked = {
        let ctx = Arc::clone(ctx);
        tokio::task::spawn_blocking(move || ready(&ctx, &node, origin)).await
    };
    checked.map_err(|_| Error::Closed)??;

    let conn = connect(ctx, node).await?;
    let sent = run(&conn, &Offer::new(&parts, origin), &parts).await;
    let outcome = match sent {
        Ok(()) => Ok(()),
        Err(Fail::Told(error)) => Err(error),
        Err(Fail::Broken) => Err(why_closed(&conn).await),
    };
    conn.close(CLOSE_DONE, b"bye");

    outcome
}

/// Whether a clipboard may be sent to the device now, looked at on a thread meant for blocking work.
fn ready(ctx: &Ctx, node: &EndpointId, origin: ClipOrigin) -> Result<()> {
    if !ctx.is_paired(node) {
        return Err(Error::UnknownDevice);
    }
    if origin == ClipOrigin::Synced && !ctx.clip.syncs(ctx, node) {
        return Err(Error::ClipSyncOff);
    }

    Ok(())
}

async fn connect(ctx: &Ctx, node: EndpointId) -> Result<Connection> {
    match timeout(STEP_WAIT, ctx.endpoint.connect(ctx.dial(node, &[]), CLIP_ALPN)).await {
        Ok(Ok(conn)) => Ok(conn),
        _ => Err(why_not_connected(ctx, node).await),
    }
}

/// Why a connection in this protocol could not be made.
async fn why_not_connected(ctx: &Ctx, node: EndpointId) -> Error {
    match hello::probe(ctx, ctx.dial(node, &[])).await {
        Probe::Answered { .. } => Error::NeedsUpdate,
        Probe::Refused => Error::NotPairedThere,
        Probe::Unreachable => Error::Unreachable("no answer in time".to_owned()),
    }
}

/// What the other device said by closing the connection, when it did not take this one.
async fn why_closed(conn: &Connection) -> Error {
    let reason = match conn.close_reason() {
        Some(reason) => Some(reason),
        None => timeout(CLOSE_WAIT, conn.closed()).await.ok(),
    };

    match reason {
        Some(ConnectionError::ApplicationClosed(close)) if close.error_code == CLOSE_NOT_ALLOWED => {
            Error::NotPairedThere
        }
        Some(ConnectionError::ApplicationClosed(close)) if close.error_code == CLOSE_BUSY => Error::Busy,
        Some(ConnectionError::ApplicationClosed(close)) if close.error_code == CLOSE_DONE => {
            Error::Protocol("the other device stopped the clipboard")
        }
        _ => Error::Unreachable("the connection was lost".to_owned()),
    }
}

async fn run(conn: &Connection, offer: &Offer, parts: &[(Kind, &[u8])]) -> std::result::Result<(), Fail> {
    let (mut send, mut recv) = match timeout(STEP_WAIT, conn.open_bi()).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(_)) => return Err(Fail::Broken),
        Err(_) => return Err(Error::PairingTimedOut.into()),
    };

    match timeout(STEP_WAIT, write_json(&mut send, offer, MAX_OFFER)).await {
        Ok(Ok(())) => {}
        Ok(Err(_)) => return Err(Fail::Broken),
        Err(_) => return Err(Error::PairingTimedOut.into()),
    }

    match said(&mut recv, STEP_WAIT, MAX_ANSWER).await? {
        Answer::Ok(true) => {}
        Answer::Ok(false) => return Err(Error::Protocol("the clipboard was not taken").into()),
        Answer::Refused(refusal) => return Err(refused(refusal).into()),
    }

    let started = Instant::now();
    for (_, bytes) in parts {
        for chunk in bytes.chunks(MAX_DATA) {
            let left = TOTAL_WAIT
                .checked_sub(started.elapsed())
                .ok_or(Error::PairingTimedOut)?;

            put(&mut send, &header(DATA, chunk.len()), FRAME_WAIT.min(left)).await?;
            put(&mut send, chunk, FRAME_WAIT.min(left)).await?;
        }
    }
    let _ = send.finish();

    match said(&mut recv, RESULT_WAIT, MAX_ANSWER).await? {
        Finish::Done(true) => Ok(()),
        Finish::Done(false) => Err(Error::Protocol("the clipboard was not taken").into()),
        Finish::Failed(Failure::NotAccepted) => Err(Error::ClipNotAccepted.into()),
        Finish::Failed(Failure::BadContent | Failure::Clipboard) => Err(Error::ClipRejected.into()),
    }
}

fn refused(refusal: Refusal) -> Error {
    match refusal {
        Refusal::NotAccepted => Error::ClipNotAccepted,
        Refusal::TooLarge => Error::ClipTooLarge,
        Refusal::Unsupported => Error::NeedsUpdate,
        Refusal::Unavailable => Error::ClipRejected,
    }
}

/// Writes `bytes`, which the other device must take within `wait`.
async fn put(send: &mut SendStream, bytes: &[u8], wait: Duration) -> std::result::Result<(), Fail> {
    match timeout(wait, send.write_all(bytes)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(Fail::Broken),
        Err(_) => Err(Error::PairingTimedOut.into()),
    }
}

/// Reads the next message of the other device, which must come within `wait`.
async fn said<T: serde::de::DeserializeOwned>(
    recv: &mut iroh::endpoint::RecvStream,
    wait: Duration,
    limit: usize,
) -> std::result::Result<T, Fail> {
    match timeout(wait, read_frame(recv, limit)).await {
        Ok(Ok(Some(Frame::Json(bytes)))) => {
            serde_json::from_slice(&bytes).map_err(|_| Error::Protocol("a message is not understood").into())
        }
        Ok(Ok(Some(Frame::Data(_)))) => Err(Error::Protocol("a message is not understood").into()),
        Ok(Ok(None) | Err(_)) => Err(Fail::Broken),
        Err(_) => Err(Error::PairingTimedOut.into()),
    }
}
