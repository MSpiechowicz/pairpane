//! Sending the clipboard to a paired device, and the channel that tells the page a device sent one here.
//!
//! `clip_send` reads the clipboard of this computer (on the clipboard thread, from a blocking thread: another program can
//! hold the clipboard; the read is waited for 20 seconds where a simple call is waited for 5, because the clipboard
//! library decodes a large picture (a screenshot) on that thread while it is read), takes the shape that is sent (see `clipboard::read`), makes the PNG of a picture, and sends it over
//! the link, which starts when it is not running (a clipboard can be sent before the Devices screen was opened). The page
//! never sees the content, only what kind of thing was sent. Every message names the device by the name the user knows it
//! by, and is fixed text: nothing of the clipboard, of the device or of the system is in it.
//!
//! `clip_subscribe` is the app-level channel of what comes in (as `menu_subscribe` and `ops_subscribe`): the page registers
//! it when it loads, and it never starts the link.

use std::sync::Arc;

use pairpane_core::model::{ClipEvent, ClipKind, ClipSent, IpcErrorCode};
use pairpane_link::{ClipContent, Error, Link, NodeId};
use tauri::State;
use tauri::async_runtime::spawn_blocking;
use tauri::ipc::Channel;

use super::devices::{LinkService, failed, paired_name, parse_node_id};
use crate::clipboard::Clipboard;
use crate::clipboard::backend::Failure;
use crate::clipboard::codec::{Unencoded, encode_png};
use crate::clipboard::read::{Taken, Untaken, take};
use crate::clipboard::thread::ClipboardThread;
use crate::error::{CommandError, CommandResult};

/// Registers the channel that tells the page a clipboard came in from a device. The page calls it when it loads; a later
/// call replaces the earlier channel (after a reload). It does not start the device link.
#[tauri::command]
pub fn clip_subscribe(clipboard: State<'_, Clipboard>, on_event: Channel<ClipEvent>) {
    clipboard.events().subscribe(on_event);
}

/// Sends the clipboard of this computer to the paired device `node_id`, and answers with what kind of thing it was. The
/// device makes it its own clipboard, if it takes it (its user can turn that off for this computer).
#[tauri::command]
pub async fn clip_send(
    service: State<'_, LinkService>,
    clipboard: State<'_, Clipboard>,
    node_id: String,
) -> CommandResult<ClipSent> {
    let node = parse_node_id(&node_id)?;
    let link = service.ensure_started().await.map_err(|error| {
        tracing::warn!(kind = error.kind(), "the device link did not start");

        error.into_command_error()
    })?;

    send(link, clipboard.thread(), node).await
}

/// `clip_send` for the device `node` of `link`, with the clipboard of `thread`.
pub(super) async fn send(link: Arc<Link>, thread: Arc<ClipboardThread>, node: NodeId) -> CommandResult<ClipSent> {
    // A device that is not paired is refused before the clipboard is read.
    let name = paired_name(&link, &node)?;

    let (content, kind) = spawn_blocking(move || read(&thread))
        .await
        .map_err(|_| CommandError::new(IpcErrorCode::Internal, "The clipboard read was interrupted."))??;

    link.send_clip(&node, &content)
        .await
        .map_err(|error| send_failure(&error, &name))?;

    Ok(ClipSent { content: kind })
}

/// The clipboard, as what is sent. Blocks (the clipboard thread is waited for, the picture is encoded), so it runs on a
/// blocking thread.
fn read(thread: &ClipboardThread) -> CommandResult<(ClipContent, ClipKind)> {
    let taken = thread
        .read(|clipboard| Ok(take(clipboard)))
        .map_err(|failure| unreadable(&Untaken::Clipboard(failure)))?
        .map_err(|untaken| unreadable(&untaken))?;

    match taken {
        Taken::Text(text) => Ok((ClipContent::Text(text), ClipKind::Text)),
        Taken::Html { html, alt } => Ok((ClipContent::Html { html, alt }, ClipKind::RichText)),
        Taken::Image(picture) => {
            let png = encode_png(&picture).map_err(|error| match error {
                Unencoded::TooLarge => too_large(),
                Unencoded::Invalid => CommandError::fixed(
                    IpcErrorCode::InvalidInput,
                    "The picture on the clipboard cannot be sent.",
                ),
            })?;

            Ok((ClipContent::Png(png), ClipKind::Image))
        }
    }
}

/// What the page is told of a clipboard that has nothing to send.
fn unreadable(untaken: &Untaken) -> CommandError {
    match untaken {
        Untaken::Files => CommandError::fixed(IpcErrorCode::Unsupported, "Files on the clipboard are not sent yet."),
        Untaken::Empty => CommandError::fixed(IpcErrorCode::InvalidInput, "The clipboard is empty."),
        Untaken::Clipboard(Failure::TimedOut) => CommandError::fixed(
            IpcErrorCode::Timeout,
            "The clipboard did not answer in time. Try again.",
        ),
        Untaken::Clipboard(Failure::Busy) => {
            CommandError::fixed(IpcErrorCode::Busy, "The clipboard is busy. Try again.")
        }
        Untaken::Clipboard(_) => CommandError::fixed(IpcErrorCode::Io, "The clipboard could not be read."),
    }
}

fn too_large() -> CommandError {
    CommandError::fixed(
        IpcErrorCode::InvalidInput,
        "The clipboard is too large to send. A text can be up to 16 MiB and a picture up to 64 MiB.",
    )
}

/// What the page is told of a clipboard that was not sent to the device `name`.
pub(super) fn send_failure(error: &Error, name: &str) -> CommandError {
    let (code, message) = match error {
        Error::ClipNotAccepted => (
            IpcErrorCode::Forbidden,
            format!("{name} doesn't accept clipboard from this computer."),
        ),
        Error::NeedsUpdate => (
            IpcErrorCode::Unsupported,
            format!("Update Pairpane on {name} to send it the clipboard."),
        ),
        Error::Busy => (
            IpcErrorCode::Busy,
            format!("{name} is still receiving a clipboard. Try again."),
        ),
        Error::NotPairedThere => (
            IpcErrorCode::Forbidden,
            format!("{name} does not have this computer paired. Pair them again."),
        ),
        Error::ClipRejected => (IpcErrorCode::Io, format!("{name} could not use that clipboard.")),
        Error::PairingTimedOut => (IpcErrorCode::Timeout, format!("{name} did not answer in time.")),
        Error::Unreachable(_) => (IpcErrorCode::Io, format!("{name} could not be reached.")),
        Error::ClipTooLarge => return too_large(),
        other => return failed(other),
    };
    tracing::debug!("a clipboard was not sent");

    CommandError::fixed(code, message)
}

#[cfg(test)]
mod tests;
