//! Renaming, making folders in and deleting from a folder of a connected server.
//!
//! `ops_remote_delete` is a job of the transfer engine, like a download: it is queued and its id returned at once.
//! `ops_remote_rename` and `ops_remote_mkdir` are single changes, like the local `ops_rename` and `ops_mkdir`: each runs
//! `pairpane_core::ops::rename_on_server` or `make_server_folders` on a blocking thread, at most two at once (the
//! `changes` cap of [`Remotes`], places of their own) because a server that does not answer keeps its thread for good and
//! must not use up the thread pool or the places of the local renames (see `limit.rs`).
//!
//! What the page sent is checked for syntax first, on the command's thread, and a request that fails the check is
//! refused before a thread is taken or the server is asked: the folder is an absolute path, a name is a plain name a
//! server may hold that [`check_server_name`] accepts and that fits 255 bytes (a name to delete, only that
//! [`check_server_target`] accepts, for a short name of a listed item is a real item), and a new folder's path passes
//! `server_folder_steps`. The server is touched only by the core, which looks at the folder before and after. No text
//! sent to the page holds a path, a host or a user: the core's texts are fixed, and the common kinds get texts here.

use std::io;

use pairpane_core::model::{IpcErrorCode, JobId, SiteId};
use pairpane_core::ops::{
    MAX_NAME_UNITS, Request, check_server_name, check_server_target, make_server_folders, rename_on_server,
    server_folder_steps,
};
use pairpane_core::vfs::{RemoteFs, is_remote_name};
use tauri::State;

use super::remote::server_folder;
use super::{Ops, failed, names_too_large, unique_names, unnamed};
use crate::commands::items::blocking;
use crate::commands::remote::Remotes;
use crate::error::{CommandError, CommandResult};

/// Deletes the `names` of the folder `dir` of the server `site`, for good (a server has no Trash): files and links go as
/// they are, a folder with what is in it, and nothing a link leads to is touched. Queued as a job; its id is returned at
/// once. A site that is not connected is refused with a fixed error.
#[tauri::command]
pub async fn ops_remote_delete(
    ops: State<'_, Ops>,
    remotes: State<'_, Remotes>,
    site: SiteId,
    dir: String,
    names: Vec<String>,
) -> CommandResult<JobId> {
    ops.remote_delete(&remotes, site, dir, names).await
}

/// Renames the item `from` of the folder `dir` of the server `site` to `to`, never replacing anything.
#[tauri::command]
pub async fn ops_remote_rename(
    remotes: State<'_, Remotes>,
    site: SiteId,
    dir: String,
    from: String,
    to: String,
) -> CommandResult<()> {
    rename(&remotes, site, dir, from, to).await
}

/// Makes the folder `name` in the folder `dir` of the server `site`; `a/b/c` makes the three one inside the other.
/// Returns the first part, the one the pane shows.
#[tauri::command]
pub async fn ops_remote_mkdir(
    remotes: State<'_, Remotes>,
    site: SiteId,
    dir: String,
    name: String,
) -> CommandResult<String> {
    make_folders(&remotes, site, dir, name).await
}

impl Ops {
    /// Checks the names, looks up the site's file system and queues the deletion.
    pub(super) async fn remote_delete(
        &self,
        remotes: &Remotes,
        site: SiteId,
        dir: String,
        names: Vec<String>,
    ) -> CommandResult<JobId> {
        let dir = server_folder(&dir)?;
        let names = unique_names(names, check_deleted_name)?;
        let fs = remotes.fs_of(site).await?;
        check_takes_changes(fs.as_ref())?;

        self.engine
            .submit(Request::remote_delete(fs, dir, names))
            .map_err(failed)
    }
}

/// Renames `from` to `to` in the folder `dir` of `site`, on a blocking thread.
pub(super) async fn rename(
    remotes: &Remotes,
    site: SiteId,
    dir: String,
    from: String,
    to: String,
) -> CommandResult<()> {
    let dir = server_folder(&dir)?;
    check_new_name(&from)?;
    check_new_name(&to)?;
    let fs = remotes.fs_of(site).await?;
    check_takes_changes(fs.as_ref())?;
    let permit = remotes.begin_change()?;

    blocking(permit, move || rename_on_server(fs.as_ref(), &dir, &from, &to))
        .await?
        .map_err(|error| server_change_error(&error))
}

/// Makes the folders of `name` in the folder `dir` of `site`, on a blocking thread, and returns the first one.
pub(super) async fn make_folders(remotes: &Remotes, site: SiteId, dir: String, name: String) -> CommandResult<String> {
    let dir = server_folder(&dir)?;
    server_folder_steps(&name).map_err(|error| server_change_error(&error))?;
    let fs = remotes.fs_of(site).await?;
    check_takes_changes(fs.as_ref())?;
    let permit = remotes.begin_change()?;

    blocking(permit, move || make_server_folders(fs.as_ref(), &dir, &name))
        .await?
        .map_err(|error| server_change_error(&error))
}

/// Refuses a change on a site that takes none, with the site's own fixed words, before anything is queued, made or removed
/// (`RemoteFs::refuses_changes`). Now that is only a paired device too old to take changes (it answers that
/// it does not know the call); a folder that a device keeps read-only is refused by the device, item by item.
pub(in crate::commands) fn check_takes_changes(fs: &dyn RemoteFs) -> CommandResult<()> {
    match fs.refuses_changes() {
        Some(words) => Err(CommandError::fixed(IpcErrorCode::Unsupported, words)),
        None => Ok(()),
    }
}

/// `name` as the name of an item to delete: a plain name that a server may hold, and one that a server on Windows does not
/// read as another item ([`check_server_target`]: no backslash, trailing dot or space, drive or stream), for deleting it
/// would remove that item. A short name such as `LONGNA~1.TXT` passes, as an item that is listed is the real one.
pub(in crate::commands) fn check_deleted_name(name: &str) -> CommandResult<()> {
    if !is_remote_name(name) {
        return Err(unnamed());
    }

    check_server_target(name).map_err(|error| CommandError::fixed(IpcErrorCode::InvalidInput, error.to_string()))
}

/// `name` as an item name to change on a server: a plain name that a server may hold (not empty, `.` or `..`, no `/` or
/// NUL), that [`check_server_name`] accepts (no backslash, trailing dot or space, drive, stream or short alias) and of at most
/// [`MAX_NAME_UNITS`] bytes, which is what a server counts.
pub(in crate::commands) fn check_new_name(name: &str) -> CommandResult<()> {
    if !is_remote_name(name) {
        return Err(unnamed());
    }
    if name.len() > MAX_NAME_UNITS {
        return Err(names_too_large());
    }

    check_server_name(name).map_err(|error| CommandError::fixed(IpcErrorCode::InvalidInput, error.to_string()))
}

/// What the page is told when a change on a server fails. The common kinds have a text of their own; every other kind
/// passes the fixed text of the core or of the pool, which holds no path, host, user or secret (a lost call says the item
/// may or may not have been changed).
pub(in crate::commands) fn server_change_error(error: &io::Error) -> CommandError {
    tracing::debug!(kind = ?error.kind(), "changing a server failed");

    match error.kind() {
        io::ErrorKind::AlreadyExists => {
            CommandError::new(IpcErrorCode::InvalidInput, "An item with that name already exists.")
        }
        io::ErrorKind::NotFound => {
            CommandError::new(IpcErrorCode::NotFound, "This item or its folder no longer exists.")
        }
        io::ErrorKind::PermissionDenied => {
            CommandError::new(IpcErrorCode::Io, "The server does not allow you to make this change.")
        }
        kind => CommandError::fixed(code_of(kind), error.to_string()),
    }
}

/// The code of an error of a server that has a fixed text of its own (the core's or the pool's), by its kind.
pub(in crate::commands) fn code_of(kind: io::ErrorKind) -> IpcErrorCode {
    match kind {
        io::ErrorKind::InvalidInput => IpcErrorCode::InvalidInput,
        io::ErrorKind::Unsupported => IpcErrorCode::Unsupported,
        io::ErrorKind::TimedOut => IpcErrorCode::Timeout,
        _ => IpcErrorCode::Io,
    }
}
