//! Sending the clipboard to a paired device, and the channel that tells the page a device sent one here.
//!
//! `clip_send` reads the clipboard of this computer (on the clipboard thread, from a blocking thread: another program can
//! hold the clipboard; the read is waited for 20 seconds where a simple call is waited for 5, because the clipboard
//! library decodes a large picture (a screenshot) on that thread while it is read), takes the shape that is sent (see `clipboard::read`), makes the PNG of a picture, and sends it over
//! the link, which starts when it is not running (a clipboard can be sent before the Devices screen was opened). The page
//! never sees the content, only what kind of thing was sent. Every message names the device by the name the user knows it
//! by, and is fixed text: nothing of the clipboard, of the device or of the system is in it.
//!
//! A clipboard that a password manager marked as a secret is sent as one (the other device keeps it out of its history of
//! clipboards); where the marks cannot be read it is sent as one too, because what is not known not to be a secret is not
//! sent as an ordinary clipboard by hand. A device whose Pairpane is older cannot take a secret: for a clipboard that is
//! marked, the user is told to update it there, and it is not sent as an ordinary one; for one whose marks were only not
//! known (the system was slow to say), it is sent as an ordinary one, as nothing says it is a secret, and no more is made of
//! it. (The clipboard kept in step by itself never sends one: see `clipboard/watch.rs`.)
//! `clip_sync_large` (`clip/sync.rs`) answers the question about a large clipboard that is kept in step.
//!
//! Files on the clipboard are not sent as a clipboard: they are copied into the Inbox of the device by the jobs of the list
//! of transfers (`clip/files.rs`), and the page is told how many items were queued. That path never asks for the marks of the
//! clipboard (nothing of the content is sent as such, and the files are not a secret of the clipboard's), and it is never
//! taken by the clipboard that is kept in step by itself.
//!
//! `clip_subscribe` is the app-level channel of what comes in (as `menu_subscribe` and `ops_subscribe`): the page registers
//! it when it loads, and it never starts the link.

use std::future::Future;
use std::sync::Arc;

use pairpane_core::model::{ClipEvent, ClipKind, ClipSendOutcome, IpcErrorCode};
use pairpane_link::{ClipContent, Error, Link, NodeId};
use tauri::State;
use tauri::async_runtime::spawn_blocking;
use tauri::ipc::Channel;

use super::devices::{LinkService, failed, paired_name, parse_node_id};
use super::ops::Ops;
use super::remote::Remotes;
use crate::clipboard::Clipboard;
use crate::clipboard::backend::{Concealment, Failure, FileList};
use crate::clipboard::codec::{Unencoded, content_of};
use crate::clipboard::read::{Taken, Untaken, take};
use crate::clipboard::thread::ClipboardThread;
use crate::error::{CommandError, CommandResult};

/// Registers the channel that tells the page a clipboard came in from a device. The page calls it when it loads; a later
/// call replaces the earlier channel (after a reload). It does not start the device link.
#[tauri::command]
pub fn clip_subscribe(clipboard: State<'_, Clipboard>, on_event: Channel<ClipEvent>) {
    clipboard.events().subscribe(on_event);
}

/// Sends the clipboard of this computer to the paired device `node_id`, and answers with what was done. A text, formatted
/// text or picture is sent, and the device makes it its own clipboard, if it takes it (its user can turn that off for this
/// computer); files (and folders) are queued to be copied into the Inbox of the device, and the answer is how many.
#[tauri::command]
pub async fn clip_send(
    service: State<'_, LinkService>,
    clipboard: State<'_, Clipboard>,
    ops: State<'_, Ops>,
    remotes: State<'_, Remotes>,
    node_id: String,
) -> CommandResult<ClipSendOutcome> {
    let node = parse_node_id(&node_id)?;
    let link = service.ensure_started().await.map_err(|error| {
        tracing::warn!(kind = error.kind(), "the device link did not start");

        error.into_command_error()
    })?;

    send(link, clipboard.thread(), node, &ops, &remotes).await
}

/// `clip_send` for the device `node` of `link`, with the clipboard of `thread`, and the transfers `ops` and sites `remotes`
/// that files are copied with.
pub(super) async fn send(
    link: Arc<Link>,
    thread: Arc<ClipboardThread>,
    node: NodeId,
    ops: &Ops,
    remotes: &Remotes,
) -> CommandResult<ClipSendOutcome> {
    // A device that is not paired is refused before the clipboard is read.
    let name = paired_name(&link, &node)?;

    let found = spawn_blocking(move || read(&thread))
        .await
        .map_err(|_| CommandError::new(IpcErrorCode::Internal, "The clipboard read was interrupted."))??;
    let (content, kind, marks) = match found {
        Found::Files(list) => return files::send_files(link, node, &name, &list, ops, remotes).await,
        Found::Content(content, kind, marks) => (content, kind, marks),
    };

    send_by_marks(
        marks,
        || link.send_clip_concealed(&node, &content),
        || link.send_clip(&node, &content),
    )
    .await
    .map_err(|error| manual_failure(&error, marks, &name))?;

    Ok(ClipSendOutcome::Sent { content: kind })
}

/// Sends a clipboard by what its marks say: an ordinary one as it is, a secret as a secret. A secret is never sent as an
/// ordinary clipboard. Marks that were not known are tried as a secret first (what is not known not to be one is not sent as
/// an ordinary one by hand), and when the device cannot take a secret (its Pairpane is older) the clipboard is sent as an
/// ordinary one then, once: nothing says it is a secret, only that the system did not say.
async fn send_by_marks<C, P>(
    marks: Concealment,
    concealed: impl FnOnce() -> C,
    plain: impl FnOnce() -> P,
) -> Result<(), Error>
where
    C: Future<Output = Result<(), Error>>,
    P: Future<Output = Result<(), Error>>,
{
    match marks {
        Concealment::Plain => plain().await,
        Concealment::Concealed => concealed().await,
        Concealment::Unknown => match concealed().await {
            Err(Error::NeedsUpdate) => plain().await,
            other => other,
        },
    }
}

/// What the page is told of a clipboard that was not sent by hand: a secret that the device cannot take is told apart (it is
/// not sent as an ordinary clipboard, so the user has to update the device); every other failure is told as it is.
fn manual_failure(error: &Error, marks: Concealment, name: &str) -> CommandError {
    match error {
        Error::NeedsUpdate if marks == Concealment::Concealed => CommandError::fixed(
            IpcErrorCode::Unsupported,
            format!("Update Pairpane on {name} to send it a password."),
        ),
        _ => send_failure(error, name),
    }
}

/// What the clipboard holds, as it is sent.
enum Found {
    /// Files and folders of this computer: they are copied into the Inbox of the device.
    Files(FileList),
    /// Content that is sent as a clipboard, and what its marks say (a secret, or not known not to be, or neither).
    Content(ClipContent, ClipKind, Concealment),
}

/// What one look at the clipboard found, on the clipboard thread.
enum Looked {
    Files(FileList),
    Content(Concealment, Result<Taken, Untaken>),
}

/// The clipboard, as what is sent. Blocks (the clipboard thread is waited for, the picture is encoded), so it runs on a
/// blocking thread.
///
/// Files are looked for first, as a file manager puts their paths on the clipboard as text as well, which is not what the user
/// copied (see `clipboard::read`). Files are not asked about marks; for the rest the marks are asked before the content is read.
fn read(thread: &ClipboardThread) -> CommandResult<Found> {
    let looked = thread
        .read(|clipboard| {
            // A clipboard that cannot be asked for its files is one that cannot be used, as it is for any other read.
            if let Some(files) = clipboard.files()? {
                return Ok(Looked::Files(files));
            }
            let marks = clipboard.concealed();

            Ok(Looked::Content(marks, take(clipboard)))
        })
        .map_err(|failure| unreadable(&Untaken::Clipboard(failure)))?;
    let (marks, taken) = match looked {
        Looked::Files(files) => return Ok(Found::Files(files)),
        Looked::Content(marks, taken) => (marks, taken),
    };
    let taken = taken.map_err(|untaken| unreadable(&untaken))?;

    let (content, kind) = content_of(taken).map_err(|error| match error {
        Unencoded::TooLarge => too_large(),
        Unencoded::Invalid => CommandError::fixed(
            IpcErrorCode::InvalidInput,
            "The picture on the clipboard cannot be sent.",
        ),
    })?;

    Ok(Found::Content(content, kind, marks))
}

/// What the page is told of a clipboard that has nothing to send.
fn unreadable(untaken: &Untaken) -> CommandError {
    match untaken {
        // Files were not on the clipboard when it was looked at for them, and are when it is read: it was copied in between.
        Untaken::Files => CommandError::fixed(
            IpcErrorCode::Busy,
            "The clipboard changed while it was read. Try again.",
        ),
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
        Error::ClipSyncOff => (
            IpcErrorCode::Forbidden,
            format!("The clipboard is not kept in step with {name} on this computer."),
        ),
        Error::ClipTooLarge => return too_large(),
        other => return failed(other),
    };
    tracing::debug!("a clipboard was not sent");

    CommandError::fixed(code, message)
}

mod files;
pub mod sync;

#[cfg(test)]
mod files_tests;
#[cfg(test)]
mod tests;
