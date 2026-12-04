//! A paired device as a site in the pane: `devices_connect` holds the device in the pool of `Remotes` beside the servers, so
//! its folders are listed, viewed and copied from by the commands of the servers (they know a site by its id only).
//!
//! The pool is told only what a site is ([`Attached`]); the device's own connection is `pairpane_link`'s. Attaching builds a
//! handle and does not connect (the pool is locked while it runs); the first look at the top of the device's folders is made
//! right after, outside that lock, on a blocking thread, and a device that cannot be browsed is not left as a site. Every
//! text the page is told is fixed: it names the device by the name the user knows it by, and never holds an address, a path
//! or what the device or the system said.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use pairpane_core::model::{ConnectOutcome, IpcErrorCode, SiteId};
use pairpane_core::vfs::{RemoteFs, RemotePath};
use pairpane_link::{DeviceSite, Link, NodeId};
use pairpane_remote::{Attached, Pool};
use tauri::State;
use tauri::async_runtime::spawn_blocking;

use super::{LinkService, convert, failed};
use crate::commands::items::blocking;
use crate::commands::remote::Remotes;
use crate::error::{CommandError, CommandResult};

/// The key of a device in the pool: what `devices_connect` attaches it under and `devices_unpair` looks it up by.
pub(super) fn site_key(node: &NodeId) -> String {
    format!("device:{node}")
}

/// A device's folders as the pool holds them.
struct DeviceAttached(Arc<DeviceSite>);

impl Attached for DeviceAttached {
    fn fs(&self) -> Arc<dyn RemoteFs> {
        self.0.fs()
    }

    fn close(&self) {
        self.0.close();
    }

    fn close_if_idle(&self, idle: Duration) {
        self.0.close_if_idle(idle);
    }
}

/// Opens the folders of the paired device as a site and answers with it, as `remote_connect` does for a server: a device
/// that is attached already answers with its site. A device that cannot be reached, that has no files to browse (an older
/// Pairpane) or that does not have this computer paired is refused, and is not left attached.
#[tauri::command]
pub async fn devices_connect(
    service: State<'_, LinkService>,
    remotes: State<'_, Remotes>,
    node_id: String,
) -> CommandResult<ConnectOutcome> {
    let link = service.link()?;
    let node = convert::parse_node_id(&node_id)?;

    connect(link, &remotes, node).await
}

/// What a connection to a device is for, which is what its user is told to do when the device cannot do it: a device with no
/// files to browse and one that takes no files are both a Pairpane from before, and the words say what was wanted of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::commands) enum Purpose {
    /// Its folders are browsed (`devices_connect`).
    Browse,
    /// Files are sent into it (`clip_send` with files on the clipboard).
    Send,
}

/// `devices_connect` for the device `node` of `link`.
pub(super) async fn connect(link: Arc<Link>, remotes: &Remotes, node: NodeId) -> CommandResult<ConnectOutcome> {
    connect_for(link, remotes, node, Purpose::Browse).await
}

/// The connection to the device `node` of `link` as a site, made as `connect` makes it, for `purpose`: only the words of a
/// device that is too old differ. The look at the device runs on a blocking thread.
pub(in crate::commands) async fn connect_for(
    link: Arc<Link>,
    remotes: &Remotes,
    node: NodeId,
    purpose: Purpose,
) -> CommandResult<ConnectOutcome> {
    let name = paired_name(&link, &node)?;
    let pool = remotes.pool()?;
    let permit = remotes.begin_connect()?;

    let shown = name.clone();
    let done = blocking(permit, move || attach_and_look(&pool, &link, node, &name)).await?;

    done.map_err(|error| connect_failure(error.kind(), &shown, purpose))
}

/// The name of the paired device `node`; an error for a device that is not paired.
pub(crate) fn paired_name(link: &Link, node: &NodeId) -> CommandResult<String> {
    let devices = link.devices().map_err(|error| failed(&error))?;

    devices
        .into_iter()
        .find(|device| device.node_id == *node)
        .map(|device| device.name)
        .ok_or_else(|| failed(&pairpane_link::Error::UnknownDevice))
}

/// Attaches the device (built only, not connected), then looks at the top of its folders, which connects. A site that this
/// call made and that cannot be looked at is closed again; one that was attached before stays, whatever the look says.
fn attach_and_look(pool: &Pool, link: &Link, node: NodeId, name: &str) -> io::Result<ConnectOutcome> {
    let key = site_key(&node);
    let mut made: Option<Arc<DeviceSite>> = None;

    let outcome = pool.attach(&key, name, |site| {
        let device = link
            .device_site(node, site, name.to_owned())
            .map_err(|_| io::Error::from(io::ErrorKind::NotConnected))?;
        made = Some(Arc::clone(&device));

        Ok(Arc::new(DeviceAttached(device)) as Arc<dyn Attached>)
    })?;
    let ConnectOutcome::Connected { site, .. } = outcome else {
        return Ok(outcome);
    };

    let looked = match &made {
        Some(device) => device.check(),
        None => look_at(pool, site),
    };

    match looked {
        Ok(()) => Ok(outcome),
        Err(error) => {
            if made.is_some() {
                pool.disconnect(site);
            }

            Err(error)
        }
    }
}

/// The look at the top of the folders of a site that is attached already. A device that was found to be an older Pairpane
/// is asked again whether it takes changes (it may have been updated since), as at the first connect.
fn look_at(pool: &Pool, site: SiteId) -> io::Result<()> {
    let fs = pool.fs(site)?;
    fs.stat(&RemotePath::root())?;

    if fs.refuses_changes().is_some() {
        // Whether the device takes changes now is told by the answer, which clears the mark; a failure is not asked about.
        let _ = fs.realpath(&RemotePath::root());
    }

    Ok(())
}

/// What the page is told of a device that cannot be browsed, by the kind of what went wrong and never by its text.
pub(super) fn connect_failure(kind: io::ErrorKind, name: &str, purpose: Purpose) -> CommandError {
    tracing::debug!(?kind, "opening a paired device failed");

    match kind {
        io::ErrorKind::Unsupported => CommandError::fixed(
            IpcErrorCode::Unsupported,
            match purpose {
                Purpose::Browse => format!("Update Pairpane on {name} to browse its files"),
                Purpose::Send => format!("Update Pairpane on {name} to send it files."),
            },
        ),
        io::ErrorKind::PermissionDenied => {
            CommandError::fixed(IpcErrorCode::Forbidden, format!("{name} does not let this computer in"))
        }
        io::ErrorKind::TimedOut => CommandError::fixed(IpcErrorCode::Timeout, format!("{name} did not answer in time")),
        // The pool has as many sites open as it allows (disconnecting one makes room).
        io::ErrorKind::QuotaExceeded => CommandError::fixed(
            IpcErrorCode::Busy,
            "Too many sites are open. Disconnect one to open another.",
        ),
        // The device has as many connections from this computer as it allows, or answers more than it can now.
        io::ErrorKind::ResourceBusy => CommandError::fixed(
            IpcErrorCode::Busy,
            format!("{name} is busy with other connections from this computer. Try again in a moment."),
        ),
        io::ErrorKind::NotConnected | io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionRefused => {
            CommandError::fixed(IpcErrorCode::Io, format!("{name} could not be reached"))
        }
        _ => CommandError::fixed(IpcErrorCode::Io, format!("The files of {name} could not be opened")),
    }
}

/// Closes the site of the device `node`, if it is attached: after the device is unpaired, nothing of it stays open. A pool
/// that is not there (the app runs without one) has nothing to close.
pub(super) async fn detach(remotes: &Remotes, node: &NodeId) {
    let Ok(pool) = remotes.pool() else {
        return;
    };
    let key = site_key(node);

    let done = spawn_blocking(move || {
        if let Some(site) = pool.attached_site(&key) {
            pool.disconnect(site);
        }
    })
    .await;

    if done.is_err() {
        tracing::warn!("the site of an unpaired device could not be closed");
    }
}
