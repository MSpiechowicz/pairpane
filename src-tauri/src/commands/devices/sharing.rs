//! What a paired device may reach on this computer: reading it, changing it, and choosing a folder to share.
//!
//! The page never names a folder: `devices_share_add` opens the system's folder picker here, so a path that is shared is one
//! the user chose in a dialog of the shell. Giving a device the whole computer, or the right to change a folder, is asked
//! about in a native dialog too (the page cannot answer it), and only when it widens what the device could do; narrowing
//! needs no question. The dialogs (and the picker of the Inbox, see `inbox.rs`) sit behind [`Prompts`], so tests answer
//! them without a screen.
//!
//! Writing the sharing file and waiting for a dialog block, so each command that does either runs on a blocking thread.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use pairpane_core::model::{DeviceSharing, IpcErrorCode, ShareAccess, SharedFolder, SharingChange};
use pairpane_link::{Link, NodeId};
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

use super::connect::paired_name;
use super::{LinkService, convert, failed};
use crate::commands::edit::ask_user;
use crate::error::{CommandError, CommandResult};

/// What the user is asked, in dialogs of the shell. All block until the answer, so they are called on a blocking thread.
pub(super) trait Prompts: Send + Sync {
    /// The folder the user picked; `None` when the picker was cancelled or the pick is not a folder of this computer.
    fn pick_folder(&self) -> Option<PathBuf>;

    /// The folder the user picked for the Inbox; `None` when the picker was cancelled or the pick is not a folder of this
    /// computer.
    fn pick_inbox(&self) -> Option<PathBuf>;

    /// Whether the user lets `folder`, which already has files in it, be the Inbox, which every paired device can look into and
    /// add files to.
    fn allow_inbox(&self, folder: &str) -> bool;

    /// Whether the user lets the device `name` reach every file of this computer, and change and delete them.
    fn allow_full_access(&self, name: &str) -> bool;

    /// Whether the user lets the device `device` change and delete what is in `folder`; `holds_app_data` when that folder
    /// holds the data folder of this app, so the question warns about it.
    fn allow_writing(&self, device: &str, folder: &str, holds_app_data: bool) -> bool;

    /// The data folder of this app (where the paired devices and the sharing are kept); `None` when there is none.
    fn app_data_dir(&self) -> Option<PathBuf>;
}

/// The dialogs of the app.
pub(super) struct Native(AppHandle);

impl Native {
    pub(super) fn new(app: AppHandle) -> Self {
        Self(app)
    }

    fn pick(&self, title: &str) -> Option<PathBuf> {
        // One picker on the screen at a time: one that comes while another is open waits for it.
        static ON_SCREEN: Mutex<()> = Mutex::new(());
        let _on_screen = ON_SCREEN.lock().unwrap_or_else(PoisonError::into_inner);

        self.0
            .dialog()
            .file()
            .set_title(title)
            .blocking_pick_folder()
            .and_then(|picked| picked.into_path().ok())
    }
}

impl Prompts for Native {
    fn pick_folder(&self) -> Option<PathBuf> {
        self.pick("Choose a folder to share")
    }

    fn pick_inbox(&self) -> Option<PathBuf> {
        self.pick("Choose the Inbox folder")
    }

    fn allow_inbox(&self, folder: &str) -> bool {
        ask_user(&self.0, inbox_question(folder))
    }

    fn allow_full_access(&self, name: &str) -> bool {
        ask_user(&self.0, full_access_question(name))
    }

    fn allow_writing(&self, device: &str, folder: &str, holds_app_data: bool) -> bool {
        ask_user(&self.0, writing_question(device, folder, holds_app_data))
    }

    fn app_data_dir(&self) -> Option<PathBuf> {
        // The folder the service is given at start (see `manage_devices` in `lib.rs`).
        self.0.path().app_data_dir().ok()
    }
}

/// The question about full access.
pub(super) fn full_access_question(name: &str) -> String {
    format!(
        "Let {name} see your home folder and the whole disk, and change and delete files there? That is as powerful as letting it run programs as you. Only do this for a device you fully trust."
    )
}

/// The question about using a folder that is not empty as the Inbox.
pub(super) fn inbox_question(folder: &str) -> String {
    format!(
        "{folder} already has files in it. Every paired device can see what is in the Inbox and add files to it. Use it as the Inbox?"
    )
}

/// The question about letting a device change and delete what is in a folder; `holds_app_data` adds that the folder holds
/// the data folder of Pairpane.
pub(super) fn writing_question(device: &str, folder: &str, holds_app_data: bool) -> String {
    let question = format!("Let {device} change and delete files in {folder}?");
    if !holds_app_data {
        return question;
    }

    format!(
        "{question} This folder holds Pairpane's own data folder, so the device could change Pairpane's own settings, including which devices are paired."
    )
}

/// Whether `folder` is, or holds, the data folder `data`. A path that cannot be resolved is taken as it is written.
fn holds_data_folder(folder: &str, data: Option<&Path>) -> bool {
    let Some(data) = data else { return false };
    let resolve = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());

    resolve(data).starts_with(resolve(Path::new(folder)))
}

/// The text of the refusal when the user does not give full access (kept as it is, though the code is `Forbidden`).
const NOT_GIVEN: &str = "Full access was not given.";

/// The text of the refusal when the user does not let a device write.
const WRITING_NOT_ALLOWED: &str = "Writing was not allowed.";

/// What the paired device may reach on this computer now.
#[tauri::command]
pub async fn devices_sharing(service: State<'_, LinkService>, node_id: String) -> CommandResult<DeviceSharing> {
    let link = service.link()?;
    let node = convert::parse_node_id(&node_id)?;

    link.sharing(&node).map_err(|error| failed(&error))
}

/// Applies one change to what the device may reach, and answers with what it may reach now. Full access, and writing in a
/// folder that is read-only now, are asked about first.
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

/// Shares a folder that the user picks with the device (read-only unless `writable`, which is asked about once the folder
/// is picked), and answers with what the device may reach now: `None` when the picker was cancelled. A device that could reach the Inbox only reaches the shared folders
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

        if let SharingChange::Writable { name, writable: true } = &change
            && let Some(shown) = find_folder(&current, name)
            && !shown.writable
        {
            let holds = holds_data_folder(&shown.path, prompts.app_data_dir().as_deref());
            if !prompts.allow_writing(&paired_name(&link, &node)?, &shown.path, holds) {
                return Err(CommandError::fixed(IpcErrorCode::Forbidden, WRITING_NOT_ALLOWED));
            }

            // The page may have swapped the folder under that name while the dialog was open: only the folder that was shown
            // is made writable. The link has no compare-and-set, so a swap between this look and the change below, a gap of
            // a few microseconds, is not caught.
            let now = link.sharing(&node).map_err(|error| failed(&error))?;
            if find_folder(&now, name).is_none_or(|folder| folder.path != shown.path) {
                return Err(CommandError::fixed(IpcErrorCode::Forbidden, WRITING_NOT_ALLOWED));
            }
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

        if writable {
            let shown = folder.to_string_lossy();
            let holds = holds_data_folder(&shown, prompts.app_data_dir().as_deref());
            if !prompts.allow_writing(&paired_name(&link, &node)?, &shown, holds) {
                return Err(CommandError::fixed(IpcErrorCode::Forbidden, WRITING_NOT_ALLOWED));
            }
        }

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

/// The folder shared under `name` (case does not matter, as in the sharing file).
fn find_folder<'a>(sharing: &'a DeviceSharing, name: &str) -> Option<&'a SharedFolder> {
    sharing
        .folders
        .iter()
        .find(|folder| folder.name.to_lowercase() == name.to_lowercase())
}

/// Runs `work` on a blocking thread.
pub(super) async fn on_thread<T: Send + 'static>(
    work: impl FnOnce() -> CommandResult<T> + Send + 'static,
) -> CommandResult<T> {
    spawn_blocking(work)
        .await
        .map_err(|_| CommandError::new(IpcErrorCode::Internal, "the change was interrupted"))?
}
