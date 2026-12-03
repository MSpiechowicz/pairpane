//! The side that receives: a paired device sends its clipboard, and when the user accepts clipboards from it and the app
//! has a sink, it becomes the clipboard of this computer. A clipboard that the device sends by itself (an automatic
//! offer, see [`proto`](super::proto)) is taken only when the user also keeps the clipboards in step with it, and the
//! same is asked again right before the sink writes, so turning that off while the content comes drops it.
//!
//! A device sends one at a time ([`ClipState::slots`]) and two are received at once in all, a connection beyond that is
//! closed with [`CLOSE_BUSY`] before anything is read (a device that is turned away takes no one of the two: it is only
//! refused after its offer). The offer is looked at before any content is taken, in this
//! order: its version, shape and sizes, whether the device is accepted, and whether there is a sink. The content is
//! read into a buffer that grows with what arrives (a claimed size allocates nothing), with a limit on the wait for each
//! frame and on the whole. Whatever is not as the protocol says (more bytes than offered, a frame of another kind, a
//! stream that ends early, a limit that is passed) ends the stream and nothing is applied. The device being unpaired
//! meanwhile closes the connection. Nothing here logs a node id, a name or content.
//!
//! What the sink does is not stopped when the wait for it ends (its time is up, or the transfer is cancelled because the
//! device was unpaired): the slot of the device and the place among the two are kept until the sink's call really
//! returns, so a slow sink never lets work pile up, and the sink is asked ([`Wanted`]) right before it writes whether
//! the clipboard is still wanted, which it is not once the wait has ended.

use std::sync::Arc;
use std::time::{Duration, Instant};

use iroh::EndpointId;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;

use super::proto::{Answer, Failure, Finish, MAX_ANSWER, MAX_OFFER, Offer, Plan, Refusal, is_newer};
use super::wanted::GiveUp;
use super::{ClipOrigin, ClipRefusal, ClipState, Wanted};
use crate::files::frame::{Frame, STREAM_ABORT, read_frame, write_json};
use crate::files::{SlotGuard, until_unpaired};
use crate::link::ctx::Ctx;
use crate::wire::{CLOSE_BUSY, CLOSE_DONE, CLOSE_NOT_ALLOWED};

/// How long the stream and the offer may take to arrive, and the answers to be taken.
const STEP_WAIT: Duration = Duration::from_secs(10);

/// How long the receiver waits for the sender to close once it has the result, so the result is not lost with the
/// connection.
const LINGER: Duration = Duration::from_secs(2);

/// The stream is not as the protocol says: it is reset and nothing is applied.
struct Stop;

/// What a clipboard being received holds: the device's one place, and one of the places among all devices (which a
/// device that is turned away does not take, see [`serve_clip`]). They are let go when this is dropped, and the sink's call,
/// which cannot be stopped, takes them along (see [`finish`]).
struct Held {
    _slot: SlotGuard,
    permit: Option<OwnedSemaphorePermit>,
}

impl Held {
    /// Takes a place among all devices when none is held yet; a [`Stop`] when none is free.
    fn take_place(&mut self, global: &Arc<Semaphore>) -> Result<(), Stop> {
        if self.permit.is_none() {
            self.permit = Some(Arc::clone(global).try_acquire_owned().map_err(|_| Stop)?);
        }

        Ok(())
    }
}

/// Serves a connection of a paired device until the clipboard is received or refused, or the device is unpaired (which
/// closes it at once).
pub(crate) async fn serve_clip(ctx: &Arc<Ctx>, conn: &Connection) {
    let node = conn.remote_id();
    // Subscribed before the device is looked at, so an unpairing in between is not missed.
    let unpaired = ctx.unpaired.subscribe();
    if !ctx.is_paired(&node) {
        conn.close(CLOSE_NOT_ALLOWED, b"not paired");
        return;
    }

    let Some(slot) = ctx.clip.slots.take(node) else {
        conn.close(CLOSE_BUSY, b"already receiving");
        return;
    };
    // A device that is turned away is refused after its offer is read, and until then holds no place among all devices:
    // it takes up to 22 seconds of a connection, and a few of them would otherwise keep every other device out. Its own
    // place is enough to keep it to one connection.
    let permit = if allowed(ctx, node, ClipOrigin::Sent { concealed: false }).await {
        let Ok(permit) = Arc::clone(&ctx.clip.global).try_acquire_owned() else {
            conn.close(CLOSE_BUSY, b"too many clipboards");
            return;
        };

        Some(permit)
    } else {
        None
    };
    let held = Held { _slot: slot, permit };

    tokio::select! {
        () = receive(ctx, conn, node, held) => {}
        () = until_unpaired(ctx, &node, unpaired) => conn.close(CLOSE_NOT_ALLOWED, b"not paired"),
    }
}

async fn receive(ctx: &Arc<Ctx>, conn: &Connection, node: EndpointId, held: Held) {
    let Ok(Ok((mut send, mut recv))) = timeout(STEP_WAIT, conn.accept_bi()).await else {
        conn.close(CLOSE_DONE, b"no clipboard");
        return;
    };

    match exchange(ctx, node, held, &mut send, &mut recv).await {
        Ok(()) => {
            let _ = send.finish();
            // The sender closes once it has the answer; closing first could drop it.
            let _ = timeout(LINGER, conn.closed()).await;
            conn.close(CLOSE_DONE, b"bye");
        }
        Err(Stop) => {
            tracing::debug!("a clipboard stream was not as the protocol says");
            let _ = send.reset(STREAM_ABORT);
            let _ = recv.stop(STREAM_ABORT);
            conn.close(CLOSE_DONE, b"stopped");
        }
    }
}

async fn exchange(
    ctx: &Arc<Ctx>,
    node: EndpointId,
    mut held: Held,
    send: &mut SendStream,
    recv: &mut RecvStream,
) -> Result<(), Stop> {
    let bytes = match timeout(STEP_WAIT, read_frame(recv, MAX_OFFER)).await {
        Ok(Ok(Some(Frame::Json(bytes)))) => bytes,
        _ => return Err(Stop),
    };
    let offer = match serde_json::from_slice::<Offer>(&bytes) {
        Ok(offer) => offer,
        // An offer that is JSON of an object but not of the shape this version knows is one of a newer version when its
        // version is higher or it has a field this version does not have: it is told so, which the sender reports as a
        // need to update, instead of being cut off. Any other fault (a part of the wrong type, a missing field) is not
        // a newer version's offer, and the stream is ended.
        Err(error) if is_newer(&bytes, &error) => return refuse(send, Refusal::Unsupported).await,
        Err(_) => return Err(Stop),
    };

    let plan = match offer.plan() {
        Ok(plan) => plan,
        Err(refusal) => return refuse(send, refusal).await,
    };
    if !allowed(ctx, node, plan.origin).await {
        return refuse(send, Refusal::NotAccepted).await;
    }
    // Turned on since the connection came: it takes its place among all devices now, or is turned away as busy.
    held.take_place(&ctx.clip.global)?;
    if ctx.clip.sink().is_none() {
        return refuse(send, Refusal::Unavailable).await;
    }

    say(send, &Answer::Ok(true)).await?;
    let bytes = take(recv, &plan, &ctx.clip).await?;

    say(send, &finish(ctx, node, plan, bytes, held).await).await
}

async fn refuse(send: &mut SendStream, refusal: Refusal) -> Result<(), Stop> {
    say(send, &Answer::Refused(refusal)).await
}

async fn say(send: &mut SendStream, message: &impl serde::Serialize) -> Result<(), Stop> {
    match timeout(STEP_WAIT, write_json(send, message, MAX_ANSWER)).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(Stop),
    }
}

/// Whether the device is paired and may send a clipboard the way `origin` says (accepted, and for an automatic one kept
/// in step too), looked at on a thread meant for blocking work.
async fn allowed(ctx: &Arc<Ctx>, node: EndpointId, origin: ClipOrigin) -> bool {
    let ctx = Arc::clone(ctx);

    tokio::task::spawn_blocking(move || ctx.clip.allows(&ctx, &node, origin).is_some())
        .await
        .unwrap_or(false)
}

/// Reads the content: data frames that add up to exactly the offered size, and then the end of the stream.
async fn take(recv: &mut RecvStream, plan: &Plan, state: &ClipState) -> Result<Vec<u8>, Stop> {
    let total = plan.total();
    let started = Instant::now();
    let mut bytes = Vec::new();

    while bytes.len() < total {
        match next(recv, state, started).await? {
            Some(Frame::Data(chunk)) if bytes.len() + chunk.len() <= total => bytes.extend_from_slice(&chunk),
            _ => return Err(Stop),
        }
    }

    match next(recv, state, started).await? {
        None => Ok(bytes),
        Some(_) => Err(Stop),
    }
}

/// The next frame, within the wait for a frame and what is left of the wait for the whole. A frame of JSON is read as
/// one that must be empty, and is not one this stream may have.
async fn next(recv: &mut RecvStream, state: &ClipState, started: Instant) -> Result<Option<Frame>, Stop> {
    let left = state.total_wait().checked_sub(started.elapsed()).ok_or(Stop)?;
    let wait = state.frame_wait().min(left);

    timeout(wait, read_frame(recv, 0))
        .await
        .map_err(|_| Stop)?
        .map_err(|_| Stop)
}

/// Makes the content the clipboard, on a thread meant for blocking work and within the wait for the sink. The device
/// is looked at once more first, for the same permission as at the offer: it may have been unpaired, turned away or
/// taken out of the keeping in step while the content came.
///
/// The sink's call cannot be stopped. When the wait for it ends (its time is up, or this is dropped because the device was
/// unpaired) the clipboard is given up, which the sink sees when it asks right before it writes, and `held` has gone
/// into the blocking call, so the device's place and one among all stay taken until the call really returns.
async fn finish(ctx: &Arc<Ctx>, node: EndpointId, plan: Plan, bytes: Vec<u8>, held: Held) -> Finish {
    let wait = ctx.clip.sink_wait();
    let origin = plan.origin;
    let wanted = {
        let ctx = Arc::clone(ctx);

        Wanted::new(move || ctx.clip.allows(&ctx, &node, origin).is_some())
    };
    let _gives_up = GiveUp(wanted.clone());
    let work = {
        let ctx = Arc::clone(ctx);

        tokio::task::spawn_blocking(move || {
            let _held = held;

            apply(&ctx, &node, &plan, bytes, &wanted)
        })
    };

    match timeout(wait, work).await {
        Ok(Ok(finish)) => finish,
        _ => Finish::Failed(Failure::Clipboard),
    }
}

fn apply(ctx: &Ctx, node: &EndpointId, plan: &Plan, bytes: Vec<u8>, wanted: &Wanted) -> Finish {
    let Some(clip) = plan.assemble(bytes) else {
        return Finish::Failed(Failure::BadContent);
    };
    let Some(name) = ctx.clip.allows(ctx, node, plan.origin) else {
        return Finish::Failed(Failure::NotAccepted);
    };
    let Some(sink) = ctx.clip.sink() else {
        return Finish::Failed(Failure::Clipboard);
    };

    match sink.put(&name, clip, plan.origin, wanted) {
        Ok(()) => Finish::Done(true),
        Err(ClipRefusal::BadContent) => Finish::Failed(Failure::BadContent),
        Err(ClipRefusal::Clipboard) => Finish::Failed(Failure::Clipboard),
        Err(ClipRefusal::NotWanted) => Finish::Failed(Failure::NotAccepted),
    }
}
