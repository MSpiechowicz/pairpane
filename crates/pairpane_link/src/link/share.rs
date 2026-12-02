//! What a paired device may reach on this computer, and the site that browses a paired device's folders: the calls of
//! [`Link`] for them.

use std::path::Path;
use std::sync::Arc;

use iroh::EndpointId;
use pairpane_core::model::{DeviceSharing, SharingChange, SiteId};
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
