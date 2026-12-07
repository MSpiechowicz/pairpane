import type { PairedDevice } from '$lib/ipc/bindings/PairedDevice';
import type { SavedSite } from '$lib/ipc/bindings/SavedSite';

import { type CommandId, COMMANDS, keysFor } from './commands';
import { score } from './fuzzy';

/** What the palette offers: a command, a saved connection to connect to, a folder to open in the active pane, a paired device to send the clipboard to, or a name of the active folder to go to. `label` is
 * what is matched, shown through `displayName`. */
export type PaletteItem =
  | { kind: 'command'; id: CommandId; label: string; keys: string | undefined }
  | { kind: 'site'; site: SavedSite; label: string }
  | { kind: 'device'; device: PairedDevice; label: string }
  | { kind: 'folder'; path: string; label: string }
  | { kind: 'file'; name: string; label: string };

/** Where the palette finds the folders and the names it offers. */
export interface PaletteSources {
  /** The folders visited last, the latest first. */
  folders: () => readonly string[];
  /** The names of the active folder. */
  names: () => readonly string[];
  /** The saved connections, offered (as `Connect to <name>`) once something is typed. */
  sites: () => readonly SavedSite[];
  /** The paired devices, offered (as `Send clipboard to <name>`) once something is typed. */
  devices: () => readonly PairedDevice[];
}

/** The most rows the palette shows for what is typed. */
export const MOST_SHOWN = 100;

/** How many recent folders show while nothing is typed. */
const RECENT_SHOWN = 8;

/** The order of the kinds, for items that score alike. */
const KIND_ORDER: Record<PaletteItem['kind'], number> = { command: 0, device: 1, site: 2, folder: 3, file: 4 };

/**
 * Ctrl+K: one field that finds a command, a saved connection, a recent folder or a name of the active folder by what is typed (its letters in
 * order, see `score`). With nothing typed it lists the commands and the latest folders. Up and Down move the choice,
 * Enter takes it.
 */
export class Palette {
  shown = $state(false);
  query = $state('');
  cursor = $state(0);
  /** Only this kind is offered (the devices, when the shortcut asks which one to send the clipboard to); everything otherwise. */
  only = $state<PaletteItem['kind']>();

  readonly #sources: PaletteSources;

  constructor(sources: PaletteSources) {
    this.#sources = sources;
  }

  /** What matches the query, the best first, at most {@link MOST_SHOWN}: worked out once for each query. */
  get items(): PaletteItem[] {
    return this.#items;
  }

  readonly #items = $derived.by(() => this.#match(this.query));

  #match(query: string): PaletteItem[] {
    const devices: PaletteItem[] = this.#sources.devices().map((device) => ({ kind: 'device', device, label: `Send clipboard to ${device.name}` }));

    if (this.only === 'device') {
      // As they are listed while nothing is typed: the choice is among a few, by their names.
      return query.trim() === '' ? devices : this.#ranked(query, devices);
    }

    const commands: PaletteItem[] = COMMANDS.map(({ id, label }) => ({ kind: 'command', id, label, keys: keysFor(id) }));
    const folders: PaletteItem[] = this.#sources.folders().map((path) => ({ kind: 'folder', path, label: path }));

    // Every command, and the latest folders whatever their number.
    if (query.trim() === '') {
      return [...commands, ...folders.slice(0, RECENT_SHOWN)];
    }

    const names: PaletteItem[] = this.#sources.names().map((name) => ({ kind: 'file', name, label: name }));
    const sites: PaletteItem[] = this.#sources.sites().map((site) => ({ kind: 'site', site, label: `Connect to ${site.name}` }));

    return this.#ranked(query, [...commands, ...devices, ...sites, ...folders, ...names]);
  }

  /** What of `items` matches `query`, the best first, at most {@link MOST_SHOWN}. */
  #ranked(query: string, items: readonly PaletteItem[]): PaletteItem[] {
    const ranked: { item: PaletteItem; score: number }[] = [];
    for (const item of items) {
      const found = score(query, item.label);
      if (found !== undefined) {
        ranked.push({ item, score: found });
      }
    }

    ranked.sort((a, b) => b.score - a.score || KIND_ORDER[a.item.kind] - KIND_ORDER[b.item.kind]);

    return ranked.slice(0, MOST_SHOWN).map(({ item }) => item);
  }

  /** Opens with nothing typed; `only` limits what is offered to one kind. */
  show(only?: PaletteItem['kind']) {
    this.query = '';
    this.cursor = 0;
    this.only = only;
    this.shown = true;
  }

  close() {
    this.shown = false;
  }

  /** The query changed: the best match is chosen again. */
  type(query: string) {
    this.query = query;
    this.cursor = 0;
  }

  /** Moves the choice by `delta`, round the ends. */
  move(delta: number) {
    const count = this.items.length;
    if (count > 0) {
      this.cursor = (this.cursor + delta + count) % count;
    }
  }

  /** Takes the item at `index` (the chosen one by default) and closes; `undefined` when there is none. */
  take(index = this.cursor): PaletteItem | undefined {
    const item = this.items[index];
    if (item !== undefined) {
      this.close();
    }

    return item;
  }
}
