//! What a paired device may reach on this computer: reading it, changing it, and choosing a folder to share.
//!
//! The page never names a folder: `devices_share_add` opens the system's folder picker here, so a path that is shared is one
//! the user chose in a dialog of the shell. Giving a device the whole computer is asked about in a native dialog too (the
//! page cannot answer it), and only when it widens what the device could reach; narrowing needs no question. Both questions
//! sit behind [`Prompts`], so tests answer them without a screen.
//!
//! Writing the sharing file and waiting for a dialog block, so each command that does either runs on a blocking thread.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use pairpane_core::model::{DeviceSharing, IpcErrorCode, ShareAccess, SharingChange};
use pairpane_link::{Link, NodeId};
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use super::connect::paired_name;
use super::{LinkService, convert, failed};
use crate::commands::edit::ask_user;
use crate::error::{CommandError, CommandResult};

/// What the user is asked, in dialogs of the shell. Both block until the answer, so they are called on a blocking thread.
pub(super) trait Prompts: Send + Sync {
    /// The folder the user picked; `None` when the picker was cancelled or the pick is not a folder of this computer.
    fn pick_folder(&self) -> Option<PathBuf>;

    /// Whether the user lets the device `name` read every file of this computer.
    fn allow_full_access(&self, name: &str) -> bool;
}

/// The dialogs of the app.
struct Native(AppHandle);

impl Prompts for Native {
    fn pick_folder(&self) -> Option<PathBuf> {
        // One picker on the screen at a time: one that comes while another is open waits for it.
        static ON_SCREEN: Mutex<()> = Mutex::new(());
        let _on_screen = ON_SCREEN.lock().unwrap_or_else(PoisonError::into_inner);

        self.0
            .dialog()
            .file()
            .set_title("Choose a folder to share")
            .blocking_pick_folder()
            .and_then(|picked| picked.into_path().ok())
    }

    fn allow_full_access(&self, name: &str) -> bool {
        ask_user(&self.0, full_access_question(name))
    }
}

/// The question about full access.
fn full_access_question(name: &str) -> String {
    format!("Let {name} read every file on this computer, including your home folder? It can only read for now.")
}

/// The text of the refusal when the user does not give full access (kept as it is, though the code is `Forbidden`).
const NOT_GIVEN: &str = "Full access was not given.";

/// What the paired device may reach on this computer now.
#[tauri::command]
pub async fn devices_sharing(service: State<'_, LinkService>, node_id: String) -> CommandResult<DeviceSharing> {
    let link = service.link()?;
    let node = convert::parse_node_id(&node_id)?;

    link.sharing(&node).map_err(|error| failed(&error))
}

/// Applies one change to what the device may reach, and answers with what it may reach now. Full access is asked about
/// first, unless the device has it already.
#[tauri::command]
pub async fn devices_sharing_change(
    app: AppHandle,
    service: State<'_, LinkService>,
    node_id: String,
    change: SharingChange,
) -> CommandResult<DeviceSharing> {
    let link = service.link()?;
    let node = convert::parse_node_id(&node_id)?;

    change_sharing(link, Arc::new(Native(app)), node, change).await
}

/// Shares a folder that the user picks with the device (read-only unless `writable`), and answers with what the device may
/// reach now: `None` when the picker was cancelled. A device that could reach the Inbox only reaches the shared folders
/// from now on, so the folder it was just given shows; full access stays as it is.
#[tauri::command]
pub async fn devices_share_add(
    app: AppHandle,
    service: State<'_, LinkService>,
    node_id: String,
    writable: bool,
) -> CommandResult<Option<DeviceSharing>> {
    let link = service.link()?;
    let node = convert::parse_node_id(&node_id)?;

    add_share(link, Arc::new(Native(app)), node, writable).await
}

/// `devices_sharing_change` with the questions answered by `prompts`.
pub(super) async fn change_sharing(
    link: Arc<Link>,
    prompts: Arc<dyn Prompts>,
    node: NodeId,
    change: SharingChange,
) -> CommandResult<DeviceSharing> {
    on_thread(move || {
        let current = link.sharing(&node).map_err(|error| failed(&error))?;

        let widens = matches!(
            change,
            SharingChange::Access {
                access: ShareAccess::Full
            }
        ) && current.access != ShareAccess::Full;
        if widens && !prompts.allow_full_access(&paired_name(&link, &node)?) {
            return Err(CommandError::fixed(IpcErrorCode::Forbidden, NOT_GIVEN));
        }

        link.set_sharing(&node, change).map_err(|error| failed(&error))
    })
    .await
}

/// `devices_share_add` with the folder picked by `prompts`.
pub(super) async fn add_share(
    link: Arc<Link>,
    prompts: Arc<dyn Prompts>,
    node: NodeId,
    writable: bool,
) -> CommandResult<Option<DeviceSharing>> {
    on_thread(move || {
        // A device that is not paired is refused before the user is asked for a folder.
        let current = link.sharing(&node).map_err(|error| failed(&error))?;

        let Some(folder) = prompts.pick_folder() else {
            return Ok(None);
        };
        let mut shared = link
            .add_share(&node, &folder, writable)
            .map_err(|error| failed(&error))?;

        if current.access == ShareAccess::Inbox {
            let access = SharingChange::Access {
                access: ShareAccess::Folders,
            };
            shared = link.set_sharing(&node, access).map_err(|error| failed(&error))?;
        }

        Ok(Some(shared))
    })
    .await
}

/// Runs `work` on a blocking thread.
async fn on_thread<T: Send + 'static>(work: impl FnOnce() -> CommandResult<T> + Send + 'static) -> CommandResult<T> {
    spawn_blocking(work)
        .await
        .map_err(|_| CommandError::new(IpcErrorCode::Internal, "the change was interrupted"))?
}
