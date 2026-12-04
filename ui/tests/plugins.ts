// Test helpers for the plugins: the plugin files the backend lists, and its answers to the plugin commands.
import type { PluginInfo } from '$lib/ipc/bindings/PluginInfo';
import type { PluginOutcome } from '$lib/ipc/bindings/PluginOutcome';
import type { PluginRef } from '$lib/ipc/bindings/PluginRef';
import type { PluginView } from '$lib/ipc/bindings/PluginView';
import type { ViewOpened } from '$lib/ipc/bindings/ViewOpened';
import type { CommandName } from '$lib/ipc/commands';
import { pluginCatalog } from '$lib/plugins/catalog.svelte';

/** The hash of a plugin file: 64 lowercase hex digits made of `digit`. */
export const hashOf = (digit: string) => digit.repeat(64);

/** A plugin file the backend lists: one that can be turned on, with the id for a name and `over` where a test wants another. */
export function pluginInfo(id: string, over: Partial<PluginInfo> = {}): PluginInfo {
  return {
    id,
    hash: hashOf(id.charAt(0) || '0'),
    file: `${id}.wasm`,
    name: `Plugin ${id}`,
    version: '1.0.0',
    kind: 'column',
    label: id.toUpperCase(),
    width: 90,
    headBytes: 0,
    sort: 'none',
    extensions: [],
    ...over,
  };
}

/** A viewer plugin file the backend lists: it adds the view `label` for the files with one of `extensions`. */
export function viewerInfo(id: string, extensions: string[], over: Partial<PluginInfo> = {}): PluginInfo {
  return pluginInfo(id, { kind: 'viewer', width: 0, extensions, ...over });
}

/** An archive plugin file the backend lists: it reads the archives with one of `extensions`, read only, and adds the format `label`. */
export function archiveInfo(id: string, extensions: string[], over: Partial<PluginInfo> = {}): PluginInfo {
  return pluginInfo(id, { kind: 'archive', width: 0, extensions, ...over });
}

/** The session the backend opens for what a viewer plugin made: a text file of `size` bytes, UTF-8. */
export const derivedOpened = (session: number, size = 0): ViewOpened => ({
  session,
  name: 'out',
  size,
  modified: null,
  kind: { kind: 'text' },
  encoding: 'UTF-8',
});

/** What the backend holds for a plugin's picture: the width and the height (u32, little-endian), then the RGBA pixels, all `fill`. */
export function pictureBytes(width: number, height: number, fill = 255): Uint8Array {
  const bytes = new Uint8Array(8 + width * height * 4).fill(fill);
  new DataView(bytes.buffer).setUint32(0, width, true);
  new DataView(bytes.buffer).setUint32(4, height, true);

  return bytes;
}

/** The refusal of a view that has nothing to show (the plugin answered none). */
export const NOTHING_TO_SHOW = { code: 'unsupported', message: 'the plugin has nothing to show for this file' };

export interface PluginWorld {
  /** The files in the plugins folder. */
  plugins?: PluginInfo[];
  /** Whether plugins can run on this system. */
  available?: boolean;
  note?: string;
  /** What "Add plugin…" adds (`null`: the picker was cancelled). */
  added?: PluginInfo | null;
  /** What a plugin says of a file; no value for any by default. */
  value?: (name: string, plugin: PluginRef) => PluginOutcome | null;
  /** What a viewer plugin makes of the file of a session; by default it has nothing to show. */
  view?: (args: { session: number; plugin: PluginRef }) => PluginView | Promise<PluginView>;
}

type Answers = Partial<Record<CommandName, (args: never) => unknown>>;

/**
 * What a backend with the plugins folder `world` answers to the plugin commands: the list as it is, only the plugins that can
 * run and have the hash that was asked for are agreed to, each plugin file has `value` to say for a file, and a viewer makes `view` of one.
 */
export function pluginAnswers({ plugins = [], available = true, note, added = null, value = () => null, view = () => Promise.reject(NOTHING_TO_SHOW) }: PluginWorld = {}): Answers {
  return {
    plugins_list: () => ({ available, plugins, ...(note === undefined ? {} : { note }) }),
    plugins_enable: (({ enabled }: { enabled: PluginRef[] }) =>
      available ? enabled.filter((ref) => plugins.some((info) => info.id === ref.id && info.hash === ref.hash && info.problem === undefined)) : []) as never,
    plugins_add: () => added,
    plugins_open_folder: () => null,
    view_plugin: view as never,
    columns_plugin: (({ names, plugin }: { names: string[]; plugin: PluginRef }) => names.map((name) => value(name, plugin))) as never,
  };
}

/** Makes the app's plugin catalog list `plugins` and have them turned on (the backend agreed), as `followPlugins` does with a backend. */
export function turnOnPlugins(...plugins: PluginInfo[]) {
  pluginCatalog.list = { available: true, plugins };
  pluginCatalog.enabled = plugins.map(({ id, hash }) => ({ id, hash }));
}
