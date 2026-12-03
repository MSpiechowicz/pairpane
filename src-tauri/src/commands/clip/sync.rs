//! The answer to the question about a large clipboard that is kept in step with devices (`clipboard/ask.rs`): `clip_sync_large`
//! sends it, or lets it be.
//!
//! The clipboard is read again to send, and what is read is sent only if it is the one the question was about (its
//! fingerprint is the same) and is still not marked as a secret: the user answers a question about what was on the clipboard
//! then, not about what is on it now. The devices it goes to are the ones kept in step with now, not those of the question.
//! Every message is fixed text; nothing of the clipboard is in it.

use std::sync::Arc;

use pairpane_core::model::{ClipKind, ClipSent, IpcErrorCode};
use pairpane_link::{ClipContent, Link, NodeId};
use tauri::State;
use tauri::async_runtime::spawn_blocking;

use super::{send_failure, unreadable};
use crate::clipboard::Clipboard;
use crate::clipboard::ask::Asks;
use crate::clipboard::codec::content_of;
use crate::clipboard::echo::of_taken;
use crate::clipboard::read::{Untaken, take};
use crate::clipboard::thread::ClipboardThread;
use crate::commands::devices::{LinkService, failed, paired_name};
use crate::error::{CommandError, CommandResult};

/// Answers the question `id` about a large clipboard: `send` sends it to the devices the clipboard is kept in step with
/// and answers with what it held; otherwise it is let be and the answer is `None`. A question that is not the open one any
/// more is refused.
#[tauri::command]
pub async fn clip_sync_large(
    service: State<'_, LinkService>,
    clipboard: State<'_, Clipboard>,
    id: u64,
    send: bool,
) -> CommandResult<Option<ClipSent>> {
    let link = service.link()?;

    large(link, clipboard.thread(), clipboard.syncer().asks(), id, send).await
}

/// `clip_sync_large` for `link`, with the clipboard of `thread` and the questions `asks`.
pub(in crate::commands) async fn large(
    link: Arc<Link>,
    thread: Arc<ClipboardThread>,
    asks: Arc<Asks>,
    id: u64,
    send: bool,
) -> CommandResult<Option<ClipSent>> {
    let Some(question) = asks.take(id) else {
        return Err(CommandError::fixed(
            IpcErrorCode::NotFound,
            "That clipboard is no longer on this computer.",
        ));
    };
    if !send {
        return Ok(None);
    }

    let (content, kind) = spawn_blocking(move || reread(&thread, question.fingerprint))
        .await
        .map_err(|_| CommandError::new(IpcErrorCode::Internal, "The clipboard read was interrupted."))??;
    let targets = {
        let link = Arc::clone(&link);

        spawn_blocking(move || link.clip_sync_targets())
            .await
            .map_err(|_| CommandError::new(IpcErrorCode::Internal, "The clipboard send was interrupted."))?
            .map_err(|error| failed(&error))?
    };

    deliver(&link, &targets, &content)
        .await
        .map(|()| Some(ClipSent { content: kind }))
}

/// The clipboard, as what is sent, when it is the one with `fingerprint` and not marked as a secret. Blocks.
fn reread(thread: &ClipboardThread, fingerprint: u64) -> CommandResult<(ClipContent, ClipKind)> {
    let changed = || CommandError::fixed(IpcErrorCode::InvalidInput, "The clipboard has changed.");

    let (marks, taken) = thread
        .read(|clipboard| {
            let marks = clipboard.concealed();

            Ok((marks, take(clipboard)))
        })
        .map_err(|failure| unreadable(&Untaken::Clipboard(failure)))?;
    if !marks.is_plain() {
        return Err(changed());
    }

    let taken = taken.map_err(|untaken| match untaken {
        // Nothing, or files, is not the clipboard that was asked about.
        Untaken::Empty | Untaken::Files => changed(),
        other => unreadable(&other),
    })?;
    if of_taken(&taken) != fingerprint {
        return Err(changed());
    }

    content_of(taken).map_err(|_| CommandError::fixed(IpcErrorCode::InvalidInput, "The clipboard cannot be sent."))
}

/// Sends `content` to each of `targets`. It is sent if any took it; otherwise the first failure is the answer.
async fn deliver(link: &Link, targets: &[NodeId], content: &ClipContent) -> CommandResult<()> {
    if targets.is_empty() {
        return Err(CommandError::fixed(
            IpcErrorCode::Forbidden,
            "The clipboard is not kept in step with any device.",
        ));
    }

    let mut first_failure = None;
    let mut sent = false;
    for node in targets {
        let name = paired_name(link, node)?;

        match link.send_clip_auto(node, content).await {
            Ok(()) => sent = true,
            Err(error) => {
                first_failure.get_or_insert_with(|| send_failure(&error, &name));
            }
        }
    }

    match (sent, first_failure) {
        (false, Some(failure)) => Err(failure),
        _ => Ok(()),
    }
}
