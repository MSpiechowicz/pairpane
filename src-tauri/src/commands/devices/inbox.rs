//! Where the Inbox is: the folder that receives what paired devices send. The Settings dialog shows it, and changes it
//! with a folder picker that opens here, so a path that becomes the Inbox is one the user chose in a dialog of the shell
//! (the page never names a folder). The picker sits behind [`Prompts`], so tests answer it without a screen.
//!
//! While the link does not run, the Inbox is read from the sharing file and nothing is started; choosing one or going
//! back to the default starts the link first, as the sharing file belongs to it.

use std::path::Path;
use std::sync::Arc;

use pairpane_core::model::{InboxSetting, IpcErrorCode};
use pairpane_link::{Error, Link};
use tauri::{AppHandle, State};

use super::sharing::{Native, Prompts, on_thread};
use super::{LinkService, failed};
use crate::error::{CommandError, CommandResult};

/// The text of the refusal of a folder that cannot be the Inbox.
const NOT_AN_INBOX: &str = "That folder cannot be the Inbox.";

/// Where the Inbox is now, and whether the user chose it.
#[tauri::command]
pub async fn devices_inbox(service: State<'_, LinkService>) -> CommandResult<InboxSetting> {
    inbox(&service).await
}

/// Lets the user pick the folder of the Inbox and answers with where it is now: `None` when the picker was cancelled, and
/// then nothing changed.
#[tauri::command]
pub async fn devices_inbox_choose(
    app: AppHandle,
    service: State<'_, LinkService>,
) -> CommandResult<Option<InboxSetting>> {
    choose_inbox(&service, Arc::new(Native::new(app))).await
}

/// Goes back to the default Inbox and answers with where it is.
#[tauri::command]
pub async fn devices_inbox_reset(service: State<'_, LinkService>) -> CommandResult<InboxSetting> {
    reset_inbox(&service).await
}

/// `devices_inbox`: from the running link, or else from the sharing file.
pub(super) async fn inbox(service: &LinkService) -> CommandResult<InboxSetting> {
    let link = service.running();
    let stored = service.stored_inbox();

    on_thread(move || match link {
        Some(link) => link.inbox().map_err(|error| failed(&error)),
        None => stored.read(),
    })
    .await
}

/// `devices_inbox_choose` with the folder picked by `prompts`.
pub(super) async fn choose_inbox(
    service: &LinkService,
    prompts: Arc<dyn Prompts>,
) -> CommandResult<Option<InboxSetting>> {
    // A cancelled picker starts nothing.
    let Some(folder) = on_thread(move || Ok(prompts.pick_inbox())).await? else {
        return Ok(None);
    };
    let link = started(service).await?;

    on_thread(move || set_inbox(&link, Some(&folder)).map(Some)).await
}

/// `devices_inbox_reset`.
pub(super) async fn reset_inbox(service: &LinkService) -> CommandResult<InboxSetting> {
    let link = started(service).await?;

    on_thread(move || set_inbox(&link, None)).await
}

async fn started(service: &LinkService) -> CommandResult<Arc<Link>> {
    service.ensure_started().await.map_err(|error| {
        tracing::debug!(kind = error.kind(), "the device link could not start for the Inbox");

        error.into_command_error()
    })
}

/// Makes `folder` (none: the default) the Inbox. A folder the link will not take (a link, a file, one that is not there,
/// the data folder) gets the fixed text of this screen, not the one about sharing.
fn set_inbox(link: &Link, folder: Option<&Path>) -> CommandResult<InboxSetting> {
    link.set_inbox(folder).map_err(|error| match error {
        Error::InvalidShare => CommandError::fixed(IpcErrorCode::InvalidInput, NOT_AN_INBOX),
        other => failed(&other),
    })
}
