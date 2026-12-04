import type { PluginOutcome } from '$lib/ipc/bindings/PluginOutcome';
import type { PluginRef } from '$lib/ipc/bindings/PluginRef';
import type { Transport } from '$lib/ipc/transport';

import { type Cell, type ExtraTarget, type PluginWant, pluginCell, pluginSortKey } from './extras';
import { FAILED_WAIT_MS, Lane, runBatch } from './extrasLane';
import { Kept } from './kept.svelte';

/** How many names one request for a plugin's values holds at the most (the backend refuses more). */
export const PLUGIN_BATCH = 64;
/** How many requests are out at once: the backend runs two plugin calls at a time. */
const PLUGIN_BATCHES = 2;
/** How many values are kept (a file a plugin has no value for counts too): the least recently wanted go first. */
const MAX_KEPT = 2000;

/** One file to ask a plugin about, under the key that names the plugin file and the state of the file asked about. */
interface PluginTarget {
  key: string;
  plugin: PluginRef;
  folder: string;
  name: string;
}

/** The key a value is kept under: the hash of the plugin (a changed plugin is another one) and the file as the pane lists it. */
const keyOf = (plugin: PluginRef, target: ExtraTarget) => `${plugin.hash}\0${target.key}`;

/**
 * What the plugins that are turned on say of the files of one pane. The pane says what it wants ({@link want}: for each
 * plugin the files in view first); the files of a folder are asked about in one request (up to {@link PLUGIN_BATCH}
 * names), two requests at a time for all the plugins, and what was not answered is asked about again. The backend
 * answers for as many files as it had time for (the first ones), so a request is answered in part and the rest of its files stay
 * queued. The values are kept in a bounded cache, and a file a plugin has no value for is kept as such. A request that
 * fails for a passing reason is not kept: its files wait a while. A busy backend is waited for like the other columns do.
 */
export class PluginValues {
  readonly #kept = new Kept<PluginOutcome | null>(MAX_KEPT);
  readonly #lane = new Lane(PLUGIN_BATCHES);
  /** What is asked for, in the order to ask: what the pane wants that is not kept yet. */
  #queue: readonly PluginTarget[] = [];
  readonly #ipc: Transport;
  /** Called when an answer came: the queue is looked at again. */
  readonly #changed: () => void;

  constructor(ipc: Transport, changed: () => void) {
    this.#ipc = ipc;
    this.#changed = changed;
  }

  /** The cell of `target` in the column of `plugin`. */
  cell(plugin: PluginRef, target: ExtraTarget | undefined): Cell {
    return pluginCell(target, target && this.#kept.get(keyOf(plugin, target)));
  }

  /** What a sort by the column of `plugin` goes by for `target`. */
  sortKey(plugin: PluginRef, target: ExtraTarget): number | string | undefined {
    return pluginSortKey(this.#kept.get(keyOf(plugin, target)));
  }

  /**
   * Sets what the pane wants now. The files of all the plugins are taken turn about, the most wanted first; what is kept
   * is not asked for again.
   */
  want(wants: readonly PluginWant[], now: number) {
    const ranked = wants.flatMap(({ plugin, targets }) =>
      targets.map((target, rank) => ({ rank, item: { key: keyOf(plugin, target), plugin, folder: target.folder, name: target.name } })),
    );

    this.#queue = ranked
      .sort((a, b) => a.rank - b.rank)
      .map(({ item }) => item)
      .filter((item) => !this.#kept.wanted(item.key));
    this.#lane.retarget(this.#queue, now);
  }

  /** Sends the requests that can go (one plugin's files of one folder each); returns when to look again if the lane is waiting with work to do. */
  drain(now: number): number | undefined {
    return this.#lane.drain(this.#queue, now, (due) => {
      const first = due[0];
      const same = (item: PluginTarget) => item.plugin.hash === first.plugin.hash && item.folder === first.folder;
      void this.#load(due.filter(same).slice(0, PLUGIN_BATCH));
    });
  }

  /**
   * The values of `batch` (one plugin's files of one folder). What the backend answered for is kept, a `null` for a file
   * the plugin has no value for; the files after the answered ones stay queued.
   */
  async #load(batch: readonly PluginTarget[]) {
    const { plugin, folder } = batch[0];
    const names = batch.map((target) => target.name);
    await runBatch<PluginOutcome | null>(
      this.#lane,
      batch,
      () => this.#queue,
      FAILED_WAIT_MS,
      () => this.#ipc.invoke('columns_plugin', { path: folder, names, plugin }),
      (found) => this.#answered(batch, found),
    );
    this.#changed();
  }

  #answered(batch: readonly PluginTarget[], found: readonly (PluginOutcome | null)[]) {
    const answered = batch.slice(0, found.length);
    answered.forEach((target, index) => this.#kept.set(target.key, found[index] ?? null));

    // Answered: they leave the queue, so that a value the cache has to drop again is not asked for in a loop.
    const done = new Set(answered.map((target) => target.key));
    this.#queue = this.#queue.filter((target) => !done.has(target.key));

    // An answer for none of them would be asked for in a loop too.
    if (answered.length === 0) {
      const after = Date.now() + FAILED_WAIT_MS;
      batch.forEach((target) => this.#lane.delay(target.key, after));
    }
  }
}
