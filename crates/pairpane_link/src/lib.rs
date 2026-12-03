//! Link: encrypted pairing of the user's own devices and a direct connection between them, without a cloud service.
//!
//! The crate has no dependency on Tauri; the app calls [`Link`]. Devices are QUIC peers (iroh) that know each other by
//! an Ed25519 key: [`identity`] keeps this device's key (OS keychain, or a private file), [`devices`] the keys of the
//! devices that were paired, and [`pairing`] pairs two devices with a one-time code shown on one and typed on the other.
//! [`Link`] runs it all: it accepts a pairing only while a code is active, accepts the link of a paired device only, and
//! answers the hello with which the app shows a device as online. Nothing leaves the user's own networks: the
//! endpoint has no relay and no address lookup service except mDNS on the local network.
//!
//! The usual use:
//!
//! 1. [`Link::start`] with a [`LinkConfig`] and the [`KeyStores`] ([`default_stores`]).
//! 2. On the device that is paired from, [`Link::begin_pairing`] and show [`PairingOffer::code`] and
//!    [`ThisDevice::target`]; on the other, [`Link::join`] with the typed code and a [`Target`] (a device found by
//!    [`Link::discovered`], or the text another device showed).
//! 3. [`Link::devices`], [`Link::status`], [`Link::rename_device`] and [`Link::unpair`] for the list, and
//!    [`Link::subscribe`] for what happens (a pairing, an unpairing, the end of a code).
//! 4. [`Link::sharing`], [`Link::set_sharing`] and [`Link::add_share`] for what a paired device may reach on this
//!    computer (the Inbox only, until the user shares more) and which of its folders it may change, kept in [`sharing`];
//!    [`Link::inbox`] and [`Link::set_inbox`] for where the Inbox, which a device only puts new things in, is; and
//!    [`Link::device_site`] for a [`DeviceSite`], the folders a paired device shares with this one, which a pane lists, a
//!    copy reads from and an upload, a rename or a deletion changes like any remote site (the protocol is described in the
//!    `files` module, ALPN [`FILES_ALPN`]).
//! 5. [`Link::send_clip`] sends the clipboard (a [`ClipContent`]: text, formatted text or a picture) to a paired device,
//!    which hands what it receives to the [`ClipSink`] the app gave [`Link::set_clip_sink`] (with a [`Wanted`] the sink
//!    asks right before it writes, so nothing lands after the sender was told it failed or the device was unpaired, and a
//!    [`ClipOrigin`] that says whether the user sent it, and whether as a secret ([`Link::send_clip_concealed`]), or it
//!    came by itself); [`Link::clip_accept`] and [`Link::set_clip_accept`] are which devices it takes it from, kept in
//!    [`ClipStore`] (the protocol is described in the `clip` module, ALPN [`CLIP_ALPN`]). This crate never touches the
//!    system clipboard.
//!
//!    The clipboard can also be kept in step with a device without a command, when the user turns that on for the device
//!    here and for this computer there ([`Link::clip_sync`] and [`Link::set_clip_sync`]; turning it on takes the
//!    clipboard of the device too and turning that off turns it off). The app watches its clipboard for the devices of
//!    [`Link::clip_sync_targets`] and sends each change with [`Link::send_clip_auto`], which looks again right before it
//!    dials that the choice still stands ([`Error::ClipSyncOff`]); a device takes such a clipboard only when it keeps in
//!    step with this one too. What was sent or kept in step is never sent on: the sink tells them from what the user
//!    copied, which is for the app to keep apart.
//! 6. [`Link::shutdown`].

mod clip;
pub mod code;
pub mod devices;
mod error;
mod files;
mod fsutil;
pub mod identity;
mod link;
pub mod pairing;
pub mod sharing;
mod wire;

pub use clip::{
    CLIP_ALPN, CLIP_FILE_NAME, ClipContent, ClipOrigin, ClipRefusal, ClipSetting, ClipSink, ClipStore, Wanted,
};
pub use code::PairingCode;
pub use devices::{Device, DeviceStore, MAX_NAME_CHARS, reset_devices};
pub use error::{Error, Result};
pub use files::{DeviceSite, FILES_ALPN};
#[cfg(unix)]
pub use identity::FileStore;
pub use identity::{
    KeyStore, KeyStores, KeychainStore, MemoryStore, StoreKind, default_stores, load_or_create, open_identity,
};
pub use link::{
    DEFAULT_PORT, Discovery, Found, HELLO_VERSION, LINK_ALPN, Link, LinkConfig, LinkEvent, Status, Target, ThisDevice,
};
pub use pairing::{PAIR_ALPN, PairingEndReason, PairingOffer, PairingState};
pub use sharing::{MAX_FOLDERS, SHARING_FILE_NAME, SharingStore};

/// The node id type of a device (its Ed25519 public key).
pub use iroh::EndpointId as NodeId;
