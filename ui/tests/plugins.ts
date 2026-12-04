// Test helpers for the plugins: the plugin files the backend lists, and its answers to the five plugin commands.
import type { PluginInfo } from '$lib/ipc/bindings/PluginInfo';
import type { PluginOutcome } from '$lib/ipc/bindings/PluginOutcome';
import type { PluginRef } from '$lib/ipc/bindings/PluginRef';
import type { CommandName } from '$lib/ipc/commands';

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
    label: id.toUpperCase(),
    width: 90,
    headBytes: 0,
    sort: 'none',
    ...over,
  };
}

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
}

type Answers = Partial<Record<CommandName, (args: never) => unknown>>;

/**
 * What a backend with the plugins folder `world` answers to the plugin commands: the list as it is, only the plugins that can
 * run and have the hash that was asked for are agreed to, and each plugin file has `value` to say for a file.
 */
export function pluginAnswers({ plugins = [], available = true, note, added = null, value = () => null }: PluginWorld = {}): Answers {
  return {
    plugins_list: () => ({ available, plugins, ...(note === undefined ? {} : { note }) }),
    plugins_enable: (({ enabled }: { enabled: PluginRef[] }) =>
      available ? enabled.filter((ref) => plugins.some((info) => info.id === ref.id && info.hash === ref.hash && info.problem === undefined)) : []) as never,
    plugins_add: () => added,
    plugins_open_folder: () => null,
    columns_plugin: (({ names, plugin }: { names: string[]; plugin: PluginRef }) => names.map((name) => value(name, plugin))) as never,
  };
}
