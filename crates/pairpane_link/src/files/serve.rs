//! The side that answers: a paired device browses and reads the folders this computer grants it, and changes the ones it
//! may change, over the ALPN [`FILES_ALPN`](super::FILES_ALPN).
//!
//! Every request is a stream of its own. At most [`MAX_IN_FLIGHT`] are answered at once on a connection (a stream is
//! taken only when there is room for it), a request must arrive within [`REQUEST_TIMEOUT`], and an answer that the other
//! side does not take for [`WRITE_STALL`] is dropped with its stream reset. A connection that has had no request for
//! [`IDLE`] is closed. Whether the device is paired, and what it may reach, are looked at again for each request, and for
//! a read or an upload again whenever that has changed. An upload that can be taken up again is parked when its connection is
//! lost (see [`parked`](super::parked)). Nothing here logs a node id, a path or a name.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use iroh::EndpointId;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use pairpane_core::vfs::{RemoteEntry, RemoteKind, RemoteMeta, RemotePath};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast};
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::access::{self, Place, Root, folder_meta};
use super::frame::{self, Frame, MAX_CONTROL, MAX_PAGE, MAX_REQUEST, STREAM_ABORT};
use super::guarded;
use super::proto::{Message, Request, WireEntry, WireError};
use super::serve_read;
use super::serve_upload;
use super::serve_write;
use crate::link::ctx::Ctx;
use crate::wire::{CLOSE_BUSY, CLOSE_DONE, CLOSE_NOT_ALLOWED};

/// The most requests answered at once on one connection.
const MAX_IN_FLIGHT: usize = 8;

/// How long a request may take to arrive once its stream is taken.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a write may wait for the other side to take what was sent before the answer is given up.
pub(super) const WRITE_STALL: Duration = Duration::from_secs(30);

/// How long a connection with nothing to do is kept.
const IDLE: Duration = Duration::from_secs(60);

/// The entries in one page of a listing: with names of at most a few hundred bytes a page is far below [`MAX_PAGE`].
const PAGE_ENTRIES: usize = 500;

/// The most entries of a folder that are listed.
const MAX_ENTRIES: usize = 1_000_000;

/// Why an answer stops.
pub(super) enum Stop {
    /// The request failed; the other side is told the kind.
    Wire(WireError),
    /// The device is not paired any more: its connection is closed.
    Unpaired,
    /// The stream cannot be written to any more (it is gone, or stalled); it is reset.
    Broken,
    /// The device reset the stream to say it goes on on another one and wants its upload kept (see
    /// [`STREAM_PARK`](super::frame::STREAM_PARK)): the stream is dropped, and an upload that can be taken up again is
    /// parked.
    Parked,
}

impl From<WireError> for Stop {
    fn from(error: WireError) -> Self {
        Self::Wire(error)
    }
}

/// The sending half of a request's stream, every write of which has the limit [`WRITE_STALL`].
pub(super) struct Out {
    send: SendStream,
}

impl Out {
    pub(super) async fn json(&mut self, message: &Message, limit: usize) -> Result<(), Stop> {
        stalls(frame::write_json(&mut self.send, message, limit)).await
    }

    /// Writes a frame that was made whole, its header in front.
    pub(super) async fn raw(&mut self, whole: &[u8]) -> Result<(), Stop> {
        stalls(frame::write_whole(&mut self.send, whole)).await
    }
}

async fn stalls(write: impl Future<Output = io::Result<()>>) -> Result<(), Stop> {
    match timeout(WRITE_STALL, write).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(Stop::Broken),
    }
}

/// Sets a flag when dropped, so blocking work that was started for a request stops when the request is given up.
pub(super) struct StopOnDrop(pub(super) Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Serves a connection of a paired device until it ends, has been idle, or the device is unpaired (which closes it at
/// once, with what it had under way).
pub(crate) async fn serve_files(ctx: &Arc<Ctx>, conn: &Connection) {
    let node = conn.remote_id();
    // Subscribed before the device is looked at, so an unpairing in between is not missed.
    let unpaired = ctx.unpaired.subscribe();
    if !ctx.is_paired(&node) {
        conn.close(CLOSE_NOT_ALLOWED, b"not paired");
        return;
    }

    // A device that has as many connections as it may is turned away, so it cannot hold the slots of the service.
    let Some(_slot) = ctx.files_slots.take(node) else {
        conn.close(CLOSE_BUSY, b"too many connections");
        return;
    };

    tokio::select! {
        () = accept(ctx, conn) => {}
        () = until_unpaired(ctx, &node, unpaired) => conn.close(CLOSE_NOT_ALLOWED, b"not paired"),
    }
}

/// Returns when `node` is unpaired.
pub(crate) async fn until_unpaired(ctx: &Ctx, node: &EndpointId, mut unpaired: broadcast::Receiver<EndpointId>) {
    loop {
        match unpaired.recv().await {
            Ok(gone) if gone == *node => return,
            Ok(_) => {}
            // Some were missed: whether this one is among them is looked at.
            Err(broadcast::error::RecvError::Lagged(_)) => {
                if !ctx.is_paired(node) {
                    return;
                }
            }
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
}

/// Takes the requests of the connection and answers them.
async fn accept(ctx: &Arc<Ctx>, conn: &Connection) {
    let room = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
    // The answers belong to this task: when the connection ends they are dropped with it.
    let mut answering = JoinSet::new();

    loop {
        while answering.try_join_next().is_some() {}

        // Room is found before a stream is taken, so a device that opens many waits in the transport and not here. A
        // connection that ends while it waits is let go of, whatever its answers are held up by.
        let permit = tokio::select! {
            permit = Arc::clone(&room).acquire_owned() => match permit {
                Ok(permit) => permit,
                Err(_) => return,
            },
            _ = conn.closed() => return,
        };

        match timeout(IDLE, conn.accept_bi()).await {
            Ok(Ok((send, recv))) => {
                answering.spawn(answer(Arc::clone(ctx), conn.clone(), Out { send }, recv, permit));
            }
            // The connection ended.
            Ok(Err(_)) => return,
            Err(_) => {
                drop(permit);
                if room.available_permits() == MAX_IN_FLIGHT {
                    conn.close(CLOSE_DONE, b"idle");
                    return;
                }
            }
        }
    }
}

/// Answers one request on its stream.
async fn answer(ctx: Arc<Ctx>, conn: Connection, mut out: Out, mut recv: RecvStream, _room: OwnedSemaphorePermit) {
    let request = match timeout(REQUEST_TIMEOUT, frame::read_frame(&mut recv, MAX_REQUEST)).await {
        Ok(Ok(Some(Frame::Json(bytes)))) => Request::parse(&bytes),
        _ => {
            drop_stream(&mut out, &mut recv);
            return;
        }
    };

    #[cfg(test)]
    if ctx.hooks.stall.load(Ordering::Relaxed) {
        std::future::pending::<()>().await;
    }

    let done = match request {
        Ok(request) => run(&ctx, &conn, request, (&mut out, &mut recv)).await,
        Err(kind) => Err(Stop::Wire(kind)),
    };

    let done = match done {
        Err(Stop::Wire(kind)) => out.json(&Message::Error(kind), MAX_CONTROL).await,
        // Whatever else this device had under way ends with the connection.
        Err(Stop::Unpaired) => {
            conn.close(CLOSE_NOT_ALLOWED, b"not paired");
            return;
        }
        other => other,
    };

    match done {
        Ok(()) => {
            let _ = out.send.finish();
        }
        Err(_) => drop_stream(&mut out, &mut recv),
    }
}

/// Gives up the stream: what was sent is dropped and the other side is told so.
fn drop_stream(out: &mut Out, recv: &mut RecvStream) {
    let _ = out.send.reset(STREAM_ABORT);
    let _ = recv.stop(STREAM_ABORT);
}

async fn run(
    ctx: &Arc<Ctx>,
    conn: &Connection,
    request: Request,
    (out, recv): (&mut Out, &mut RecvStream),
) -> Result<(), Stop> {
    let node = &conn.remote_id();

    // What the device made in a drop box is kept while it asks.
    ctx.made.touch(node);

    // A device whose Pairpane is older does not know the requests that change things.
    #[cfg(test)]
    if request.is_newer() && ctx.hooks.old_device.load(Ordering::Relaxed) {
        return Err(WireError::Unsupported.into());
    }

    // The epoch is read before the grant, so a change that comes between the two is seen by a read as a change.
    let epoch = ctx.sharing_epoch.load(Ordering::Acquire);
    let roots = access::roots(ctx, node, request.path()).await?.ok_or(Stop::Unpaired)?;

    #[cfg(test)]
    if let Some(flood) = super::hostile::flooding(ctx, &request) {
        return super::hostile::answer(&flood, out).await;
    }

    let call = serve_upload::Call {
        ctx,
        conn,
        roots: &roots,
        epoch,
    };

    match request {
        Request::ReadDir { path } => read_dir(ctx, node, &roots, &path, out).await,
        Request::Stat { path } => look(ctx, node, &roots, &path, true, out).await,
        Request::Lstat { path } => look(ctx, node, &roots, &path, false, out).await,
        Request::Read { path, offset } => serve_read::read(ctx, node, &roots, epoch, &path, offset, out).await,
        Request::Realpath { path } => serve_write::realpath(ctx, node, &roots, &path, out).await,
        Request::Mkdir { path, mode } => serve_write::mkdir(ctx, node, &roots, (&path, mode), out).await,
        Request::Rmdir { path } => serve_write::remove(ctx, node, &roots, (&path, true), out).await,
        Request::Remove { path } => serve_write::remove(ctx, node, &roots, (&path, false), out).await,
        Request::Rename { path, to } => serve_write::rename(ctx, node, &roots, (&path, &to), out).await,
        Request::SetFolderMeta { path, mode, modified } => {
            serve_write::set_folder_meta(ctx, node, &roots, (&path, mode, modified), out).await
        }
        Request::Create { path } => serve_upload::create(&call, &path, (recv, out)).await,
        Request::Upload { path } => serve_upload::upload(&call, &path, (recv, out)).await,
        Request::Resume { path, token } => serve_upload::resume(&call, (&path, token), (recv, out)).await,
    }
}

pub(super) fn parse_path(path: &str) -> Result<RemotePath, WireError> {
    RemotePath::new(path).map_err(|_| WireError::InvalidInput)
}

async fn read_dir(ctx: &Arc<Ctx>, node: &EndpointId, roots: &[Root], path: &str, out: &mut Out) -> Result<(), Stop> {
    let entries = match access::place(&parse_path(path)?, roots)? {
        Place::Top => roots
            .iter()
            .map(|root| RemoteEntry {
                name: root.name.clone(),
                meta: folder_meta(),
            })
            .collect(),
        Place::In { root, names } => {
            let stop = Arc::new(AtomicBool::new(false));
            let _stop = StopOnDrop(Arc::clone(&stop));

            guarded::files(ctx, node, move || list_below(&root, &names, &stop)).await??
        }
    };

    for page in entries.chunks(PAGE_ENTRIES) {
        let page = page
            .iter()
            .map(|entry| WireEntry {
                name: entry.name.clone(),
                meta: entry.meta.into(),
            })
            .collect();
        out.json(&Message::Entries(page), MAX_PAGE).await?;
    }

    out.json(&Message::End(None), MAX_CONTROL).await
}

fn list_below(root: &Root, names: &[String], stop: &AtomicBool) -> Result<Vec<RemoteEntry>, WireError> {
    let Some(share) = access::open(root)? else {
        // An Inbox that is not there is empty; nothing is in it.
        return if names.is_empty() {
            Ok(Vec::new())
        } else {
            Err(WireError::NotFound)
        };
    };
    let names: Vec<&str> = names.iter().map(String::as_str).collect();

    match share.read_dir(&names, MAX_ENTRIES, stop) {
        Ok(entries) => Ok(entries),
        Err(error) => Err(why_not_a_folder(&share, &names, &error)),
    }
}

/// The kind of a failed listing: a path that leads to a file is "not a folder", whatever else is said of a refusal.
fn why_not_a_folder(share: &pairpane_core::vfs::share_root::ShareRoot, names: &[&str], error: &io::Error) -> WireError {
    let kind = WireError::of(error);
    if !matches!(kind, WireError::InvalidInput | WireError::Other) {
        return kind;
    }

    match share.lstat(names) {
        Ok(Some(RemoteMeta {
            kind: RemoteKind::File | RemoteKind::Other,
            ..
        })) => WireError::NotAFolder,
        _ => kind,
    }
}

/// Answers `stat` (`follow`) or `lstat`: a link is never followed, so `stat` of one is not there.
async fn look(
    ctx: &Arc<Ctx>,
    node: &EndpointId,
    roots: &[Root],
    path: &str,
    follow: bool,
    out: &mut Out,
) -> Result<(), Stop> {
    let meta = match access::place(&parse_path(path)?, roots)? {
        Place::Top => Some(folder_meta()),
        Place::In { root, names } => guarded::files(ctx, node, move || lstat_below(&root, &names)).await??,
    };

    let meta = meta.filter(|meta| !(follow && meta.kind == RemoteKind::Link));

    out.json(&Message::Meta(meta.map(Into::into)), MAX_CONTROL).await
}

fn lstat_below(root: &Root, names: &[String]) -> Result<Option<RemoteMeta>, WireError> {
    let Some(share) = access::open(root)? else {
        return Ok(names.is_empty().then(folder_meta));
    };
    let names: Vec<&str> = names.iter().map(String::as_str).collect();

    share.lstat(&names).map_err(|error| WireError::of(&error))
}
