//! The answer to a `create`, an `upload` or a `resume`: a new file of this computer, filled with the bytes the device
//! sends and checked against the BLAKE3 it says at the end.
//!
//! The file is made, written and hashed by one task for blocking work (see [`upload_task`](super::upload_task)), fed by
//! the stream through a channel of two frames (see [`serve_receive`](super::serve_receive)), so the disk and the
//! network work at the same time and a device that sends faster than the disk takes is held back. The file is made
//! readable by its owner only, and it is kept only when the stream ended as it should: the frames of bytes, the
//! `finish` message that says how many there are and their hash, and the end of the device's half of the stream. Any
//! other end removes it again, and the removal is done before the other side is told: an error of the disk (the space
//! of the disk is checked when the file is made and before every frame is written: below the floor of
//! [`space`](super::space) the upload is refused), a frame that is not allowed, a stream that is reset or ends early,
//! nothing for 30 seconds, a hash that is not the bytes', and what the device may reach changing so that it may not
//! write here (between frames, the grant is worked out again, as for a read). A file that was already finished when the
//! answer was given up (a flush that took longer than two minutes) stays.
//!
//! An `upload` is a `create` that the device may take up again: it is told a token, and is sent how many bytes are
//! written (`have`) as they are, at the latest after every mebibyte and when what it has sent is all written. When its
//! connection is lost, and it neither said an error nor ended the stream nor was closed by this computer or by the
//! device on purpose, the file is parked (see [`parked`](super::parked)) and not removed. So it is when the device
//! resets the stream with [`STREAM_PARK`](super::frame::STREAM_PARK), which it does to give up a stream that stalled
//! and go on with the file on another one of the same connection, and when it sends nothing for 30 seconds (it may be
//! giving up the stream at that very moment); any other reset of the stream gives the upload up. A `resume` takes a
//! parked file up again for the same device and the same place, once what the device may do there is looked at again,
//! and goes on as an upload from the byte `have` of the answer. (A `create` is never parked: any of these ends it.)

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iroh::endpoint::{ApplicationClose, Connection, ConnectionError, RecvStream};
use pairpane_core::vfs::share_root::Written;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

use super::access::Root;
use super::frame::MAX_CONTROL;
use super::guarded;
use super::parked::Parked;
use super::proto::{Message, WireError};
use super::serve::{Out, Stop, StopOnDrop};
use super::serve_receive::{First, Wires, receive};
use super::serve_write::Target;
use super::slots::SlotGuard;
use super::token::Token;
use super::upload_task::{Begin, Resumable, Task};
use crate::link::ctx::Ctx;
use crate::wire::{CLOSE_BUSY, CLOSE_DONE, CLOSE_NOT_ALLOWED, CLOSE_REFUSED};

/// What a request of an upload is answered by.
pub(super) struct Call<'a> {
    pub(super) ctx: &'a Arc<Ctx>,
    pub(super) conn: &'a Connection,
    pub(super) roots: &'a [Root],
    /// What the device may reach was last looked at as of this count of changes.
    pub(super) epoch: u64,
}

/// What an upload is asked for.
enum How {
    Plain,
    Resumable,
    Resume(Token),
}

/// How the upload starts, and where.
struct Start {
    begin: Begin,
    root: Root,
    names: Vec<String>,
    token: Option<Token>,
    first: First,
}

pub(super) async fn create(call: &Call<'_>, path: &str, io: (&mut RecvStream, &mut Out)) -> Result<(), Stop> {
    serve(call, path, How::Plain, io).await
}

pub(super) async fn upload(call: &Call<'_>, path: &str, io: (&mut RecvStream, &mut Out)) -> Result<(), Stop> {
    asked(call.ctx)?;

    serve(call, path, How::Resumable, io).await
}

pub(super) async fn resume(
    call: &Call<'_>,
    (path, token): (&str, Token),
    io: (&mut RecvStream, &mut Out),
) -> Result<(), Stop> {
    asked(call.ctx)?;

    serve(call, path, How::Resume(token), io).await
}

/// Counts the request, and refuses it as a Pairpane that has `create` and nothing newer does, when a test says so.
#[cfg(test)]
fn asked(ctx: &Ctx) -> Result<(), WireError> {
    ctx.hooks.uploads_asked.fetch_add(1, Ordering::Relaxed);

    if ctx.hooks.no_resume.load(Ordering::Relaxed) {
        return Err(WireError::Unsupported);
    }

    Ok(())
}

#[cfg(not(test))]
fn asked(_ctx: &Ctx) -> Result<(), WireError> {
    Ok(())
}

async fn serve(call: &Call<'_>, path: &str, how: How, io: (&mut RecvStream, &mut Out)) -> Result<(), Stop> {
    let (recv, out) = io;
    let (ctx, node) = (call.ctx, call.conn.remote_id());

    // The task is a blocking call of the device for as long as the upload lasts, and stays counted until it returns.
    let held = guarded::take(ctx, &node)?;
    let (start, held) = match how {
        How::Plain => (fresh(call, path, false)?, held),
        How::Resumable => (fresh(call, path, true)?, held),
        How::Resume(token) => taken_up(call, path, token, held).await?,
    };

    let stop = Arc::new(AtomicBool::new(false));
    let _stop = StopOnDrop(Arc::clone(&stop));
    let park = Arc::new(AtomicBool::new(false));

    let (made, created) = oneshot::channel();
    let (finished, ended) = oneshot::channel();
    let (chunks, wanted) = mpsc::channel(2);
    let (progress, written) = watch::channel(0);

    // Decides what becomes of the file when this is dropped (the connection ended): declared after what it must outlive.
    let mut fate = Fate::new(call.conn, start.token.is_some().then(|| Arc::clone(&park)));

    let task = Task {
        ctx: Arc::clone(ctx),
        node,
        root: start.root.clone(),
        names: start.names,
        stop,
        progress,
        resumable: start.token.map(|token| Resumable { token, park }),
    };
    let working = guarded::spawn(held, move || task.run(start.begin, made, finished, wanted));

    let wires = Wires {
        chunks: &chunks,
        created,
        ended,
        first: start.first,
        written: start.token.map(|_| written),
    };
    let result = receive(call, &start.root, (recv, out), wires).await;

    // What the file becomes is decided before the task is told that the stream is over, and the file is removed, kept or parked
    // when the task returns: the answer is given after that, so what the device is told is what is on the disk. A task that is
    // stuck in the system is not waited for.
    fate.settle(&result);
    drop(chunks);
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

/// The start of a new file, which is told by a token when the upload may be taken up again.
fn fresh(call: &Call<'_>, path: &str, resumable: bool) -> Result<Start, WireError> {
    let Target { root, names } = Target::of(path, call.roots)?;

    let token = if resumable { Some(Token::random()?) } else { None };
    let first = match token {
        Some(token) => {
            call.ctx.parking.begin(&call.conn.remote_id(), token)?;

            First::Uploading(token)
        }
        None => First::Created,
    };

    Ok(Start {
        begin: Begin::New,
        root,
        names,
        token,
        first,
    })
}

/// The start of an upload that was parked: the file of this device under the token, for the same place, which the device
/// may still write in, and the place of the request, which goes on to the task. The file is removed when it is not so, which
/// touches the disk: it is done in the place of the request, so it is counted among the blocking calls of the device, and
/// a disk that hangs cannot be given more than the device may have.
async fn taken_up(call: &Call<'_>, path: &str, token: Token, held: SlotGuard) -> Result<(Start, SlotGuard), WireError> {
    let (ctx, node) = (call.ctx, call.conn.remote_id());
    let parked = ctx.parking.take(&node, token)?;

    match Target::of(path, call.roots) {
        Ok(target) if is_same_place(&parked, &target) => {
            let start = Start {
                root: parked.root.clone(),
                names: parked.names.clone(),
                begin: Begin::Parked(parked),
                token: Some(token),
                first: First::Resumed,
            };

            Ok((start, held))
        }
        refused => {
            ctx.parking.end(&node, token);

            let made = Arc::clone(&ctx.made);
            let _ = guarded::files_in(ctx, held, move || parked.discard(&made)).await;

            Err(refused.err().unwrap_or(WireError::InvalidInput))
        }
    }
}

/// Whether `target` is where the parked upload was made, with what it was granted.
fn is_same_place(parked: &Parked, target: &Target) -> bool {
    let (was, is) = (&parked.root, &target.root);

    parked.names == target.names
        && was.name == is.name
        && was.path == is.path
        && was.is_inbox == is.is_inbox
        && was.rights == is.rights
}

/// What becomes of the file of an upload that may be taken up again, when its answer is over.
struct Fate {
    conn: Connection,
    /// Set for the task to park the file; `None` for an upload that cannot be taken up again.
    park: Option<Arc<AtomicBool>>,
    settled: bool,
}

impl Fate {
    fn new(conn: &Connection, park: Option<Arc<AtomicBool>>) -> Self {
        Self {
            conn: conn.clone(),
            park,
            settled: false,
        }
    }

    /// The answer returned: the file is parked when the stream could not be used any more because the connection was
    /// lost, or when the device reset the stream to say it takes the file up again on another (a device may park its own
    /// upload by dropping its connection as well, so this gives it nothing more: the caps and the checks of a parked
    /// upload are the same).
    fn settle(&mut self, result: &Result<Written, Stop>) {
        let park = match result {
            Err(Stop::Parked) => true,
            Err(Stop::Broken) => is_lost(&self.conn),
            _ => false,
        };

        self.decide(park);
    }

    fn decide(&mut self, park: bool) {
        if std::mem::replace(&mut self.settled, true) {
            return;
        }

        if park && let Some(flag) = &self.park {
            flag.store(true, Ordering::Release);
        }
    }
}

impl Drop for Fate {
    /// The answer was dropped, as the answers of a connection are when it ends.
    fn drop(&mut self) {
        let lost = is_lost(&self.conn);

        self.decide(lost);
    }
}

/// Whether the connection ended without anyone ending it: it timed out or was reset, or the device closed it for a
/// reason of its own. A connection that this computer closed (the device was unpaired, or it was idle) and one that the
/// device closed to say it is done (or was refused) are ended on purpose. A close that says done always says why
/// (`bye`, `idle`); one with no reason is the close that a connection with no handle left is given by the stack, which
/// may come before the reset of a stream that was meant to park the file, so it is not told apart from a loss.
fn is_lost(conn: &Connection) -> bool {
    match conn.close_reason() {
        None | Some(ConnectionError::LocallyClosed) => false,
        Some(ConnectionError::ApplicationClosed(ApplicationClose { error_code, reason })) => {
            if error_code == CLOSE_DONE {
                return reason.is_empty();
            }

            ![CLOSE_NOT_ALLOWED, CLOSE_REFUSED, CLOSE_BUSY].contains(&error_code)
        }
        Some(_) => true,
    }
}
