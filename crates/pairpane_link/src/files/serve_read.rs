//! The answer to a `read`: the bytes of one regular file from an offset, in frames, then the BLAKE3 of what was sent.
//!
//! The file is read by one task for blocking work that runs ahead of the stream by two frames, so the disk and the
//! network work at the same time and a slow reader holds back the disk. Between frames what the device may reach is looked
//! at: when it has changed (the epoch of the sharing moved, or the device was unpaired) the grant is worked out again, and
//! a read whose root is no longer the same folder is stopped with `permissionDenied`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use iroh::EndpointId;
use pairpane_core::vfs::share_root::meta_of;
use pairpane_core::vfs::{RemoteKind, RemoteMeta};
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::access::{self, Place, Root};
use super::frame::{DATA, HEADER, MAX_CONTROL, MAX_DATA, header};
use super::guarded;
use super::proto::{Message, Trailer, WireError};
use super::serve::{Out, Stop, StopOnDrop, WRITE_STALL, parse_path};
use super::slots::SlotGuard;
use crate::link::ctx::Ctx;

/// How long the next piece of the file is waited for. A read of the disk that hangs (a share on a network drive that has
/// gone away) ends the answer after this, and not the slot of the connection with it.
const PIECE_WAIT: Duration = WRITE_STALL;

/// What the task that reads the file hands over.
enum Piece {
    /// A frame of the file's bytes, its header in front.
    Frame(Vec<u8>),
    /// The file is read to its end.
    End(Trailer),
    /// Reading failed.
    Failed(WireError),
}

/// Why the task that reads stops without an answer.
enum Ended {
    /// The answer was given up.
    Given,
    Failed(std::io::Error),
}

pub(super) async fn read(
    ctx: &Arc<Ctx>,
    node: &EndpointId,
    roots: &[Root],
    epoch: u64,
    path: &str,
    offset: u64,
    out: &mut Out,
) -> Result<(), Stop> {
    let (root, names) = match access::place(&parse_path(path)?, roots)? {
        Place::In { root, names } if !names.is_empty() => (root, names),
        // The top and a root are folders.
        _ => return Err(WireError::NotAFile.into()),
    };

    let opening = root.clone();
    let (file, meta) = guarded::files(ctx, node, move || open_file(&opening, &names)).await??;
    if offset > meta.size {
        return Err(WireError::InvalidInput.into());
    }

    // The task that reads the file is a blocking call of the device too, and stays counted until it returns, even when
    // the answer is given up while it is stuck. It is asked for before the other side is told the file is open.
    let held = guarded::take(ctx, node)?;

    out.json(&Message::Opened { meta: meta.into() }, MAX_CONTROL).await?;

    #[cfg(test)]
    if ctx.hooks.stall_data.load(Ordering::Relaxed) {
        std::future::pending::<()>().await;
    }

    stream(ctx, node, &root, epoch, Source { file, offset, held }, out).await
}

/// Opens the file below the root, with the kind of the failure told.
fn open_file(root: &Root, names: &[String]) -> Result<(File, RemoteMeta), WireError> {
    let Some(share) = access::open(root)? else {
        return Err(WireError::NotFound);
    };
    let names: Vec<&str> = names.iter().map(String::as_str).collect();

    match share.open_file(&names) {
        Ok(opened) => Ok(opened),
        Err(error) => {
            let kind = WireError::of(&error);
            let is_folder = matches!(
                share.lstat(&names),
                Ok(Some(RemoteMeta {
                    kind: RemoteKind::Dir,
                    ..
                }))
            );

            Err(
                if is_folder && matches!(kind, WireError::InvalidInput | WireError::Other) {
                    WireError::NotAFile
                } else {
                    kind
                },
            )
        }
    }
}

/// What the task that reads a file is given.
struct Source {
    file: File,
    offset: u64,
    /// The place of the task among the blocking calls of the device, kept until it returns.
    held: SlotGuard,
}

async fn stream(
    ctx: &Arc<Ctx>,
    node: &EndpointId,
    root: &Root,
    mut epoch: u64,
    source: Source,
    out: &mut Out,
) -> Result<(), Stop> {
    let (send, mut pieces) = mpsc::channel(2);
    let stop = Arc::new(AtomicBool::new(false));
    let _stop = StopOnDrop(Arc::clone(&stop));
    #[cfg(test)]
    let (hang, stuck) = (Arc::clone(&ctx.hooks.hang_read), Arc::clone(&ctx.hooks.stuck_read));
    let Source { file, offset, held } = source;

    drop(guarded::spawn(held, move || {
        #[cfg(test)]
        {
            hold(&hang, &stop);
            guarded::hold(&stuck);
        }

        produce(file, offset, &send, &stop);
    }));

    loop {
        let piece = match timeout(piece_wait(ctx), pieces.recv()).await {
            Ok(Some(piece)) => piece,
            // The task ended without saying how.
            Ok(None) => return Err(WireError::Other.into()),
            // The task is stuck in a read that does not return; it stops when it does (see `StopOnDrop`).
            Err(_) => return Err(Stop::Broken),
        };

        let now = ctx.sharing_epoch.load(Ordering::Acquire);
        if now != epoch {
            if !is_still_granted(ctx, node, root).await? {
                return Err(WireError::PermissionDenied.into());
            }
            epoch = now;
        }

        match piece {
            Piece::Frame(frame) => out.raw(&tampered(ctx, frame)).await?,
            Piece::End(trailer) => return out.json(&Message::End(Some(trailer)), MAX_CONTROL).await,
            Piece::Failed(kind) => return Err(kind.into()),
        }
    }
}

#[cfg(not(test))]
fn piece_wait(_ctx: &Ctx) -> Duration {
    PIECE_WAIT
}

/// The wait that a test shortens.
#[cfg(test)]
fn piece_wait(ctx: &Ctx) -> Duration {
    match ctx.hooks.piece_wait_ms.load(Ordering::Relaxed) {
        0 => PIECE_WAIT,
        millis => Duration::from_millis(millis),
    }
}

/// Holds the reading task back while a test says its disk hangs, and until the answer is given up.
#[cfg(test)]
pub(super) fn hold(hang: &AtomicBool, stop: &AtomicBool) {
    while hang.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The frame as it is sent: what a test changes in it.
#[cfg(test)]
fn tampered(ctx: &Ctx, mut frame: Vec<u8>) -> Vec<u8> {
    if ctx.hooks.corrupt.load(Ordering::Relaxed) {
        frame[HEADER] ^= 0xFF;
    }

    frame
}

#[cfg(not(test))]
fn tampered(_ctx: &Ctx, frame: Vec<u8>) -> Vec<u8> {
    frame
}

/// Whether the device has the same root (the same name for the same folder) now, whatever it may do in it. This is told from
/// what is in memory, with no place among the blocking calls of the device, so it does not fail for the device having them
/// all taken; `busy` only when it cannot be told in time.
async fn is_still_granted(ctx: &Arc<Ctx>, node: &EndpointId, root: &Root) -> Result<bool, WireError> {
    let (work_ctx, work_node, work_root) = (Arc::clone(ctx), *node, root.clone());

    guarded::quick(ctx, move || {
        access::rights_now(&work_ctx, &work_node, &work_root).is_some()
    })
    .await
}

/// Reads the file from `offset` to its end in frames, hashing what it hands over.
fn produce(mut file: File, offset: u64, send: &mpsc::Sender<Piece>, stop: &AtomicBool) {
    let ended = (|| {
        file.seek(SeekFrom::Start(offset)).map_err(Ended::Failed)?;

        let mut hasher = blake3::Hasher::new();
        let mut bytes = 0u64;

        loop {
            let mut frame = vec![0u8; HEADER + MAX_DATA];
            let count = match file.read(&mut frame[HEADER..]) {
                Ok(count) => count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(Ended::Failed(error)),
            };
            if count == 0 {
                break;
            }

            hasher.update(&frame[HEADER..HEADER + count]);
            bytes += count as u64;

            frame.truncate(HEADER + count);
            frame[..HEADER].copy_from_slice(&header(DATA, count));
            if stop.load(Ordering::Relaxed) || send.blocking_send(Piece::Frame(frame)).is_err() {
                return Err(Ended::Given);
            }
        }

        let meta = meta_of(&file).map_err(Ended::Failed)?;

        Ok(Trailer {
            bytes,
            blake3: hasher.finalize().to_hex().to_string(),
            meta: meta.into(),
        })
    })();

    let last = match ended {
        Ok(trailer) => Piece::End(trailer),
        Err(Ended::Given) => return,
        Err(Ended::Failed(error)) => Piece::Failed(WireError::of(&error)),
    };
    let _ = send.blocking_send(last);
}
