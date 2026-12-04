//! `ops_remote`: a copy or move between a folder of a connected server and a folder on this computer, as a job of the
//! transfer engine: a download (server to computer) or an upload (computer to server).
//!
//! Like `ops_start` it checks the arguments for syntax and touches nothing on disk: the local folder passes
//! `check_folder`, the server's folder is an absolute path, and the names are plain names a server may hold (a
//! download) or plain names of this computer (an upload). The site's file system is looked up on a blocking thread (it
//! takes the pool's lock); a site that is gone is a fixed error, never a job that fails later. The engine does the
//! rest, on its own worker.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pairpane_core::model::{ControlAction, IpcErrorCode, JobId, OpKind, SiteId, TransferPlace};
use pairpane_core::ops::{Request, check_server_name};
use pairpane_core::vfs::{RemoteFs, RemotePath, is_remote_name};
use tauri::State;

use super::remote_change::check_takes_changes;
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
        let (plan, site) = match direction(from, to)? {
            Way::Down { site, dir, to } => {
                let dir = server_folder(&dir)?;
                let to = resolve(Some(to), None)?;
                let names = unique_names(names, |name| if is_remote_name(name) { Ok(()) } else { Err(unnamed()) })?;

                (Plan::Down { dir, to, names }, site)
            }
            Way::Up { from, site, dir } => {
                let dir = server_folder(&dir)?;
                let from = resolve(Some(from), None)?;
                let names = unique_names(names, |name| check_upload_name(&from, name))?;

                (Plan::Up { from, dir, names }, site)
            }
        };
        let fs = remotes.fs_of(site).await?;

        self.queue(kind, plan, fs, verify)
    }

    /// Queues the copies of `uploads` (see [`Uploads`]) against the `fs` of their site, one job each, and answers the ids of the
    /// jobs in the order of the groups. The site must take changes, which is asked once before the first job. The jobs are
    /// queued together or not at all: when the engine refuses one (too many jobs exist), the jobs of this call that were
    /// queued are cancelled and the refusal is the answer. (A job that had started may have copied some items by then.)
    pub(in crate::commands) fn queue_uploads(
        &self,
        fs: Arc<dyn RemoteFs>,
        uploads: Uploads,
    ) -> CommandResult<Vec<JobId>> {
        check_takes_changes(fs.as_ref())?;

        let mut queued = Vec::with_capacity(uploads.0.len());
        for plan in uploads.0 {
            match self.queue(OpKind::Copy, plan, Arc::clone(&fs), false) {
                Ok(id) => queued.push(id),
                Err(error) => {
                    for id in queued {
                        // A job that has ended meanwhile is no longer there to cancel, which is as good.
                        self.engine.control(id, ControlAction::Cancel).ok();
                    }

                    return Err(error);
                }
            }
        }

        Ok(queued)
    }

    /// Queues the checked `plan` against the `fs` of its site, unless the server takes no move and this is one, or it takes no
    /// upload.
    pub(super) fn queue(&self, kind: OpKind, plan: Plan, fs: Arc<dyn RemoteFs>, verify: bool) -> CommandResult<JobId> {
        if matches!(plan, Plan::Up { .. }) {
            check_takes_changes(fs.as_ref())?;
        }
        check_move(kind, fs.as_ref())?;

        let request = match plan {
            Plan::Down { dir, to, names } => Request::download(kind, fs, dir, names, to, verify),
            Plan::Up { from, dir, names } => Request::upload(kind, from, names, fs, dir, verify),
        };

        self.engine.submit(request).map_err(failed)
    }
}

/// A move to or from a server that does not tell the exact size and time of a file is refused with a fixed text, before
/// anything is queued: a move removes the original only after comparing them (`RemoteFs::can_move`). A copy is not asked.
fn check_move(kind: OpKind, fs: &dyn RemoteFs) -> CommandResult<()> {
    if kind == OpKind::Move && !fs.can_move() {
        return Err(CommandError::new(IpcErrorCode::CopyOnly, fs.move_refusal()));
    }

    Ok(())
}

/// Copies of folders of this computer into one folder of a site, checked and not yet queued: what is needed of them is
/// known without the site (`Uploads::check`), so a caller can refuse a bad request before it connects to anything.
pub(in crate::commands) struct Uploads(Vec<Plan>);

impl Uploads {
    /// Checks a copy into the folder `dir` of a site (`/Inbox` of a device) for each of `groups`: a folder of this computer and
    /// the names of the items in it that go. Every group is checked (the folder, each name and their number and size)
    /// before any is accepted, and nothing is touched.
    pub(in crate::commands) fn check(dir: &str, groups: Vec<(String, Vec<String>)>) -> CommandResult<Self> {
        let dir = server_folder(dir)?;
        let mut plans = Vec::with_capacity(groups.len());
        for (from, names) in groups {
            let from = resolve(Some(from), None)?;
            let names = unique_names(names, |name| check_upload_name(&from, name))?;

            plans.push(Plan::Up {
                from,
                dir: dir.clone(),
                names,
            });
        }

        Ok(Self(plans))
    }
}

/// A checked transfer, ready for the site's file system.
pub(super) enum Plan {
    Down {
        dir: RemotePath,
        to: PathBuf,
        names: Vec<String>,
    },
    Up {
        from: PathBuf,
        dir: RemotePath,
        names: Vec<String>,
    },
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
/// only dots and spaces and no trailing dot or space (a server on Windows drops them), no drive (`D:`) and no `::$` or ending `:$DATA` (a stream of another item). A `:` elsewhere is
/// accepted.
fn check_upload_name(folder: &Path, name: &str) -> CommandResult<()> {
    check_server_name(name).map_err(|error| CommandError::new(IpcErrorCode::InvalidInput, error.to_string()))?;

    check_name(folder, name)
}

/// The folder of a server named by `dir`, which must be an absolute path.
pub(in crate::commands) fn server_folder(dir: &str) -> CommandResult<RemotePath> {
    RemotePath::new(dir).map_err(|_| {
        CommandError::new(
            IpcErrorCode::InvalidInput,
            "a folder of a server must be an absolute path",
        )
    })
}
