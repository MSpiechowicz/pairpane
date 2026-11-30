//! `ops_remote`: a copy or move between a folder of a connected server and a folder on this computer, as a job of the
//! transfer engine: a download (server to computer) or an upload (computer to server).
//!
//! Like `ops_start` it checks the arguments for syntax and touches nothing on disk: the local folder passes
//! `check_folder`, the server's folder is an absolute path, and the names are plain names a server may hold (a
//! download) or plain names of this computer (an upload). The site's file system is looked up on a blocking thread (it
//! takes the pool's lock); a site that is gone is a fixed error, never a job that fails later. The engine does the
//! rest, on its own worker.

use std::path::Path;
use std::sync::Arc;

use pairpane_core::model::{IpcErrorCode, JobId, OpKind, SiteId, TransferPlace};
use pairpane_core::ops::{Request, check_server_name};
use pairpane_core::vfs::{RemoteFs, RemotePath, is_remote_name};
use tauri::State;
use tauri::async_runtime::spawn_blocking;

use super::{Ops, check_name, failed, unique_names, unnamed};
use crate::commands::panes::resolve;
use crate::commands::remote::Remotes;
use crate::error::{CommandError, CommandResult};

/// Queues a copy or move (`kind`) of the `names` between the folders `from` and `to`, one a folder on a server and the
/// other a folder on this computer, and returns the job's id at once: a download when `from` is on a server, an upload
/// when `to` is. Anything else is refused: both on this computer is invalid input, and a transfer between two servers
/// is unsupported. A site that is not connected is refused with a fixed error.
#[tauri::command]
pub async fn ops_remote(
    ops: State<'_, Ops>,
    remotes: State<'_, Remotes>,
    kind: OpKind,
    from: TransferPlace,
    to: TransferPlace,
    names: Vec<String>,
    verify: bool,
) -> CommandResult<JobId> {
    ops.remote(&remotes, kind, from, to, names, verify).await
}

impl Ops {
    /// Checks the request, looks up the site's file system and queues the download or the upload.
    pub(super) async fn remote(
        &self,
        remotes: &Remotes,
        kind: OpKind,
        from: TransferPlace,
        to: TransferPlace,
        names: Vec<String>,
        verify: bool,
    ) -> CommandResult<JobId> {
        if !matches!(kind, OpKind::Copy | OpKind::Move) {
            return Err(CommandError::new(
                IpcErrorCode::InvalidInput,
                "only a copy or a move goes between a server and this computer",
            ));
        }
        let request = match direction(from, to)? {
            Way::Down { site, dir, to } => {
                let dir = server_folder(&dir)?;
                let to = resolve(Some(to), None)?;
                let names = unique_names(names, |name| if is_remote_name(name) { Ok(()) } else { Err(unnamed()) })?;
                let fs = fs_of(remotes, site).await?;

                Request::download(kind, fs, dir, names, to, verify)
            }
            Way::Up { from, site, dir } => {
                let dir = server_folder(&dir)?;
                let from = resolve(Some(from), None)?;
                let names = unique_names(names, |name| check_upload_name(&from, name))?;
                let fs = fs_of(remotes, site).await?;

                Request::upload(kind, from, names, fs, dir, verify)
            }
        };

        self.engine.submit(request).map_err(failed)
    }
}

/// The two ways a transfer goes, with the places it is between.
enum Way {
    /// From the folder `dir` of a server to the folder `to` on this computer.
    Down { site: SiteId, dir: String, to: String },
    /// From the folder `from` on this computer to the folder `dir` of a server.
    Up { from: String, site: SiteId, dir: String },
}

/// Which way the transfer goes; two servers or two folders on this computer are refused.
fn direction(from: TransferPlace, to: TransferPlace) -> CommandResult<Way> {
    match (from, to) {
        (TransferPlace::Remote { site, dir }, TransferPlace::Folder { path }) => Ok(Way::Down { site, dir, to: path }),
        (TransferPlace::Folder { path }, TransferPlace::Remote { site, dir }) => Ok(Way::Up { from: path, site, dir }),
        (TransferPlace::Remote { .. }, TransferPlace::Remote { .. }) => Err(CommandError::new(
            IpcErrorCode::Unsupported,
            "copying from one server to another is not supported",
        )),
        (TransferPlace::Folder { .. }, TransferPlace::Folder { .. }) => Err(CommandError::new(
            IpcErrorCode::InvalidInput,
            "one of the folders must be on a server",
        )),
    }
}

/// `name` as the name of an item of the local folder `folder` that is uploaded: a plain local name (see `check_name`) that a
/// server may be sent as one name, by the rule that the job applies to every name it sends (`check_server_name`): no
/// backslash (a server on Windows reads it as a separator, and `a\..\..\x` would lead out of the folder it is put in), not
/// only dots and spaces, no drive (`D:`) and no `::$` or ending `:$DATA` (a stream of another item). A `:` elsewhere is
/// accepted.
fn check_upload_name(folder: &Path, name: &str) -> CommandResult<()> {
    check_server_name(name).map_err(|error| CommandError::new(IpcErrorCode::InvalidInput, error.to_string()))?;

    check_name(folder, name)
}

/// The folder of a server named by `dir`, which must be an absolute path.
fn server_folder(dir: &str) -> CommandResult<RemotePath> {
    RemotePath::new(dir).map_err(|_| {
        CommandError::new(
            IpcErrorCode::InvalidInput,
            "a folder of a server must be an absolute path",
        )
    })
}

/// The file system of `site`, looked up on a blocking thread. Its error is the pool's fixed text.
async fn fs_of(remotes: &Remotes, site: SiteId) -> CommandResult<Arc<dyn RemoteFs>> {
    let pool = remotes.pool()?;
    let found = spawn_blocking(move || pool.fs(site))
        .await
        .map_err(|_| CommandError::new(IpcErrorCode::Internal, "the server could not be looked up"))?;

    found.map_err(|error| CommandError::new(IpcErrorCode::Io, format!("Cannot reach this server: {error}")))
}
