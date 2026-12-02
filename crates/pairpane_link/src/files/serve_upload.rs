//! The answer to a `create`: a new file of this computer, filled with the bytes the device sends and checked against the
//! BLAKE3 it says at the end.
//!
//! The file is made, written and hashed by one task for blocking work, fed by the stream through a channel of two frames,
//! so the disk and the network work at the same time and a device that sends faster than the disk takes is held back. The
//! file is made readable by its owner only, and it is kept only when the stream ended as it should: the frames of bytes,
//! the `finish` message that says how many there are and their hash, and the end of the device's half of the stream. Any
//! other end removes it again, and the removal is done before the other side is told: an error of the disk (the space
//! of the disk is checked when the file is made and after every [`CHECK_SPACE_EVERY`] bytes: below [`FLOOR`] the upload
//! is refused), a frame that is not allowed, a stream that is reset or ends early, nothing for [`UPLOAD_STALL`], a hash
//! that is not the bytes', and what the device may reach changing so that it may not write here (between frames, the grant is
//! worked out again, as for a read). A file that was already finished when the answer was given up (a flush that took
//! longer than [`FINISH_WAIT`]) stays.

use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use iroh::EndpointId;
use iroh::endpoint::RecvStream;
use pairpane_core::vfs::share_root::{NewFile, Written};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, Interval, MissedTickBehavior, interval_at, timeout};

use super::access::{self, Rights, Root};
use super::frame::{self, Frame, MAX_CONTROL};
use super::guarded;
use super::proto::{Message, UploadEnd, UploadMessage, WireError};
use super::serve::{Out, Stop, StopOnDrop};
use super::serve_write::{Target, parent_may, refs, why};
use super::space;
use crate::link::ctx::Ctx;

/// How long the device may send nothing before the upload is given up.
const UPLOAD_STALL: Duration = Duration::from_secs(30);

/// How long the file is waited for once the device has sent it all: the flush to the disk may take long.
const FINISH_WAIT: Duration = Duration::from_secs(120);

/// How often what the device may do is looked at while it sends nothing.
const REVOKE_CHECK: Duration = Duration::from_secs(1);

/// What the stream hands to the task that writes.
enum Chunk {
    Data(Vec<u8>),
    Finish(UploadEnd),
}

/// What the task that writes ended with: the file as it is, or why it was removed.
type Ended = Result<Written, WireError>;

pub(super) async fn create(
    ctx: &Arc<Ctx>,
    node: &EndpointId,
    roots: &[Root],
    epoch: u64,
    path: &str,
    (recv, out): (&mut RecvStream, &mut Out),
) -> Result<(), Stop> {
    let Target { root, names } = Target::of(path, roots)?;

    // The task is a blocking call of the device for as long as the upload lasts, and stays counted until it returns.
    let held = guarded::take(ctx, node)?;
    let stop = Arc::new(AtomicBool::new(false));
    let _stop = StopOnDrop(Arc::clone(&stop));

    let (made, created) = oneshot::channel();
    let (finished, ended) = oneshot::channel();
    let (chunks, wanted) = mpsc::channel(2);

    let task = Task {
        ctx: Arc::clone(ctx),
        node: *node,
        root: root.clone(),
        names,
        stop,
    };
    let working = guarded::spawn(held, move || task.run(made, finished, wanted));

    let result = receive(ctx, node, (&root, epoch), (recv, out), (chunks, created, ended)).await;

    // The file is removed, or kept, when the task returns: the answer is given after that, so what the device is told is
    // what is on the disk. A task that is stuck in the system is not waited for.
    let _ = timeout(guarded::wait(ctx), working).await;

    let written = result?;

    #[cfg(test)]
    let written = Written {
        meta_set: written.meta_set && !ctx.hooks.meta_not_set.load(Ordering::Relaxed),
        ..written
    };

    out.json(
        &Message::Written {
            meta: written.meta.into(),
            meta_set: written.meta_set,
            synced: written.synced,
        },
        MAX_CONTROL,
    )
    .await
}

/// Takes the frames of the stream and hands them to the task, until the file is whole or the upload is over.
async fn receive(
    ctx: &Arc<Ctx>,
    node: &EndpointId,
    (root, epoch): (&Root, u64),
    (recv, out): (&mut RecvStream, &mut Out),
    (chunks, created, mut ended): (
        mpsc::Sender<Chunk>,
        oneshot::Receiver<Result<(), WireError>>,
        oneshot::Receiver<Ended>,
    ),
) -> Result<Written, Stop> {
    match timeout(guarded::wait(ctx), created).await {
        Ok(Ok(made)) => made?,
        Ok(Err(_)) => return Err(WireError::Other.into()),
        Err(_) => return Err(WireError::Busy.into()),
    }

    out.json(&Message::Created {}, MAX_CONTROL).await?;

    #[cfg(test)]
    if ctx.hooks.stall_data.load(Ordering::Relaxed) {
        std::future::pending::<()>().await;
    }

    let mut ticker = interval_at(Instant::now() + REVOKE_CHECK, REVOKE_CHECK);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut watch = Watch { ctx, node, root, epoch };

    loop {
        let frame = {
            let mut reading = pin!(timeout(stall(ctx), frame::read_frame(recv, MAX_CONTROL)));

            loop {
                tokio::select! {
                    biased;
                    ended = &mut ended => return by_task(ended),
                    frame = &mut reading => break frame,
                    // The device may be sending nothing: what it may do is looked at all the same.
                    _ = ticker.tick() => watch.look_again().await?,
                }
            }
        };
        let frame = match frame {
            Ok(Ok(Some(frame))) => frame,
            // The stream ended without the message that ends an upload, or is broken, or sent what is not a frame.
            Ok(Ok(None) | Err(_)) => return Err(WireError::InvalidInput.into()),
            Err(_) => return Err(WireError::Other.into()),
        };

        // What the device made is kept while it sends.
        ctx.made.touch(node);
        watch.look_again().await?;

        match frame {
            Frame::Data(bytes) => hand_over(&chunks, Chunk::Data(bytes), (&mut ended, &mut ticker, &mut watch)).await?,
            Frame::Json(bytes) => {
                let UploadMessage::Finish(end) = serde_json::from_slice(&bytes).map_err(|_| WireError::InvalidInput)?;

                #[cfg(test)]
                hold_before_the_end(ctx).await;

                // Nothing comes after the message that ends the upload but the end of the stream.
                if !matches!(
                    timeout(stall(ctx), frame::read_frame(recv, MAX_CONTROL)).await,
                    Ok(Ok(None))
                ) {
                    return Err(WireError::InvalidInput.into());
                }

                // The device may have lost what it may do while the end was on its way.
                watch.look_again().await?;
                hand_over(&chunks, Chunk::Finish(end), (&mut ended, &mut ticker, &mut watch)).await?;

                return match timeout(FINISH_WAIT, &mut ended).await {
                    Ok(ended) => by_task(ended),
                    Err(_) => Err(WireError::Busy.into()),
                };
            }
        }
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

/// Gives the chunk to the task, which is waited for while its channel is full (the disk is slower than the device): what the
/// device may do is looked at all the same, every [`REVOKE_CHECK`], so an upload that was taken away is not held by a disk that
/// hangs. A task that has ended says why.
async fn hand_over(
    chunks: &mpsc::Sender<Chunk>,
    chunk: Chunk,
    (ended, ticker, watch): (&mut oneshot::Receiver<Ended>, &mut Interval, &mut Watch<'_>),
) -> Result<(), Stop> {
    let mut sending = pin!(chunks.send(chunk));

    loop {
        tokio::select! {
            biased;
            ended = &mut *ended => return by_task(ended).map(drop),
            sent = &mut sending => {
                return match sent {
                    Ok(()) => Ok(()),
                    // The task is gone, and tells why.
                    Err(_) => by_task(ended.await).map(drop),
                };
            }
            _ = ticker.tick() => watch.look_again().await?,
        }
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

/// Whether the device may still write where it is writing: the root is the same folder and still takes what it took. Told from
/// what is in memory, with locks that a write of the sharing file holds: not for a task of the runtime to call directly.
fn is_still_writable(ctx: &Ctx, node: &EndpointId, root: &Root) -> bool {
    access::rights_now(ctx, node, root).is_some_and(|now| now != Rights::ReadOnly && now == root.rights)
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

/// What the blocking task knows.
struct Task {
    ctx: Arc<Ctx>,
    node: EndpointId,
    root: Root,
    names: Vec<String>,
    /// Set when the answer is given up.
    stop: Arc<AtomicBool>,
}

impl Task {
    /// Makes the file, says so, and writes what comes until the upload ends.
    fn run(
        self,
        made: oneshot::Sender<Result<(), WireError>>,
        finished: oneshot::Sender<Ended>,
        mut wanted: mpsc::Receiver<Chunk>,
    ) {
        #[cfg(test)]
        guarded::hold(&self.ctx.hooks.hang_files);

        let file = match self.make() {
            Ok(file) => file,
            Err(kind) => {
                let _ = made.send(Err(kind));
                return;
            }
        };
        let id = file.id().clone();
        let owned = self.root.rights == Rights::DropBox;

        // What a drop box is made of is what its device made: the file is its own from the moment it is there. Until it is whole
        // or gone it is told as being filled, so it is not renamed or removed meanwhile.
        self.ctx.made.begin_upload(&self.node, id.clone());
        if owned {
            self.ctx.made.add(&self.node, id.clone());
        }

        // The answer was given up while the file was made: it is removed (as the file drops), and so is its place.
        let ended = if made.send(Ok(())).is_err() {
            drop(file);
            Err(WireError::Other)
        } else {
            self.write(file, &mut wanted)
        };

        // The file is kept or removed by now.
        self.ctx.made.end_upload(&self.node, &id);
        if ended.is_err() {
            self.ctx.made.forget(&self.node, &id);
        }
        let _ = finished.send(ended);
    }

    /// Makes the new file, unless the disk is too full for it or the device owns as much as it may.
    fn make(&self) -> Result<NewFile, WireError> {
        if self.root.rights == Rights::DropBox && self.ctx.made.is_full(&self.node) {
            return Err(WireError::Busy);
        }

        let share = access::open_for_new(&self.root)?;
        let allowed = parent_may(&self.ctx, &self.node, self.root.rights);
        let file = share
            .create_file(&refs(&self.names), &allowed)
            .map_err(|error| why(&error))?;

        if self.space_is_low(&file, 0) {
            return Err(WireError::NoSpace);
        }

        Ok(file)
    }

    /// Whether the disk of the file would have less free than it must keep once `pending` bytes more are written. A disk that
    /// cannot say is taken as one that has room.
    fn space_is_low(&self, file: &NewFile, pending: u64) -> bool {
        space::as_seen(&self.ctx, file.free_space()).is_ok_and(|(free, total)| space::is_low(free, total, pending))
    }

    /// Writes the chunks until the one that ends the file. The file is removed by every way out but the last (it drops).
    fn write(&self, mut file: NewFile, wanted: &mut mpsc::Receiver<Chunk>) -> Ended {
        let mut hasher = blake3::Hasher::new();
        let mut bytes = 0u64;

        #[cfg(test)]
        let hang = Arc::clone(&self.ctx.hooks.hang_write);

        loop {
            // The answer was given up, or the stream was.
            let Some(chunk) = wanted.blocking_recv() else {
                return Err(WireError::Other);
            };

            match chunk {
                Chunk::Data(data) => {
                    // The frame is counted with what the other uploads are writing, until it is on the disk.
                    let writing = self.ctx.reserved.hold(data.len() as u64);
                    if self.space_is_low(&file, writing.pending()) {
                        return Err(WireError::NoSpace);
                    }

                    #[cfg(test)]
                    super::serve_read::hold(&hang, &self.stop);

                    if self.stop.load(Ordering::Relaxed) {
                        return Err(WireError::Other);
                    }

                    hasher.update(&data);
                    bytes += data.len() as u64;
                    file.write_all(&data).map_err(|error| why(&error))?;
                }
                Chunk::Finish(end) => {
                    // What the device may do is looked at once more before the file is kept.
                    if !is_still_writable(&self.ctx, &self.node, &self.root) {
                        return Err(WireError::PermissionDenied);
                    }

                    if end.bytes != bytes || end.blake3 != hasher.finalize().to_hex().as_str() {
                        return Err(WireError::Damaged);
                    }

                    // A file from another computer is known as one, and in a drop box it is not made one that runs: a device
                    // makes its files as it likes, but a drop box keeps the execute bits off them.
                    file.mark_downloaded();
                    let mode = if self.root.rights == Rights::DropBox {
                        end.mode & 0o666
                    } else {
                        end.mode
                    };

                    return file.finish(mode, end.modified, end.sync).map_err(|error| why(&error));
                }
            }
        }
    }
}
