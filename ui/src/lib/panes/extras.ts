import type { Dimensions } from '$lib/ipc/bindings/Dimensions';
import type { Entry } from '$lib/ipc/bindings/Entry';
import type { GitMark } from '$lib/ipc/bindings/GitMark';
import type { PluginOutcome } from '$lib/ipc/bindings/PluginOutcome';
import type { PluginRef } from '$lib/ipc/bindings/PluginRef';

import { displayName } from './format';
import type { Listing } from './listing.svelte';
import { inFetchOrder, type Range } from './scroll';
import { placeOf, whereIs } from './thumbs';
import type { PaneView } from './view.svelte';

/** How many hex digits of a checksum the column shows; the tooltip has all of them. */
export const CHECKSUM_DIGITS = 12;

/** The text shown where a value is known not to exist. */
const NONE = '–';

/**
 * The names of pictures the backend can read the size of: the ones it makes thumbnails of, and AVIF, which it reads the
 * header of but does not decode. A dot file (`.avif`) has no extension.
 */
const SIZED = /.\.(?:jpe?g|png|gif|webp|bmp|heic|heif|avif)$/i;

/** Whether `name` looks like a picture the backend can read the size of. */
export function hasDimensions(name: string): boolean {
  return SIZED.test(name);
}

/** One file to ask the backend about: where it is, and the key under which what it says is kept. */
export interface ExtraTarget {
  /** Names the file and its state (folder, name, size and time), so that a changed file is asked about again. */
  key: string;
  /** The real folder that holds the file, and its name in it. */
  folder: string;
  name: string;
  /** Looks like a picture whose size can be read: only those have dimensions to ask for. */
  picture: boolean;
}

/** The files one plugin is wanted to give a value for, the most wanted first. */
export interface PluginWant {
  plugin: PluginRef;
  targets: readonly ExtraTarget[];
}

/** What the pane wants known now, the most wanted first. */
export interface ExtraWants {
  dimensions: readonly ExtraTarget[];
  checksums: readonly ExtraTarget[];
  /** For each plugin whose column is shown, the files in view and near it (any file: a plugin says itself which it has a value for). */
  plugins?: readonly PluginWant[];
  /** The folders that hold the items in view, whose git status is wanted (one answer covers a whole folder). */
  git: readonly string[];
  /** How many times the listing has been reloaded: a git status kept before that is out of date. */
  reloads: number;
}

/** What a pane that shows no extra column wants. */
export const NOTHING: ExtraWants = { dimensions: [], checksums: [], plugins: [], git: [], reloads: 0 };

/** The SHA-256 of a file, or why there is none (too big, or not readable). */
export type Checksum = { hex: string } | { problem: string };

/** Where an item is for the Git column: the real folder that holds it and its name there. */
export interface GitPlace {
  folder: string;
  name: string;
  /** The item is a folder: the mark of a folder tells about what is inside it. */
  dir?: boolean;
}

/**
 * What is known of one folder's git status: the marks of its entries by name, why there are none (a repository too big to read,
 * one that cannot be read here or is not read for what it names, a system without the column), or `null` outside a repository.
 */
export type GitFolder = { marks: ReadonlyMap<string, GitMark> } | { problem: string } | null;

/** The colour of a cell's text, by the name of the variable that gives it. */
export type Tone = 'accent' | 'ok' | 'danger' | 'dim';

/** What a cell shows, and what its tooltip says (the full value). */
export interface Cell {
  text: string;
  tip?: string;
  tone?: Tone;
}

/**
 * The marks, the most serious first (a sort by the column goes by this order), with the letter, the words for a file and
 * for a folder, and the colour of each. A folder's mark is the most serious of what is inside it, so its words say
 * "something inside"; a file with changes both staged and not is modified.
 */
const GIT_MARKS: readonly { mark: GitMark; text: string; tip: string; dirTip: string; tone: Tone }[] = [
  { mark: 'conflicted', text: 'U', tip: 'Conflicted: a merge left conflicts in it', dirTip: 'Conflicted: something inside has merge conflicts', tone: 'danger' },
  { mark: 'modified', text: 'M', tip: 'Modified: has changes that are not staged', dirTip: 'Modified: something inside has changes that are not staged', tone: 'accent' },
  { mark: 'staged', text: 'S', tip: 'Staged: added to the next commit', dirTip: 'Staged: something inside is added to the next commit, and nothing else has changes', tone: 'ok' },
  { mark: 'untracked', text: '?', tip: 'Untracked: git does not know it yet', dirTip: 'Untracked: git does not know it, or what is inside it, yet', tone: 'dim' },
  { mark: 'ignored', text: '!', tip: 'Ignored: git leaves it out', dirTip: 'Ignored: git leaves it out', tone: 'dim' },
];

/**
 * Where `entry` of `listing` is for the Git column (a folder too has a status): `undefined` for `..` and inside an archive.
 * A link to a folder is a file to git (one entry, with no folder to hold something inside), so it is not `dir`.
 */
export function gitPlaceOf(listing: Listing, entry: Entry | undefined): GitPlace | undefined {
  const at = whereIs(listing, entry);
  return at && { ...at, dir: entry?.kind === 'dir' && entry.linkTarget === null };
}

/**
 * What to ask for to fill the extra columns for `entry` of `listing`, or `undefined` when it has none: a folder, `..`,
 * a special file, and anything inside an archive (reading it would unpack it). A search result or a flat view has the
 * real folder worked out from the path of the item.
 */
export function extraTargetOf(listing: Listing, entry: Entry | undefined): ExtraTarget | undefined {
  const place = placeOf(listing, entry);
  return place && { ...place, picture: hasDimensions(place.name) };
}

/** The extra columns the pane shows: whether each of the three is, and the plugins that are turned on (their columns are shown). */
export interface ExtraShown {
  dimensions: boolean;
  checksum: boolean;
  git: boolean;
  plugins?: readonly PluginRef[];
}

/**
 * What the items of `view` in the run `visible`, then those in `near` (which holds them), ask for in the columns that
 * are `shown`: the order is the order to fetch in.
 */
export function wantedExtras(view: PaneView, visible: Range, near: Range, shown: ExtraShown): ExtraWants {
  const plugins = shown.plugins ?? [];
  if (!shown.dimensions && !shown.checksum && !shown.git && plugins.length === 0) {
    return NOTHING;
  }

  const dimensions: ExtraTarget[] = [];
  const checksums: ExtraTarget[] = [];
  const files: ExtraTarget[] = [];
  const folders = new Set<string>();

  for (const row of inFetchOrder(visible, near)) {
    const entry = view.entryAt(row);
    const target = extraTargetOf(view.listing, entry);

    // Any item has a git status, a folder too; one request answers for all the items of a folder.
    const at = shown.git ? gitPlaceOf(view.listing, entry) : undefined;
    if (at !== undefined) {
      folders.add(at.folder);
    }

    if (target === undefined) {
      continue;
    }

    if (shown.dimensions && target.picture) {
      dimensions.push(target);
    }
    if (shown.checksum) {
      checksums.push(target);
    }
    files.push(target);
  }

  return {
    dimensions,
    checksums,
    plugins: plugins.map((plugin) => ({ plugin, targets: files })),
    git: [...folders],
    reloads: view.listing.reloads,
  };
}

/** The Dimensions cell: empty until the size is known (and for what is no picture), a dash for a picture with none. */
export function dimensionsCell(target: ExtraTarget | undefined, value: Dimensions | null | undefined): Cell {
  if (target === undefined || !target.picture || value === undefined) {
    return { text: '' };
  }

  if (value === null) {
    return { text: NONE, tip: 'No dimensions' };
  }

  return { text: `${value.width}×${value.height}`, tip: `${value.width} × ${value.height} pixels` };
}

/** The Checksum cell: empty until it is known, the first digits with the whole digest as tooltip, or a dash with the reason. */
export function checksumCell(target: ExtraTarget | undefined, value: Checksum | undefined): Cell {
  if (target === undefined || value === undefined) {
    return { text: '' };
  }

  if ('problem' in value) {
    return { text: NONE, tip: displayName(value.problem) };
  }

  return { text: value.hex.slice(0, CHECKSUM_DIGITS), tip: value.hex };
}

/**
 * A plugin's cell: empty until its answer is known, and for a file it has no value for; the text it gave (the tooltip has it
 * whole, for it may be cut short), or a dash with the reason it gave none. The text is the plugin's: written out like a name.
 */
export function pluginCell(target: ExtraTarget | undefined, outcome: PluginOutcome | null | undefined): Cell {
  if (target === undefined || outcome === undefined || outcome === null) {
    return { text: '' };
  }

  if ('problem' in outcome) {
    return { text: NONE, tip: displayName(outcome.problem) };
  }

  const text = displayName(outcome.text);
  return { text, tip: text };
}

/** What a pane sorts a file by in a plugin's column: what the plugin gave for it; `undefined` while it is not known, and when it gave nothing. */
export function pluginSortKey(outcome: PluginOutcome | null | undefined): number | string | undefined {
  return outcome && 'text' in outcome ? outcome.sort : undefined;
}

/** What a pane sorts a file by in the Dimensions column: its pixel count; `undefined` while it is not known. */
export function pixelsOf(value: Dimensions | null | undefined): number | undefined {
  return value ? value.width * value.height : undefined;
}

/** The Git cell: empty until the folder is known, for a clean item and outside a repository; a dash with the reason for a folder whose repository is not read. */
export function gitCell(place: GitPlace | undefined, folder: GitFolder | undefined): Cell {
  if (place === undefined || !folder) {
    return { text: '' };
  }

  if ('problem' in folder) {
    return { text: NONE, tip: displayName(folder.problem) };
  }

  const found = GIT_MARKS.find(({ mark }) => mark === folder.marks.get(place.name));
  return found ? { text: found.text, tip: place.dir ? found.dirTip : found.tip, tone: found.tone } : { text: '' };
}

/** What a pane sorts a file by in the Git column: how serious its mark is (0 is the most); `undefined` for an item with none, and while it is not known. */
export function severityOf(place: GitPlace | undefined, folder: GitFolder | undefined): number | undefined {
  if (place === undefined || !folder || 'problem' in folder) {
    return undefined;
  }

  const index = GIT_MARKS.findIndex(({ mark }) => mark === folder.marks.get(place.name));
  return index < 0 ? undefined : index;
}
