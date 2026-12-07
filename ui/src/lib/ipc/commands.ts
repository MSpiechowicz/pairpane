import type { Answer } from './bindings/Answer';
import type { AppInfo } from './bindings/AppInfo';
import type { ArchiveListing } from './bindings/ArchiveListing';
import type { ByteDifference } from './bindings/ByteDifference';
import type { ClipEvent } from './bindings/ClipEvent';
import type { ClipSendOutcome } from './bindings/ClipSendOutcome';
import type { ClipSent } from './bindings/ClipSent';
import type { CompareEvent } from './bindings/CompareEvent';
import type { CompareId } from './bindings/CompareId';
import type { CompareOptions } from './bindings/CompareOptions';
import type { CompareRoot } from './bindings/CompareRoot';
import type { ConnectOutcome } from './bindings/ConnectOutcome';
import type { ConnectTarget } from './bindings/ConnectTarget';
import type { ControlAction } from './bindings/ControlAction';
import type { DeviceSharing } from './bindings/DeviceSharing';
import type { DeviceStatus } from './bindings/DeviceStatus';
import type { DevicesEvent } from './bindings/DevicesEvent';
import type { DevicesOverview } from './bindings/DevicesOverview';
import type { Dimensions } from './bindings/Dimensions';
import type { EditOpened } from './bindings/EditOpened';
import type { EditSaved } from './bindings/EditSaved';
import type { EditorSetting } from './bindings/EditorSetting';
import type { EditSaveOptions } from './bindings/EditSaveOptions';
import type { ExternalEdit } from './bindings/ExternalEdit';
import type { FileOpen } from './bindings/FileOpen';
import type { FoundDevice } from './bindings/FoundDevice';
import type { FindEvent } from './bindings/FindEvent';
import type { FindId } from './bindings/FindId';
import type { FindQuery } from './bindings/FindQuery';
import type { GitStatus } from './bindings/GitStatus';
import type { InboxSetting } from './bindings/InboxSetting';
import type { ItemProperties } from './bindings/ItemProperties';
import type { JobId } from './bindings/JobId';
import type { JobTask } from './bindings/JobTask';
import type { LinkKind } from './bindings/LinkKind';
import type { ListEvent } from './bindings/ListEvent';
import type { MdDocument } from './bindings/MdDocument';
import type { MenuCommand } from './bindings/MenuCommand';
import type { OpenChoice } from './bindings/OpenChoice';
import type { OpenWithChoice } from './bindings/OpenWithChoice';
import type { OpKind } from './bindings/OpKind';
import type { OpsEvent } from './bindings/OpsEvent';
import type { PairedDevice } from './bindings/PairedDevice';
import type { PairingShown } from './bindings/PairingShown';
import type { PackFormat } from './bindings/PackFormat';
import type { PackLevel } from './bindings/PackLevel';
import type { PaneId } from './bindings/PaneId';
import type { PluginInfo } from './bindings/PluginInfo';
import type { PluginList } from './bindings/PluginList';
import type { PluginOutcome } from './bindings/PluginOutcome';
import type { PluginRef } from './bindings/PluginRef';
import type { PluginView } from './bindings/PluginView';
import type { RenamePreview } from './bindings/RenamePreview';
import type { RenameRule } from './bindings/RenameRule';
import type { SavedConnectOutcome } from './bindings/SavedConnectOutcome';
import type { SavedSite } from './bindings/SavedSite';
import type { SavedSiteInput } from './bindings/SavedSiteInput';
import type { SavedSites } from './bindings/SavedSites';
import type { SavedState } from './bindings/SavedState';
import type { SearchHit } from './bindings/SearchHit';
import type { SharingChange } from './bindings/SharingChange';
import type { ShellEvent } from './bindings/ShellEvent';
import type { ShellId } from './bindings/ShellId';
import type { SearchQuery } from './bindings/SearchQuery';
import type { SecretKind } from './bindings/SecretKind';
import type { SiteId } from './bindings/SiteId';
import type { SizeEvent } from './bindings/SizeEvent';
import type { SshHost } from './bindings/SshHost';
import type { SyncItem } from './bindings/SyncItem';
import type { SyncRemoval } from './bindings/SyncRemoval';
import type { TextQuery } from './bindings/TextQuery';
import type { TextWindow } from './bindings/TextWindow';
import type { TransferPlace } from './bindings/TransferPlace';
import type { TrashOutcome } from './bindings/TrashOutcome';
import type { UpdateInfo } from './bindings/UpdateInfo';
import type { UpdateProgress } from './bindings/UpdateProgress';
import type { ViewOpened } from './bindings/ViewOpened';
import type { VolumeEvent } from './bindings/VolumeEvent';
import { cmd } from './command-spec';
import type { EventSink } from './transport';

/**
 * Where the folder of search results is, for the backend to check on the way to it (see `within.rs`): `dir` is its path
 * below the folder searched `root`, names joined with `/` (`''` is the root itself).
 */
type ResultFolder = { root: string; dir: string };

/** Every backend command with its argument and result types; the key is the Rust `#[tauri::command]` name. */
export const commands = {
  app_info: cmd<undefined, AppInfo>(),
  update_check: cmd<undefined, UpdateInfo | null>(),
  update_install: cmd<{ version: string; onProgress: EventSink<UpdateProgress> }, null>(),
  app_relaunch: cmd<undefined, null>(),
  menu_subscribe: cmd<{ onCommand: EventSink<MenuCommand> }, null>(),
  pane_open: cmd<
    {
      pane: PaneId;
      path: string | null;
      child: string | null;
      showHidden: boolean;
      onEvent: EventSink<ListEvent>;
    },
    null
  >(),
  archive_open: cmd<
    { pane: PaneId; archive: string; dir: string; showHidden: boolean; onEvent: EventSink<ListEvent> },
    null
  >(),
  remote_hosts: cmd<undefined, SshHost[]>(),
  remote_connect: cmd<{ target: ConnectTarget; secret: string | null; kind: SecretKind | null }, ConnectOutcome>(),
  remote_connect_saved: cmd<{ id: string; secret: string | null; kind: SecretKind | null; remember: boolean }, SavedConnectOutcome>(),
  sites_list: cmd<undefined, SavedSites>(),
  sites_save: cmd<{ site: SavedSiteInput }, SavedSite>(),
  sites_forget: cmd<{ id: string }, null>(),
  remote_open: cmd<
    { pane: PaneId; site: SiteId; dir: string; child: string | null; showHidden: boolean; onEvent: EventSink<ListEvent> },
    null
  >(),
  remote_disconnect: cmd<{ site: SiteId }, null>(),
  archive_password: cmd<{ archive: string; password: string }, boolean>(),
  pane_folder_size: cmd<{ pane: PaneId; path: string; name: string; onEvent: EventSink<SizeEvent> }, null>(),
  shell_run: cmd<{ path: string; command: string; onEvent: EventSink<ShellEvent> }, ShellId>(),
  shell_stop: cmd<{ id: ShellId }, null>(),
  terminal_open: cmd<{ path: string }, null>(),
  find_start: cmd<{ query: FindQuery; onEvent: EventSink<FindEvent> }, FindId>(),
  find_cancel: cmd<{ id: FindId }, null>(),
  find_forget: cmd<{ id: FindId }, null>(),
  find_open: cmd<{ pane: PaneId; id: FindId; onEvent: EventSink<ListEvent> }, null>(),
  compare_start: cmd<
    { left: CompareRoot; right: CompareRoot; options: CompareOptions; onEvent: EventSink<CompareEvent> },
    CompareId
  >(),
  compare_cancel: cmd<{ id: CompareId }, null>(),
  compare_forget: cmd<{ id: CompareId }, null>(),
  volumes_list: cmd<{ onEvent: EventSink<VolumeEvent> }, null>(),
  ops_subscribe: cmd<{ onEvent: EventSink<OpsEvent> }, null>(),
  ops_start: cmd<{ kind: OpKind; from: string; names: string[]; to: string; verify: boolean; within?: ResultFolder }, JobId>(),
  ops_remote: cmd<{ kind: OpKind; from: TransferPlace; to: TransferPlace; names: string[]; verify: boolean }, JobId>(),
  ops_extract: cmd<{ archive: string; dir: string; names: string[]; to: string }, JobId>(),
  ops_task: cmd<{ from: string; names: string[]; task: JobTask }, JobId>(),
  ops_pack: cmd<
    {
      from: string;
      names: string[];
      archive: string;
      format: PackFormat;
      level: PackLevel;
      password: string | null;
      encryptNames: boolean;
    },
    JobId
  >(),
  ops_add_to_archive: cmd<{ archive: string; dir: string; from: string; names: string[] }, JobId>(),
  ops_control: cmd<{ job: JobId; action: ControlAction }, null>(),
  ops_answer: cmd<{ job: JobId; question: number; answer: Answer; all: boolean }, null>(),
  ops_rename: cmd<{ path: string; from: string; to: string }, null>(),
  ops_remote_rename: cmd<{ site: SiteId; dir: string; from: string; to: string }, null>(),
  ops_remote_mkdir: cmd<{ site: SiteId; dir: string; name: string }, string>(),
  ops_remote_delete: cmd<{ site: SiteId; dir: string; names: string[] }, JobId>(),
  rename_preview: cmd<{ path: string; names: string[]; rule: RenameRule }, RenamePreview>(),
  ops_sync_undo: cmd<{ job: JobId }, JobId>(),
  ops_rename_undo: cmd<{ job: JobId }, JobId>(),
  ops_sync: cmd<{ scan: CompareId; left: CompareRoot; right: CompareRoot; items: SyncItem[]; removals: SyncRemoval[]; permanent: boolean }, JobId>(),
  ops_trash: cmd<{ path: string; names: string[]; within?: ResultFolder }, TrashOutcome>(),
  ops_untrash: cmd<{ token: number }, number>(),
  ops_delete: cmd<{ path: string; names: string[]; within?: ResultFolder }, null>(),
  ops_mkdir: cmd<{ path: string; name: string }, string>(),
  ops_mkfile: cmd<{ path: string; name: string }, boolean>(),
  ops_properties: cmd<{ path: string; name: string }, ItemProperties>(),
  ops_link: cmd<{ kind: LinkKind; path: string; name: string; to: string; linkName: string }, null>(),
  view_open: cmd<{ path: string; name: string }, ViewOpened>(),
  archive_view_open: cmd<{ archive: string; dir: string; name: string }, ViewOpened>(),
  remote_view_open: cmd<{ site: SiteId; dir: string; name: string }, ViewOpened>(),
  view_close: cmd<{ session: number }, null>(),
  view_plugin: cmd<{ session: number; plugin: PluginRef }, PluginView>(),
  diff_next_difference: cmd<{ left: number; right: number; from: number; forward: boolean }, ByteDifference>(),
  view_bytes: cmd<{ session: number; offset: number; length: number }, ArrayBuffer>(),
  view_image_decode: cmd<{ session: number }, ArrayBuffer>(),
  thumb_get: cmd<{ path: string; name: string; size: number }, ArrayBuffer>(),
  columns_dimensions: cmd<{ path: string; names: string[] }, (Dimensions | null)[]>(),
  columns_checksum: cmd<{ path: string; name: string }, string>(),
  columns_git: cmd<{ path: string }, GitStatus>(),
  columns_plugin: cmd<{ path: string; names: string[]; plugin: PluginRef }, (PluginOutcome | null)[]>(),
  plugins_list: cmd<undefined, PluginList>(),
  plugins_enable: cmd<{ enabled: PluginRef[] }, PluginRef[]>(),
  plugins_add: cmd<undefined, PluginInfo | null>(),
  plugins_open_folder: cmd<undefined, null>(),
  view_text: cmd<{ session: number; query: TextQuery }, TextWindow>(),
  view_search: cmd<{ session: number; query: SearchQuery; onProgress: EventSink<number> }, SearchHit | null>(),
  view_search_cancel: cmd<{ session: number }, null>(),
  view_markdown: cmd<{ session: number; encoding: string }, MdDocument>(),
  view_archive: cmd<{ session: number }, ArchiveListing>(),
  view_media: cmd<{ session: number }, string>(),
  edit_open: cmd<{ path: string; name: string; encoding: string | null }, EditOpened>(),
  archive_edit_open: cmd<{ archive: string; dir: string; name: string; encoding: string | null }, EditOpened>(),
  edit_save: cmd<{ path: string; name: string; text: string; options: EditSaveOptions }, EditSaved>(),
  remote_edit_open: cmd<{ site: SiteId; dir: string; name: string; encoding: string | null }, EditOpened>(),
  remote_edit_save: cmd<{ site: SiteId; dir: string; name: string; text: string; options: EditSaveOptions }, EditSaved>(),
  edit_external: cmd<{ path: string; name: string }, ExternalEdit>(),
  file_open: cmd<{ path: string; name: string }, FileOpen>(),
  file_open_with_list: cmd<{ path: string; name: string }, OpenChoice[]>(),
  file_open_with: cmd<{ path: string; name: string; choice: OpenWithChoice; always: boolean }, FileOpen>(),
  approvals_forget: cmd<undefined, null>(),
  settings_open: cmd<undefined, null>(),
  settings_editor: cmd<undefined, EditorSetting | null>(),
  settings_file: cmd<undefined, string | null>(),
  editor_set_dirty: cmd<{ dirty: boolean }, null>(),
  editor_close_ack: cmd<undefined, null>(),
  app_close_confirmed: cmd<undefined, null>(),
  app_quit: cmd<undefined, null>(),
  devices_open: cmd<{ onEvent: EventSink<DevicesEvent>; session: number }, DevicesOverview>(),
  devices_pair_begin: cmd<undefined, PairingShown>(),
  devices_pair_cancel: cmd<undefined, boolean>(),
  devices_join: cmd<{ code: string; target: string }, PairedDevice>(),
  devices_discovered: cmd<undefined, FoundDevice[]>(),
  devices_status: cmd<{ nodeId: string }, DeviceStatus>(),
  devices_rename: cmd<{ nodeId: string; name: string }, PairedDevice[]>(),
  devices_unpair: cmd<{ nodeId: string }, PairedDevice[]>(),
  devices_list: cmd<undefined, PairedDevice[]>(),
  devices_connect: cmd<{ nodeId: string }, ConnectOutcome>(),
  devices_sharing: cmd<{ nodeId: string }, DeviceSharing>(),
  devices_sharing_change: cmd<{ nodeId: string; change: SharingChange }, DeviceSharing>(),
  devices_share_add: cmd<{ nodeId: string; writable: boolean }, DeviceSharing | null>(),
  devices_clip_accept: cmd<{ nodeId: string }, boolean>(),
  devices_clip_accept_set: cmd<{ nodeId: string; accept: boolean }, null>(),
  devices_clip_sync: cmd<{ nodeId: string }, boolean>(),
  devices_clip_sync_set: cmd<{ nodeId: string; sync: boolean }, null>(),
  clip_send: cmd<{ nodeId: string }, ClipSendOutcome>(),
  clip_sync_large: cmd<{ id: number; send: boolean }, ClipSent | null>(),
  clip_subscribe: cmd<{ onEvent: EventSink<ClipEvent> }, null>(),
  devices_inbox: cmd<undefined, InboxSetting>(),
  devices_inbox_choose: cmd<undefined, InboxSetting | null>(),
  devices_inbox_reset: cmd<undefined, InboxSetting>(),
  state_load: cmd<undefined, SavedState | null>(),
  state_save: cmd<{ state: SavedState }, null>(),
};

export type CommandName = keyof typeof commands;
export type CommandArgs<K extends CommandName> = (typeof commands)[K]['args'];
export type CommandResult<K extends CommandName> = (typeof commands)[K]['result'];
