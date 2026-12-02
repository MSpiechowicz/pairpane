//! The half of an upload that takes the frames of the stream (see [`serve_upload`](super::serve_upload)): the frames of bytes
//! are handed to the task that writes, what the device may do is looked at again while it sends (and while it sends nothing,
//! and while the disk holds the frames back), and the device is told how many bytes are written when its upload can be taken
//! up again.

use std::io;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use iroh::EndpointId;
use iroh::endpoint::RecvStream;
use pairpane_core::vfs::share_root::Written;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, Interval, MissedTickBehavior, interval_at, timeout};

use super::access::Root;
use super::error::is_stream_parked;
use super::frame::{self, Frame, MAX_CONTROL};
use super::guarded;
use super::proto::{Message, UploadMessage, WireError};
use super::serve::{Out, Stop};
use super::serve_upload::Call;
use super::token::Token;
use super::upload_task::{Chunk, Ended, is_still_writable};
use crate::link::ctx::Ctx;

/// How long the device may send nothing before the upload is given up.
const UPLOAD_STALL: Duration = Duration::from_secs(30);

/// How long the file is waited for once the device has sent it all: the flush to the disk may take long.
const FINISH_WAIT: Duration = Duration::from_secs(120);

/// How often what the device may do is looked at while it sends nothing.
const REVOKE_CHECK: Duration = Duration::from_secs(1);

/// How many written bytes the device is told of at the latest, while it sends faster than the disk writes.
const ACK_EVERY: u64 = 1024 * 1024;

/// What the first message of an answer says.
pub(super) enum First {
    Created,
    Uploading(Token),
    Resumed,
}

/// Why a read of the stream failed: the connection was lost, or the device reset the stream to say it goes on on
/// another one, and the file may be taken up again; any other reset, or what is not a frame, is the device giving the
/// upload up.
fn cut_off(error: &io::Error) -> Stop {
    if error.kind() == io::ErrorKind::ConnectionAborted {
        Stop::Broken
    } else if is_stream_parked(error) {
        Stop::Parked
    } else {
        WireError::InvalidInput.into()
    }
}

/// What the answer is made of, besides the stream.
pub(super) struct Wires<'a> {
    pub(super) chunks: &'a mpsc::Sender<Chunk>,
    pub(super) created: oneshot::Receiver<Result<u64, WireError>>,
    pub(super) ended: oneshot::Receiver<Ended>,
    pub(super) first: First,
    /// How far the file is, for an upload that may be taken up again: the device is told.
    pub(super) written: Option<watch::Receiver<u64>>,
}

/// The device is told how many bytes are written.
struct Acks {
    written: watch::Receiver<u64>,
    /// The last number said.
    said: u64,
    /// How many bytes were handed to the task.
    handed: u64,
}

impl Acks {
    /// Returns when the task has written more.
    async fn changed(acks: &mut Option<Self>) {
        if let Some(acks) = acks
            && acks.written.changed().await.is_ok()
        {
            return;
        }

        // The task ended, which the answer is told of otherwise.
        std::future::pending::<()>().await;
    }
}

/// Takes the frames of the stream and hands them to the task, until the file is whole or the upload is over.
pub(super) async fn receive(
    call: &Call<'_>,
    root: &Root,
    (recv, out): (&mut RecvStream, &mut Out),
    wires: Wires<'_>,
) -> Result<Written, Stop> {
    let (ctx, node) = (call.ctx, call.conn.remote_id());

    let have = match timeout(guarded::wait(ctx), wires.created).await {
        Ok(Ok(made)) => made?,
        Ok(Err(_)) => return Err(WireError::Other.into()),
        Err(_) => return Err(WireError::Busy.into()),
    };
    #[cfg(test)]
    let resumed = matches!(wires.first, First::Resumed);
    let first = match wires.first {
        First::Created => Message::Created {},
        First::Uploading(token) => Message::Uploading { token },
        First::Resumed => Message::Resumed { have },
    };
    #[cfg(test)]
    delay_first(ctx).await;
    out.json(&first, MAX_CONTROL).await?;

    #[cfg(test)]
    if ctx.hooks.stall_data.load(Ordering::Relaxed) {
        std::future::pending::<()>().await;
    }

    // The connection is lost as a device's is that drops an upload it took up: the file is parked again.
    #[cfg(test)]
    if resumed && ctx.hooks.cut_after_resume.load(Ordering::Relaxed) {
        // After the answer is on its way, which a close that comes at once may drop.
        tokio::time::sleep(Duration::from_millis(100)).await;
        call.conn.close(iroh::endpoint::VarInt::from_u32(77), b"cut");

        return Err(Stop::Parked);
    }

    let mut ticker = interval_at(Instant::now() + REVOKE_CHECK, REVOKE_CHECK);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

    let mut receiving = Receiving {
        ctx,
        chunks: wires.chunks,
        ended: wires.ended,
        ticker,
        watch: Watch {
            ctx,
            node: &node,
            root,
            epoch: call.epoch,
        },
        acks: wires.written.map(|written| Acks {
            written,
            said: have,
            handed: have,
        }),
    };

    receiving.run((recv, out)).await
}

struct Receiving<'a> {
    ctx: &'a Arc<Ctx>,
    chunks: &'a mpsc::Sender<Chunk>,
    ended: oneshot::Receiver<Ended>,
    ticker: Interval,
    watch: Watch<'a>,
    acks: Option<Acks>,
}

impl Receiving<'_> {
    async fn run(&mut self, (recv, out): (&mut RecvStream, &mut Out)) -> Result<Written, Stop> {
        let ctx = self.ctx;

        loop {
            #[cfg(test)]
            go_silent(ctx).await;

            let frame = {
                let mut reading = pin!(timeout(stall(ctx), frame::read_frame(recv, MAX_CONTROL)));

                loop {
                    tokio::select! {
                        biased;
                        ended = &mut self.ended => return by_task(ended),
                        frame = &mut reading => break frame,
                        // The device may be sending nothing: what it may do is looked at all the same.
                        _ = self.ticker.tick() => self.watch.look_again().await?,
                        _ = Acks::changed(&mut self.acks) => self.say_written(out).await?,
                    }
                }
            };
            let frame = match frame {
                Ok(Ok(Some(frame))) => frame,
                Ok(Err(error)) => return Err(cut_off(&error)),
                // The stream ended without the message that ends an upload.
                Ok(Ok(None)) => return Err(WireError::InvalidInput.into()),
                Err(_) => return Err(self.stalled()),
            };

            // What the device made is kept while it sends.
            ctx.made.touch(self.watch.node);
            self.watch.look_again().await?;

            match frame {
                Frame::Data(bytes) => {
                    let len = bytes.len() as u64;

                    self.hand_over(Chunk::Data(bytes)).await?;
                    if let Some(acks) = &mut self.acks {
                        acks.handed += len;
                    }

                    // While frames keep arriving the wait above is never reached, so the device is told here (a device that is
                    // not told stops sending once the bytes it keeps are as many as it may).
                    self.say_written(out).await?;
                }
                Frame::Json(bytes) => return self.finish(recv, &bytes).await,
            }
        }
    }

    /// What the device sending nothing for [`UPLOAD_STALL`] comes to: an upload that can be taken up again is parked,
    /// as it is when the device gives up the stream that stalled (the device may be doing that at this very moment, and
    /// what it has sent is not lost); one that cannot is given up.
    fn stalled(&self) -> Stop {
        if self.acks.is_some() {
            Stop::Parked
        } else {
            WireError::Other.into()
        }
    }

    /// The message that ends the upload, and what the task says to it.
    async fn finish(&mut self, recv: &mut RecvStream, message: &[u8]) -> Result<Written, Stop> {
        let ctx = self.ctx;
        let UploadMessage::Finish(end) = serde_json::from_slice(message).map_err(|_| WireError::InvalidInput)?;

        #[cfg(test)]
        hold_before_the_end(ctx).await;

        // Nothing comes after the message that ends the upload but the end of the stream.
        match timeout(stall(ctx), frame::read_frame(recv, MAX_CONTROL)).await {
            Ok(Ok(None)) => {}
            Ok(Err(error)) => return Err(cut_off(&error)),
            _ => return Err(WireError::InvalidInput.into()),
        }

        // The device may have lost what it may do while the end was on its way.
        self.watch.look_again().await?;
        self.hand_over(Chunk::Finish(end)).await?;

        match timeout(FINISH_WAIT, &mut self.ended).await {
            Ok(ended) => by_task(ended),
            Err(_) => Err(WireError::Busy.into()),
        }
    }

    /// Tells the device how many bytes of its file are written, when it is time to: a good part has been written since the
    /// last time, or the task has written all it was handed.
    async fn say_written(&mut self, out: &mut Out) -> Result<(), Stop> {
        let Some(acks) = &mut self.acks else {
            return Ok(());
        };

        let have = *acks.written.borrow_and_update();
        if have > acks.said && (have - acks.said >= ACK_EVERY || have >= acks.handed) {
            out.json(&Message::Have(have), MAX_CONTROL).await?;
            acks.said = have;
        }

        Ok(())
    }

    /// Gives the chunk to the task, which is waited for while its channel is full (the disk is slower than the device): what the
    /// device may do is looked at all the same, every [`REVOKE_CHECK`], so an upload that was taken away is not held by a disk
    /// that hangs. A task that has ended says why.
    async fn hand_over(&mut self, chunk: Chunk) -> Result<(), Stop> {
        let mut sending = pin!(self.chunks.send(chunk));

        loop {
            tokio::select! {
                biased;
                ended = &mut self.ended => return by_task(ended).map(drop),
                sent = &mut sending => {
                    return match sent {
                        Ok(()) => Ok(()),
                        // The task is gone, and tells why.
                        Err(_) => by_task((&mut self.ended).await).map(drop),
                    };
                }
                _ = self.ticker.tick() => self.watch.look_again().await?,
            }
        }
    }
}

/// Holds the first message back for as long as a test says (once).
#[cfg(test)]
async fn delay_first(ctx: &Ctx) {
    let millis = ctx.hooks.delay_first_ms.swap(0, Ordering::AcqRel);

    if millis > 0 {
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }
}

/// Takes nothing more of the stream for as long as a test says (once), while the connection is left alone.
#[cfg(test)]
async fn go_silent(ctx: &Ctx) {
    let millis = ctx.hooks.black_hole_ms.swap(0, Ordering::AcqRel);

    if millis > 0 {
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }
}

/// Holds the upload back after the message that ends it, while a test says so (for a minute at most).
#[cfg(test)]
async fn hold_before_the_end(ctx: &Ctx) {
    let started = std::time::Instant::now();

    while ctx.hooks.hold_end.load(Ordering::Relaxed) && started.elapsed() < Duration::from_secs(60) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// What is looked at again while an upload goes on: what the device may do where it is writing.
struct Watch<'a> {
    ctx: &'a Arc<Ctx>,
    node: &'a EndpointId,
    root: &'a Root,
    /// What the device may reach was last looked at as of this count of changes.
    epoch: u64,
}

impl Watch<'_> {
    /// Looks again at what the device may do where it is writing, when what it may reach has changed since the last look:
    /// `permissionDenied` when it may not write there any more.
    async fn look_again(&mut self) -> Result<(), WireError> {
        let now = self.ctx.sharing_epoch.load(Ordering::Acquire);
        if now == self.epoch {
            return Ok(());
        }

        let (ctx, node, root) = (Arc::clone(self.ctx), *self.node, self.root.clone());
        let writable = guarded::quick(self.ctx, move || is_still_writable(&ctx, &node, &root)).await?;
        if !writable {
            return Err(WireError::PermissionDenied);
        }

        self.epoch = now;

        Ok(())
    }
}

/// What the task ended with.
fn by_task(ended: Result<Ended, oneshot::error::RecvError>) -> Result<Written, Stop> {
    match ended {
        Ok(Ok(written)) => Ok(written),
        Ok(Err(kind)) => Err(kind.into()),
        Err(_) => Err(WireError::Other.into()),
    }
}

#[cfg(not(test))]
fn stall(_ctx: &Ctx) -> Duration {
    UPLOAD_STALL
}

/// The wait that a test shortens.
#[cfg(test)]
fn stall(ctx: &Ctx) -> Duration {
    match ctx.hooks.upload_stall_ms.load(Ordering::Relaxed) {
        0 => UPLOAD_STALL,
        millis => Duration::from_millis(millis),
    }
}
