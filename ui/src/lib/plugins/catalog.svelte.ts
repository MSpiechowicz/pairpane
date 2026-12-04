import { untrack } from 'svelte';

import type { PluginInfo } from '$lib/ipc/bindings/PluginInfo';
import type { PluginList } from '$lib/ipc/bindings/PluginList';
import type { PluginRef } from '$lib/ipc/bindings/PluginRef';
import { IpcFailure, type Transport } from '$lib/ipc/transport';
import { isArchiveName } from '$lib/panes/archiveNames';
import type { PluginColumn } from '$lib/panes/order';
import { type Preferences, preferences } from '$lib/shell/preferences.svelte';

import { MAX_PLUGIN_FILE_BYTES, pickPlugin } from './extensions';

/** One plugin that is turned on, with what its column needs: the title and the width it asked for, and its name for the tooltip of the header. */
export interface PluginColumnSpec {
  column: PluginColumn;
  label: string;
  /** The width of the column's track, in pixels. */
  width: number;
  plugin: PluginRef;
  /** The name the plugin gives itself. */
  name: string;
}

/** One viewer plugin that is turned on: the name of the view it adds, the extensions it shows and what is needed to ask the backend to run it. */
export interface PluginViewerSpec {
  id: string;
  /** The name of the view, for the toolbar. */
  label: string;
  /** The name the plugin gives itself. */
  name: string;
  /** Lowercase, without the dot. */
  extensions: readonly string[];
  plugin: PluginRef;
}

/** One archive plugin that is turned on: the extensions of the archives it reads (read only) and what is needed to ask the backend to run it. */
export interface PluginArchiveSpec {
  id: string;
  /** The name of the archive format. */
  label: string;
  /** The name the plugin gives itself. */
  name: string;
  /** Lowercase, without the dot. */
  extensions: readonly string[];
  plugin: PluginRef;
}

/** How long to wait before asking again after a failure, the first time and at most. */
const RETRY_FIRST_MS = 3000;
const RETRY_LAST_MS = 60_000;

/** The refs as one text, to tell whether the set the backend has is the one the user chose. */
const sameness = (refs: readonly PluginRef[]) => JSON.stringify(refs.map(({ id, hash }) => [id, hash]));

/**
 * The plugins as the app knows them: the folder's list as the backend last gave it (the settings page and the panes
 * both read it) and the ones that are turned on, which are the ones the backend agreed to run. What the user turned on is
 * the preferences' (`plugins`); {@link follow} tells the backend, and the column of a plugin is there once the backend
 * agreed and the list has the plugin with the hash that was turned on.
 */
export class PluginCatalog {
  /** The plugins folder as last listed; `undefined` until it was asked for (or when that failed, see {@link failure}). */
  list = $state.raw<PluginList>();
  /** Why the folder could not be listed, as the backend says it (a fixed text). */
  failure = $state<string>();
  /** The plugins the backend agreed to run. */
  enabled = $state.raw<readonly PluginRef[]>([]);

  /** The plugins that are turned on and can run: the ones the backend agreed to, found in the list with the hash that was turned on. */
  #runnable = $derived.by<readonly { ref: PluginRef; info: PluginInfo }[]>(() => {
    const plugins = this.list?.available ? this.list.plugins : [];

    return this.enabled.flatMap((ref) => {
      const info = plugins.find((found) => found.id === ref.id && found.hash === ref.hash);
      return info === undefined || info.problem !== undefined ? [] : [{ ref, info }];
    });
  });

  /** The columns of the plugins that are turned on, in the order they were turned on. A plugin that cannot run, a viewer and an archive plugin are not among them. */
  columns = $derived.by<readonly PluginColumnSpec[]>(() =>
    this.#runnable.flatMap(({ ref, info }) =>
      info.kind === 'column' ? [{ column: `plugin:${ref.id}` as const, label: info.label, width: info.width, plugin: ref, name: info.name }] : [],
    ),
  );

  /** The viewers of the plugins that are turned on and can run, in the order they were turned on. */
  viewers = $derived.by<readonly PluginViewerSpec[]>(() =>
    this.#runnable.flatMap(({ ref, info }) =>
      info.kind === 'viewer' ? [{ id: ref.id, label: info.label, name: info.name, extensions: info.extensions, plugin: ref }] : [],
    ),
  );

  /** The archive plugins that are turned on and can run, in the order they were turned on. */
  archives = $derived.by<readonly PluginArchiveSpec[]>(() =>
    this.#runnable.flatMap(({ ref, info }) =>
      info.kind === 'archive' ? [{ id: ref.id, label: info.label, name: info.name, extensions: info.extensions, plugin: ref }] : [],
    ),
  );

  #loading: Promise<boolean> | undefined;
  /** A listing that waits for the one in flight, so that it starts after something that was done meanwhile. */
  #queued: Promise<boolean> | undefined;
  /** What the user wants to run, and what was last sent to the backend (to send nothing twice). */
  #want: readonly PluginRef[] = [];
  #sent = '';
  /** The one run that tells the backend (so an answer is never out of date and a change made meanwhile is one more run), and whether it is going. */
  #running: Promise<void> | undefined;
  #busy = false;
  #timer: ReturnType<typeof setTimeout> | undefined;
  #wait = RETRY_FIRST_MS;

  /** The plugin whose column is `column`, if it is turned on. */
  refOf(column: PluginColumn): PluginRef | undefined {
    return this.columns.find((spec) => spec.column === column)?.plugin;
  }

  /**
   * The viewer to offer for a file called `name` of `size` bytes: the one whose extension matches longest, then the one with the lowest id. None for a file
   * the backend would not give a plugin (over 64 MiB).
   */
  viewerFor(name: string, size: number): PluginViewerSpec | undefined {
    return size > MAX_PLUGIN_FILE_BYTES ? undefined : pickPlugin(this.viewers, name);
  }

  /**
   * The archive plugin that reads a file called `name` of `size` bytes: the one whose extension matches longest, then the one with the lowest id. None for an
   * archive the backend would not give a plugin (over 64 MiB), and none for a name a built-in archive kind has (that kind reads it).
   */
  archiveFor(name: string, size: number): PluginArchiveSpec | undefined {
    return size > MAX_PLUGIN_FILE_BYTES || isArchiveName(name) ? undefined : pickPlugin(this.archives, name);
  }

  /** Lists the plugins folder (the backend reads the files, so it can take a moment); a request already out is the answer. Whether it worked. */
  load(ipc: Transport): Promise<boolean> {
    if (this.#loading === undefined) {
      const run = this.#list(ipc).finally(() => (this.#loading = undefined));
      this.#loading = run;
    }

    return this.#loading;
  }

  /** Lists the folder again, in a request that starts now: one already out may have read the folder before what was changed in it, so this one follows it. */
  refresh(ipc: Transport): Promise<boolean> {
    if (this.#loading === undefined) {
      return this.load(ipc);
    }

    this.#queued ??= this.#loading.then(() => {
      this.#queued = undefined;
      return this.load(ipc);
    });

    return this.#queued;
  }

  /** A list that fails or is not one leaves the last good one in place (the columns and the sorts by them stay), and says why. */
  async #list(ipc: Transport) {
    try {
      const found: unknown = await ipc.invoke('plugins_list', undefined);
      const valid = typeof found === 'object' && found !== null && 'plugins' in found && Array.isArray(found.plugins);
      if (valid) {
        this.list = found as PluginList;
        // A listing can turn plugins off in the backend (a file gone, changed or with a twin): the choice is sent again.
        this.#sent = '';
        void this.retry(ipc);
      }

      this.failure = valid ? undefined : 'The plugins cannot be listed.';
      return valid;
    } catch (error) {
      this.failure = IpcFailure.from(error).message;
      return false;
    }
  }

  /** Tells the backend `refs`; what it answers is what runs. `undefined` when that failed. */
  async #send(ipc: Transport, refs: readonly PluginRef[]) {
    this.#sent = sameness(refs);

    try {
      const agreed: unknown = await ipc.invoke('plugins_enable', { enabled: [...refs] });
      return Array.isArray(agreed) ? (agreed as PluginRef[]) : [];
    } catch {
      this.#sent = '';
      return undefined;
    }
  }

  /** Runs again after a wait that doubles up to a minute, so a backend that keeps failing is not asked in a loop. */
  #later(ipc: Transport) {
    clearTimeout(this.#timer);
    this.#timer = setTimeout(() => void this.retry(ipc), this.#wait);
    this.#wait = Math.min(this.#wait * 2, RETRY_LAST_MS);
  }

  /** Brings the backend to what the user wants: the folder listed first, then the set sent, again for what changed while it was out. */
  async #settle(ipc: Transport) {
    this.#busy = true;
    clearTimeout(this.#timer);
    this.#timer = undefined;

    try {
      for (;;) {
        const refs = this.#want;
        const key = sameness(refs);

        if (refs.length === 0 && this.enabled.length === 0) {
          this.#sent = key;
          this.#wait = RETRY_FIRST_MS;
          return;
        }

        if (key === this.#sent) {
          return;
        }

        if (this.list === undefined) {
          // Nothing is sent before the folder is known: the backend would agree to none of it, and that would be taken as the answer.
          if (!(await this.load(ipc)) && this.list === undefined) {
            return this.#later(ipc);
          }

          continue;
        }

        const agreed = await this.#send(ipc, refs);
        if (key !== sameness(this.#want)) {
          continue; // the choice changed while this was out: its answer is out of date, the latest set is sent next
        }

        if (agreed === undefined) {
          this.enabled = [];
          return this.#later(ipc);
        }

        this.enabled = agreed;
        this.#wait = RETRY_FIRST_MS;
      }
    } finally {
      this.#busy = false;
    }
  }

  /** Does what is left to do about the user's choice (when the folder or the backend failed before); nothing if there is none. */
  retry(ipc: Transport): Promise<void> {
    if (!this.#busy) {
      this.#running = this.#settle(ipc);
    }

    return this.#running ?? Promise.resolve();
  }

  /**
   * The user's choice of plugins is now `refs`. With none, and none running, nothing is asked of the backend (it has not
   * even looked at the plugins folder); otherwise the folder is listed once, and the backend is told the set. A slow
   * answer is waited for, and a choice made meanwhile is sent after it (one request out at a time). What fails is tried
   * again, later and later.
   */
  follow(ipc: Transport, refs: readonly PluginRef[]): Promise<void> {
    this.#want = refs;
    return this.retry(ipc);
  }
}

/** The plugins of the app. */
export const pluginCatalog = new PluginCatalog();

/**
 * Makes the panes follow the plugins the user turned on: tells the backend whenever the choice changes, and has the
 * folder listed first (the column's title and width are what the plugin says). While no plugin is turned on nothing is
 * asked (the settings page lists the folder itself when it opens). Call while a component is being set up: it starts an effect.
 */
export function followPlugins(ipc: Transport, prefs: Preferences = preferences, catalog: PluginCatalog = pluginCatalog) {
  $effect(() => {
    const refs = prefs.value.plugins;
    untrack(() => void catalog.follow(ipc, refs));
  });
}
