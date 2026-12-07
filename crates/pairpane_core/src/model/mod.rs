//! IPC data-transfer objects shared with the webview.
//!
//! Every type here derives `serde` (camelCase on the wire) and `ts_rs::TS`; `#[ts(export)]`
//! writes one TypeScript file per type into `ui/src/lib/ipc/bindings` when
//! `cargo test -p pairpane_core` runs. The generated files are never edited by hand.

mod app;
mod archive;
mod clip;
mod columns;
mod compare;
mod devices;
mod edit;
mod find;
mod ipc_error;
mod items;
mod listing;
mod markdown;
mod open_with;
mod ops;
mod pack;
mod plugins;
mod remote;
mod rename;
mod sharing;
mod shell;
mod sites;
mod state;
mod tasks;
mod update;
mod view;
mod volume;

pub use app::AppInfo;
pub use archive::ArchiveSpot;
pub use clip::{ClipEvent, ClipKind, ClipSendOutcome, ClipSent};
pub use columns::{Dimensions, GitEntry, GitMark, GitStatus};
pub use compare::{
    CompareEvent, CompareFacts, CompareId, CompareOptions, CompareRoot, CompareRow, CompareStatus, SyncDirection,
    SyncFacts, SyncItem, SyncRemoval,
};
pub use devices::{
    DeviceStatus, DevicesEvent, DevicesOverview, FoundDevice, KeyStorage, OwnDevice, PairedDevice, PairingEnd,
    PairingShown, QrImage,
};
pub use edit::{
    EditDocument, EditOpened, EditSaveOptions, EditSaved, EditorSetting, ExternalEdit, FileOpen, LineEnding,
};
pub use find::{FindCriteria, FindEvent, FindHit, FindId, FindQuery, FindText, SavedSearch, Tri};
pub use ipc_error::{IpcError, IpcErrorCode};
pub use items::{LinkKind, TrashOutcome};
pub use listing::{Crumb, Entry, EntryKind, ListEvent, PaneCapabilities, PaneId, PaneLocation, SizeEvent};
pub use markdown::{MdBlock, MdDocument, MdInline, MdListItem};
pub use open_with::{OpenChoice, OpenSource, OpenWithChoice};
pub use ops::{
    Answer, ConflictInfo, ControlAction, FileFacts, ItemError, JobId, JobPhase, JobView, OpKind, OpsEvent, Outcome,
};
pub use pack::{PackFormat, PackLevel};
pub use plugins::{
    PluginCell, PluginInfo, PluginKind, PluginList, PluginOutcome, PluginRef, PluginSortKey, PluginSortKind, PluginView,
};
pub use remote::{
    ConnectOutcome, ConnectTarget, JobRemote, RemoteProtocol, SecretKind, SecretReason, SiteId, SshHost, TransferPlace,
};
pub use rename::{
    CaseChange, CasePart, RenameCounter, RenamePreview, RenameProblem, RenameRow, RenameRule, RuleError, RuleField,
    SavedRename,
};
pub use sharing::{DeviceSharing, InboxSetting, ShareAccess, SharedFolder, SharingChange};
pub use shell::{ShellEvent, ShellId};
pub use sites::{
    SITES_FILE_VERSION, SavedConnectOutcome, SavedSite, SavedSiteInput, SavedSites, SitesFileError, read_sites_file,
    server_binding, sites_file_bytes,
};
pub use state::{
    KeyChord, KeyOverride, PaneLayout, Preferences, SavedPane, SavedState, SavedTab, SortColumn, ThemeChoice,
};
pub use tasks::{AttributeChange, HashAlgorithm, ItemProperties, JobTask, ModeChange, WindowsAttributes};
pub use update::{MAX_UPDATE_NOTES_BYTES, MenuCommand, UpdateInfo, UpdatePhase, UpdateProgress};
pub use view::{
    ArchiveEntry, ArchiveFormat, ArchiveListing, ByteDifference, SearchHit, SearchNeedle, SearchQuery, TextLine,
    TextQuery, TextWindow, ViewKind, ViewOpened,
};
pub use volume::{Volume, VolumeEvent, VolumeKind};
