//! Which paired devices may send their clipboard to this computer: a switch per device, on until the user turns it off
//! (see `pairpane_link::ClipStore`). Reading it and writing it touch a file, so each command runs on a blocking thread.

use std::sync::Arc;

use pairpane_link::{Link, NodeId};
use tauri::State;

use super::sharing::on_thread;
use super::{LinkService, convert, failed};
use crate::error::CommandResult;

/// Whether the clipboard of the paired device is accepted.
#[tauri::command]
pub async fn devices_clip_accept(service: State<'_, LinkService>, node_id: String) -> CommandResult<bool> {
    let link = service.link()?;
    let node = convert::parse_node_id(&node_id)?;

    accepts(link, node).await
}

/// Accepts, or turns away, the clipboard of the paired device. It applies to the next clipboard it sends.
#[tauri::command]
pub async fn devices_clip_accept_set(
    service: State<'_, LinkService>,
    node_id: String,
    accept: bool,
) -> CommandResult<()> {
    let link = service.link()?;
    let node = convert::parse_node_id(&node_id)?;

    set_accepts(link, node, accept).await
}

/// `devices_clip_accept` for the device `node` of `link`.
pub(super) async fn accepts(link: Arc<Link>, node: NodeId) -> CommandResult<bool> {
    on_thread(move || link.clip_accept(&node).map_err(|error| failed(&error))).await
}

/// `devices_clip_accept_set` for the device `node` of `link`.
pub(super) async fn set_accepts(link: Arc<Link>, node: NodeId, accept: bool) -> CommandResult<()> {
    on_thread(move || link.set_clip_accept(&node, accept).map_err(|error| failed(&error))).await
}
