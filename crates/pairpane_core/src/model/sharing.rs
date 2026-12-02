use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// How much of this computer a paired device may browse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ShareAccess {
    /// Only the folder that receives what the device sends.
    Inbox,
    /// The shared folders the user chose.
    Folders,
    /// Every folder of this computer.
    Full,
}

/// A folder of this computer that is shared with a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SharedFolder {
    /// The name the device sees the folder under: one plain name, unique among the folders shared with the device.
    pub name: String,
    /// Where the folder is on this computer. It is shown here and never sent to the device.
    pub path: String,
    /// Whether the device may also change what is in the folder.
    pub writable: bool,
}

/// What one paired device may reach on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DeviceSharing {
    /// The public identity of the device, as text.
    pub node_id: String,
    /// How much the device may browse.
    pub access: ShareAccess,
    /// The shared folders; they apply when `access` is `folders`.
    pub folders: Vec<SharedFolder>,
}

/// One change to what a device may reach, applied on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum SharingChange {
    /// Sets how much the device may browse.
    Access { access: ShareAccess },
    /// Stops sharing the folder called `name`.
    Remove { name: String },
    /// Allows or forbids changes in the folder called `name`.
    Writable { name: String, writable: bool },
}

/// Where the Inbox of this computer is: the folder that receives what paired devices send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InboxSetting {
    /// The folder the Inbox is in now, shown here and never sent to a device. Empty when the link cannot say.
    pub path: Option<String>,
    /// Whether the user chose the folder (`false` for the default one).
    pub chosen: bool,
}
