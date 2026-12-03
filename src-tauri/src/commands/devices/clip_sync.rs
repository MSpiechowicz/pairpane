//! Which paired devices the clipboard is kept in step with: a choice per device, off until the user turns it on (see
//! `pairpane_link::ClipStore`). Both computers must turn it on for it to work, and turning it on takes the device's
//! clipboard too (so the answer of `devices_clip_accept` changes with it). Reading it and writing it touch a file, so each
//! command runs on a blocking thread; turning it on starts the watch of the clipboard (`clipboard/watch.rs`).

use std::sync::Arc;

use pairpane_link::{Link, NodeId};
use tauri::State;

use super::sharing::on_thread;
use super::{LinkService, convert, failed};
use crate::clipboard::{Clipboard, Syncer};
use crate::error::CommandResult;

/// Whether the clipboard is kept in step with the paired device (on this side; the device must turn it on as well).
#[tauri::command]
pub async fn devices_clip_sync(service: State<'_, LinkService>, node_id: String) -> CommandResult<bool> {
    let link = service.link()?;
    let node = convert::parse_node_id(&node_id)?;

    syncs(link, node).await
}

/// Keeps the clipboard in step with the paired device, or stops. Turning it on also accepts its clipboard, and turning
/// accepting off turns it off: the page reads both again.
#[tauri::command]
pub async fn devices_clip_sync_set(
    service: State<'_, LinkService>,
    clipboard: State<'_, Clipboard>,
    node_id: String,
    sync: bool,
) -> CommandResult<()> {
    let link = service.link()?;
    let node = convert::parse_node_id(&node_id)?;

    set_syncs(link, clipboard.syncer(), node, sync).await
}

/// `devices_clip_sync` for the device `node` of `link`.
pub(super) async fn syncs(link: Arc<Link>, node: NodeId) -> CommandResult<bool> {
    on_thread(move || link.clip_sync(&node).map_err(|error| failed(&error))).await
}

/// `devices_clip_sync_set` for the device `node` of `link`.
pub(super) async fn set_syncs(link: Arc<Link>, syncer: Syncer, node: NodeId, sync: bool) -> CommandResult<()> {
    on_thread(move || {
        link.set_clip_sync(&node, sync).map_err(|error| failed(&error))?;
        syncer.chosen(&link, &node, sync);

        Ok(())
    })
    .await
}
