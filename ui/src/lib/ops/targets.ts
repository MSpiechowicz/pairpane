import { withoutNested } from '$lib/find/results';
import type { Entry } from '$lib/ipc/bindings/Entry';
import type { SiteId } from '$lib/ipc/bindings/SiteId';
import type { TransferPlace } from '$lib/ipc/bindings/TransferPlace';
import { type ArchiveSpot, archiveFile, archiveName, isWritableArchive, joinInner, joinPath } from '$lib/panes/archive';
import type { RemotePlace } from '$lib/panes/remote';
import type { PaneView } from '$lib/panes/view.svelte';
import { remoteRequest, uploadRequest } from '$lib/remote/transfer';

import type { FileAction } from './dialogs';

/**
 * What a dialog is opened for: items to copy or move into a folder, one item to rename or link to, a new item, or
 * the first part of a split file to join in a folder, archives (or items of one) to extract, items to add to the
 * folder of an archive, or items to copy or move between a folder on a server and one on this computer, in either direction.
 * A rename or a new folder with a `site` is in the folder `path` of that server.
 */
export type OpRequest =
  /** `results`: the names are paths below `from` (the folder searched), as the rows of a search-results pane have them. */
  | { kind: 'copy' | 'move'; from: string; names: string[]; to: string; results?: true }
  /** The parts that go with `name` (its `.001`) are joined into a file in the folder `to`. */
  | { kind: 'combine'; from: string; name: string; to: string }
  | { kind: 'rename'; path: string; name: string; dir: boolean; site?: SiteId }
  | { kind: 'mkdir'; path: string; site?: SiteId }
  | { kind: 'mkfile'; path: string }
  /** A link to `name` in `path`, made in the folder `to`. */
  | { kind: 'symlink' | 'hardlink'; path: string; name: string; dir: boolean; to: string }
  /**
   * Each of `archives` is extracted into the folder `to`: the `names` in the folder it names (the selection of an
   * archive pane), or, with no names, the whole archive (archives picked in a folder).
   */
  | { kind: 'extract'; archives: ArchiveSpot[]; names: string[]; to: string }
  /** The `names` in the folder `from` are added to the archive `archive`, into its folder `dir` (`''`: its root). */
  | { kind: 'add'; archive: string; dir: string; from: string; names: string[] }
  /** The `names` in the folder `from` go to the folder `to`, one of the two on a server; `shown` is where they go, as the dialog says it. */
  | { kind: 'remote'; move: boolean; from: TransferPlace; to: TransferPlace; names: string[]; shown: string };

/**
 * The kinds of dialog a key asks for. Adding to an archive and a transfer with a server are not: they are what
 * copying becomes when the other pane shows a writable archive, or a pane shows a server.
 */
export type DialogKind = Exclude<OpRequest['kind'], 'add' | 'remote'>;

/**
 * The names an operation acts on: the selected entries the pane shows (the quick filter hides the rest, which an
 * operation must not touch unseen), or the entry under the cursor when none is. The `..` row is no entry, so it
 * never counts. Names are in the folder's order.
 */
export function targets(view: PaneView): string[] {
  return chosen(view).map((entry) => entry.name);
}

/** The entries {@link targets} names: the selected ones the pane shows, or the one under the cursor. */
export function chosen(view: PaneView): Entry[] {
  const selected = view.selectedShown();
  if (selected.length > 0) {
    return selected;
  }

  const under = view.entryAt(view.cursor);
  return under === undefined ? [] : [under];
}

/** What the card says when an action is asked of a pane that shows a folder on a server, or would write into one. */
export const REMOTE_NOTICE = 'On a server, files can only be copied, moved, renamed, deleted, viewed and edited, and folders made, for now.';

/** What the card says when an action would change an archive's contents. */
export const READ_ONLY_NOTICE = 'Archives are read-only here — extract first (F5).';

/** What the card says when an action other than copying would write into a pane that shows an archive. */
export const INTO_ARCHIVE_NOTICE = 'Only copying works into an archive.';

/** What the card says when files would be added to an archive of a kind that cannot be written (RAR, a lone `.gz`). */
export const CANT_ADD_NOTICE = 'Files can’t be added to this kind of archive.';

/** What the card says when an archive's items would be extracted into another archive. */
export const EXTRACT_INTO_ARCHIVE_NOTICE = 'Can’t extract into an archive.';

/** What the card says when an action needs the plain names of one folder, which search results are not. */
export const RESULTS_NOTICE = 'Open the file’s folder first.';

/** What the card says when something would be written into a pane that shows search results. */
export const INTO_RESULTS_NOTICE = 'Can’t write into search results.';

/** What the card says when search results would be copied into an archive. */
export const RESULTS_TO_ARCHIVE_NOTICE = 'Search results can’t be copied into an archive — open the file’s folder first.';

/** The actions that work on search results: they take the names below the folder searched, one folder at a time. */
const FROM_RESULTS: ReadonlySet<FileAction> = new Set(['copy', 'trash', 'deletePermanently', 'pack']);

/** The actions that change the folder a server pane shows: they work on the server, not on this computer. */
const ON_SERVER: ReadonlySet<FileAction> = new Set(['rename', 'renameInline', 'newFolder', 'trash', 'deletePermanently']);

/** The actions that write into the other pane's folder. */
const WRITES_TO_OTHER: ReadonlySet<FileAction> = new Set(['copy', 'move', 'symlink', 'hardlink', 'split', 'combine', 'extract']);

/**
 * Why `action` cannot run between these panes, or `undefined` when it can: on a server only renaming, deleting (there
 * is no Trash: both keys delete for good) and making folders are done in its own folder, and items are copied or moved
 * between it and a listed folder on this computer, either way (a server pane is asked first: a folder there is
 * read-only, which would make copying out of it an extraction), nothing changes an archive (copying out of one is
 * extracting), and only copying from a folder is written into one, when it is of a kind that can be.
 * Search results are only copied, removed and packed, and nothing is written into them.
 */
export function refusal(action: FileAction, source: PaneView, other: PaneView): string | undefined {
  // Open with… and Forget allowed programs say what they cannot do themselves.
  if (action === 'openWith' || action === 'forgetApprovals') {
    return undefined;
  }

  if (source.listing.remote !== undefined) {
    if (ON_SERVER.has(action)) {
      return undefined;
    }

    return (action === 'copy' || action === 'move') && other.listing.path !== undefined ? undefined : REMOTE_NOTICE;
  }

  if (other.listing.remote !== undefined && WRITES_TO_OTHER.has(action)) {
    return (action === 'copy' || action === 'move') && source.listing.path !== undefined ? undefined : REMOTE_NOTICE;
  }

  if (source.listing.results !== undefined && !FROM_RESULTS.has(action)) {
    return RESULTS_NOTICE;
  }

  if (other.listing.results !== undefined && WRITES_TO_OTHER.has(action)) {
    return INTO_RESULTS_NOTICE;
  }

  if (source.listing.results !== undefined && action === 'copy' && other.listing.archive !== undefined) {
    return RESULTS_TO_ARCHIVE_NOTICE;
  }

  if (source.listing.readonly && action !== 'copy' && action !== 'extract') {
    return READ_ONLY_NOTICE;
  }

  const target = other.listing.archive;
  if (target === undefined || !WRITES_TO_OTHER.has(action)) {
    return undefined;
  }

  if (source.listing.readonly || action === 'extract') {
    return EXTRACT_INTO_ARCHIVE_NOTICE;
  }

  if (action !== 'copy') {
    return INTO_ARCHIVE_NOTICE;
  }

  return isWritableArchive(archiveName(target.archive)) ? undefined : CANT_ADD_NOTICE;
}

/** The first part of a split file: the one the parts are joined from. */
export const isFirstPart = (name: string) => name.endsWith('.001');

/**
 * The dialog for a key in `source`'s pane, or `undefined` when there is nothing to act on. Copy and move offer the
 * folder of the other pane; rename and the links act on the entry under the cursor, a link goes to the other pane's
 * folder; so does combining, which acts on a first part (`.001`) only; a new folder or file is made in the pane's
 * folder. In an archive pane copying is extracting the selection, as it is for Extract in any pane (which takes the
 * archives that are selected in a folder). Copying into a pane that shows an archive adds the items to it.
 * `into` is the folder row of the other pane a drag & drop was dropped on: what goes there lands inside it, not in
 * the pane's own folder.
 */
export function requestFor(kind: DialogKind, source: PaneView, other: PaneView, into?: string): OpRequest | undefined {
  // Before the archive and results branches: a listing on a server is read-only, which is no sign of an archive.
  const server = source.listing.remote;
  if (server !== undefined) {
    return requestOnServer(kind, server, source, other, into);
  }

  const onServer = other.listing.remote;
  if (onServer !== undefined && (kind === 'copy' || kind === 'move')) {
    const from = source.listing.path;
    const names = targets(source);
    return from !== undefined && names.length > 0 ? uploadRequest(kind, from, names, placeOnServer(onServer, into)) : undefined;
  }

  if (kind === 'copy' && source.listing.results !== undefined) {
    return resultsRequest(source, folderOf(other, into));
  }

  if (kind === 'extract' || (kind === 'copy' && source.listing.readonly)) {
    return extractRequest(source, folderOf(other, into));
  }

  const path = source.listing.path;
  if (path === undefined) {
    return undefined;
  }

  if (kind === 'mkdir' || kind === 'mkfile') {
    return { kind, path };
  }

  if (kind === 'combine') {
    const part = source.entryAt(source.cursor);
    const to = folderOf(other, into);
    return part !== undefined && part.kind === 'file' && isFirstPart(part.name) ? { kind, from: path, name: part.name, to } : undefined;
  }

  if (kind === 'rename' || kind === 'symlink' || kind === 'hardlink') {
    const under = source.entryAt(source.cursor);
    const to = folderOf(other, into);
    if (under === undefined || (kind !== 'rename' && to === '')) {
      return undefined;
    }

    const dir = under.kind === 'dir';
    return kind === 'rename' ? { kind, path, name: under.name, dir } : { kind, path, name: under.name, dir, to };
  }

  const names = targets(source);
  if (names.length === 0) {
    return undefined;
  }

  const archive = other.listing.archive;
  if (kind === 'copy' && archive !== undefined) {
    return { kind: 'add', archive: archive.archive, dir: into !== undefined ? joinInner(archive.dir, into) : archive.dir, from: path, names };
  }

  return { kind, from: path, names, to: folderOf(other, into) };
}

/** The folder of the pane `other` that a drop names: the folder row `into` when it is one, else the pane's own folder (`''` when it has none). */
function folderOf(other: PaneView, into: string | undefined): string {
  const path = other.listing.path;
  return into !== undefined && path !== undefined ? joinPath(path, into) : (path ?? '');
}

/** The place on a server that a drop names: the folder row `into` below the pane's folder when it is one (paths on a server are always `/`-separated). */
function placeOnServer(place: RemotePlace, into: string | undefined): RemotePlace {
  if (into === undefined) {
    return place;
  }

  const dir = place.dir.endsWith('/') ? place.dir + into : `${place.dir}/${into}`;
  return { ...place, dir };
}

/** The dialog for a key in a pane that shows the folder `server`: copying or moving to a folder here, a rename of the item under the cursor, a new folder. */
function requestOnServer(kind: DialogKind, server: RemotePlace, source: PaneView, other: PaneView, into?: string): OpRequest | undefined {
  const { site, dir: path } = server;

  if (kind === 'mkdir') {
    return { kind, path, site };
  }

  if (kind === 'rename') {
    const under = source.entryAt(source.cursor);
    return under === undefined ? undefined : { kind, path, name: under.name, dir: under.kind === 'dir', site };
  }

  const names = targets(source);
  const to = folderOf(other, into);
  return (kind === 'copy' || kind === 'move') && to !== '' && names.length > 0 ? remoteRequest(kind, server, names, to) : undefined;
}

/** The names of the chosen results, as paths below the folder searched; those inside another chosen one are left out. */
export function resultTargets(view: PaneView): string[] {
  return withoutNested(targets(view));
}

/** Copying the chosen results of a search into the folder `to`: their names are paths below the folder searched. */
function resultsRequest(source: PaneView, to: string): OpRequest | undefined {
  const from = source.listing.folder;
  const names = resultTargets(source);
  return from !== undefined && names.length > 0 ? { kind: 'copy', from, names, to, results: true } : undefined;
}

/** The archives to extract from `source`: the open archive's selection, or the archives chosen in its folder. */
function extractRequest(source: PaneView, to: string): OpRequest | undefined {
  const { archive, path } = source.listing;
  if (archive !== undefined) {
    const names = targets(source);
    return names.length > 0 ? { kind: 'extract', archives: [archive], names, to } : undefined;
  }

  const archives = path === undefined ? [] : chosen(source).flatMap((entry) => archiveFile(path, entry) ?? []);
  return archives.length > 0 ? { kind: 'extract', archives: archives.map((archive) => ({ archive, dir: '' })), names: [], to } : undefined;
}

/** How much of a name to select for renaming: all of it but the extension (a folder or `.bashrc` has none). */
export function stemLength(name: string, dir: boolean): number {
  const dot = name.lastIndexOf('.');
  return dir || dot <= 0 || dot === name.length - 1 ? name.length : dot;
}
