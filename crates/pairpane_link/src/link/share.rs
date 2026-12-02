//! What a paired device may reach on this computer, and the site that browses a paired device's folders: the calls of
//! [`Link`] for them.

use std::path::Path;
use std::sync::Arc;

use iroh::EndpointId;
use pairpane_core::model::{DeviceSharing, InboxSetting, SharingChange, SiteId};
use pairpane_core::vfs::share_root::ShareRoot;

use super::Link;
use crate::error::{Error, Result};
use crate::files::DeviceSite;

impl Link {
    /// What the paired device may reach on this computer: the Inbox only until the user shares more. A device that is not
    /// paired is [`Error::UnknownDevice`].
    pub fn sharing(&self, node: &EndpointId) -> Result<DeviceSharing> {
        self.open()?;

        self.ctx.grant(node).ok_or(Error::UnknownDevice)
    }

    /// Changes what the paired device may reach, and says what it is now. A change is applied to what is stored when it
    /// is made (a read that is under way looks again between its chunks). This writes a file, so an async task calls it
    /// on a thread meant for blocking work. [`Error::SharingLocked`] when the sharing file is of a newer Pairpane,
    /// [`Error::UnknownShare`] for a folder that is not shared with the device.
    pub fn set_sharing(&self, node: &EndpointId, change: SharingChange) -> Result<DeviceSharing> {
        self.open()?;

        self.ctx.change_sharing(node, |sharing| sharing.change(node, change))
    }

    /// Shares the folder `path` with the paired device, under the folder's own name made unique (`Photos`, `Photos 2`).
    /// The path must be an absolute folder on a local drive ([`Error::InvalidShare`] otherwise; so is the data folder of
    /// this service, or a folder inside it, which no device may see), and a device has at most 32 folders
    /// ([`Error::TooManyShares`]). How much the device may browse is not changed: the folders count when the
    /// access is `folders`. This writes a file; see [`Link::set_sharing`].
    pub fn add_share(&self, node: &EndpointId, path: &Path, writable: bool) -> Result<DeviceSharing> {
        self.open()?;

        ShareRoot::open_hiding(path, &self.ctx.hidden).map_err(|_| Error::InvalidShare)?;

        self.ctx
            .change_sharing(node, |sharing| sharing.add_folder(node, path, writable))
    }

    /// Where the Inbox is: the folder that receives what paired devices send, and whether the user chose it. Reads the
    /// sharing file, so an async task calls it on a thread meant for blocking work.
    pub fn inbox(&self) -> Result<InboxSetting> {
        self.open()?;

        Ok(self.inbox_setting())
    }

    /// Chooses the folder of the Inbox, or `None` for the default one, and says where it is now. The folder must be an
    /// absolute folder that is there, is a folder and not a link, and is not the data folder of this service or inside it,
    /// the home folder or a folder that holds it, or the root of a disk ([`Error::InvalidShare`] otherwise: a device may
    /// make new files and folders anywhere in the Inbox, and in those it could make startup files of the user): what is
    /// there is never followed. It is used by the next request of every
    /// device, and what a device made in the old one is not its own any more (a change of the Inbox is a change of what the
    /// devices may reach). [`Error::SharingLocked`] when the sharing file is of a newer Pairpane. This writes a file; see
    /// [`Link::set_sharing`].
    pub fn set_inbox(&self, path: Option<&Path>) -> Result<InboxSetting> {
        self.open()?;

        if let Some(path) = path {
            ShareRoot::open_hiding_no_follow(path, &self.ctx.hidden_now()).map_err(|_| Error::InvalidShare)?;

            if holds_the_home(path, self.ctx.home.as_deref()) {
                return Err(Error::InvalidShare);
            }
        }
        self.ctx.set_inbox(path)?;

        Ok(self.inbox_setting())
    }

    fn inbox_setting(&self) -> InboxSetting {
        let (path, chosen) = self.ctx.inbox();

        InboxSetting {
            path: path.map(|path| path.to_string_lossy().into_owned()),
            chosen,
        }
    }

    /// The site that browses the folders the paired device shares with this one. It is cheap and does not connect: the
    /// connection is made by the first call that needs it. It uses the runtime this service was started on.
    pub fn device_site(&self, node: EndpointId, site: SiteId, label: String) -> Result<Arc<DeviceSite>> {
        self.open()?;
        if !self.ctx.is_paired(&node) {
            return Err(Error::UnknownDevice);
        }

        Ok(DeviceSite::new(Arc::clone(&self.ctx), node, site, label))
    }
}

/// Whether `path` is the home folder, a folder that holds it, or the root of a disk: where a device that makes new files
/// could make what runs as the user. Paths are compared as the disk spells them (links resolved); one that cannot be
/// resolved is compared as given.
fn holds_the_home(path: &Path, home: Option<&Path>) -> bool {
    let resolved = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let path = resolved(path);

    path.parent().is_none() || home.is_some_and(|home| resolved(home).starts_with(&path))
}
