import type { ArchiveSpot } from '$lib/ipc/bindings/ArchiveSpot';
import type { Entry } from '$lib/ipc/bindings/Entry';
import type { PaneLocation } from '$lib/ipc/bindings/PaneLocation';
import { pluginCatalog } from '$lib/plugins/catalog.svelte';
import { isArchiveName } from './archiveNames';
import { isWindowsPlatform } from './keys';
import type { PaneTabs } from './tabs.svelte';

export { isArchiveName, isWritableArchive } from './archiveNames';
export type { ArchiveSpot };

/**
 * Whether a file called `name` of `size` bytes is an archive to open: one of the built-in kinds, or one a plugin that is turned
 * on reads (a name a built-in kind has never goes to a plugin). A plugin archive is only read.
 */
export function opensAsArchive(name: string, size: number): boolean {
  return isArchiveName(name) || pluginCatalog.archiveFor(name, size) !== undefined;
}

/** The path of the entry `name` in the real folder `folder`, with the folder's own kind of separator. */
export function joinPath(folder: string, name: string): string {
  if (/[\\/]$/.test(folder)) {
    return folder + name;
  }

  return folder + (folder.includes('\\') && !folder.includes('/') ? '\\' : '/') + name;
}

/**
 * Whether both paths name the same archive file. A path the backend built and one a pane holds can differ in how they
 * are written: on Windows in the separator, a trailing one and the case; elsewhere only in a trailing `/`.
 */
export function sameArchivePath(a: string, b: string): boolean {
  if (isWindowsPlatform()) {
    return windowsKey(a) === windowsKey(b);
  }

  return withoutTrailing(a, '/') === withoutTrailing(b, '/');
}

/** An add to `archive` ended (or stopped): the panes that show that archive list it again, from the file. */
export function reloadShowing(panes: readonly Pick<PaneTabs, 'view'>[], archive: string) {
  for (const { view } of panes) {
    const { listing } = view;
    if (listing.archive !== undefined && sameArchivePath(listing.archive.archive, archive)) {
      void listing.reload();
    }
  }
}

/** `path` without trailing `separator`s, unless it is only separators (a root). */
function withoutTrailing(path: string, separator: string): string {
  let end = path.length;
  while (end > 1 && path[end - 1] === separator) {
    end -= 1;
  }

  return path.slice(0, end);
}

/**
 * A Windows path in one form for comparing: `\` separators, no verbatim prefix (`\\?\C:\…` is `C:\…`,
 * `\\?\UNC\host\…` is `\\host\…`), no trailing separator (a drive root `C:\` keeps it), lower case.
 */
function windowsKey(path: string): string {
  let plain = path.replaceAll('/', '\\');
  if (/^\\\\\?\\unc\\/i.test(plain)) {
    plain = `\\\\${plain.slice('\\\\?\\UNC\\'.length)}`;
  } else if (plain.startsWith('\\\\?\\')) {
    plain = plain.slice('\\\\?\\'.length);
  }

  const key = withoutTrailing(plain, '\\').toLowerCase();
  return /^[a-z]:$/.test(key) ? `${key}\\` : key;
}

/** The last name of an archive's path. */
export function archiveName(archive: string): string {
  return archive.split(/[\\/]/).at(-1) ?? archive;
}

/** The folder `name` inside the archive folder `dir` (`""` is the archive's root). */
export function joinInner(dir: string, name: string): string {
  return dir === '' ? name : `${dir}/${name}`;
}

/**
 * Where going up from the archive folder `archive` leads, and the name to put the cursor on there: the folder
 * above in the archive (the one we leave), or from its root the real `folder` that holds it (the archive itself).
 */
export function above(
  archive: ArchiveSpot,
  folder: string,
): { spot: ArchiveSpot; left: string } | { folder: string; left: string } {
  if (archive.dir === '') {
    return { folder, left: archiveName(archive.archive) };
  }

  const cut = archive.dir.lastIndexOf('/');
  return {
    spot: {
      archive: archive.archive,
      dir: archive.dir.slice(0, Math.max(cut, 0)),
    },
    left: archive.dir.slice(cut + 1),
  };
}

/** The path of the file `entry` when it is an archive to open from the real folder `folder`. */
export function archiveFile(folder: string, entry: Entry | undefined): string | undefined {
  return entry?.kind === 'file' && opensAsArchive(entry.name, entry.size) ? joinPath(folder, entry.name) : undefined;
}

/** Whether both are the same place in the same archive. */
export function sameSpot(a: ArchiveSpot | undefined, b: ArchiveSpot | undefined): boolean {
  if (a === undefined || b === undefined) {
    return a === b;
  }

  return a.archive === b.archive && a.dir === b.dir;
}

/** The place in an archive a listing `location` is, or `undefined` when it is not inside one. */
export function spotOf(location: PaneLocation): ArchiveSpot | undefined {
  return location.kind === 'archive' ? { archive: location.archive, dir: location.dir } : undefined;
}

/** The key of a crumb in the path bar: real folders are told apart by their path, archive steps by their folder too. */
export const crumbKey = (crumb: { path: string; inside?: string }) => `${crumb.path}\0${crumb.inside ?? ''}`;
