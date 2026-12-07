import { groupResults, type Within } from '$lib/find/results';
import type { CommandArgs, CommandName } from '$lib/ipc/commands';
import { type InvokeOptions, IpcFailure, type Transport } from '$lib/ipc/transport';
import { archiveName } from '$lib/panes/archive';
import { displayName } from '$lib/panes/format';
import { isWindowsPlatform } from '$lib/panes/keys';
import { serverMkdir, serverRename } from '$lib/remote/change';

import { type OpRequest, stemLength } from './targets';

/** What a key or a menu item asks the file actions to do. */
export type FileAction =
  | 'copy'
  | 'move'
  | 'rename'
  | 'renameInline'
  | 'multiRename'
  | 'newFolder'
  | 'newFile'
  | 'trash'
  | 'deletePermanently'
  | 'symlink'
  | 'hardlink'
  | 'properties'
  | 'attributes'
  | 'checksum'
  | 'verifyChecksum'
  | 'split'
  | 'combine'
  | 'extract'
  | 'pack'
  /** Not a file's, but run the same way (see `ItemTools`): the Open with… dialog, and the palette's Forget allowed programs. */
  | 'openWith'
  | 'forgetApprovals';

/** What the OS calls the place deleted items go to. */
export const trashName = () => (isWindowsPlatform() ? 'Recycle Bin' : 'Trash');

/** `“a.pdf”` for one item (shown safely, see {@link displayName}), `3 items` for more. */
export function what(names: readonly string[]): string {
  return names.length === 1 ? `“${displayName(names[0])}”` : `${names.length} items`;
}

/** How a dialog looks: its title, the field's name and start, how much of it is selected, its button. */
export interface Spec {
  title: string;
  confirm: string;
  /** The accessible name of the text field. */
  label: string;
  hint?: string;
  initial: string;
  /** How much of `initial` starts selected (all of it when not given), so that typing keeps an extension. */
  stem?: number;
  /** Whether the job can be verified after it ran. */
  verify: boolean;
  /** The field only shows where the job goes: it cannot be changed. */
  fixed?: boolean;
}

/** Where an archive's folder is shown: the archive, then `▸` and the folder in it (`/` is its root). */
export function archivePlace(archive: string, dir: string): string {
  return `${archive} ▸ ${dir === '' ? '/' : dir}`;
}

export function specOf(request: OpRequest): Spec {
  switch (request.kind) {
    case 'copy':
    case 'move': {
      const verb = request.kind === 'copy' ? 'Copy' : 'Move';
      return { title: `${verb} ${what(request.names)} to`, confirm: verb, label: 'Target folder', initial: request.to, verify: true };
    }
    case 'remote': {
      const verb = request.move ? 'Move' : 'Copy';
      return { title: `${verb} ${what(request.names)} to`, confirm: verb, label: 'Target folder', initial: request.shown, verify: true, fixed: true };
    }
    case 'add':
      return {
        title: `Copy ${what(request.names)} to`,
        confirm: 'Copy',
        label: 'Archive folder',
        hint: 'The archive is written again with the new items.',
        initial: archivePlace(request.archive, request.dir),
        verify: false,
        fixed: true,
      };
    case 'extract': {
      const items = request.names.length > 0 ? request.names : request.archives.map(({ archive }) => archiveName(archive));
      return { title: `Extract ${what(items)} to`, confirm: 'Extract', label: 'Target folder', initial: request.to, verify: false };
    }
    case 'combine':
      return {
        title: `Combine ${what([request.name])} to`,
        confirm: 'Combine',
        label: 'Target folder',
        hint: 'Joins .001, .002, … in order. A .crc file next to them names the new file and checks it.',
        initial: request.to,
        verify: false,
      };
    case 'rename':
      return {
        title: 'Rename',
        confirm: 'Rename',
        label: 'New name',
        initial: request.name,
        stem: stemLength(request.name, request.dir),
        verify: false,
      };
    case 'mkdir':
      return {
        title: 'New folder',
        confirm: 'Create',
        label: 'Folder name',
        hint: 'Put / between names to make folders inside folders.',
        initial: '',
        verify: false,
      };
    case 'mkfile':
      return { title: 'New file', confirm: 'Create', label: 'File name', initial: '', verify: false };
    case 'symlink':
    case 'hardlink': {
      const kind = request.kind === 'symlink' ? 'symbolic' : 'hard';
      return {
        title: `Create ${kind} link to ${what([request.name])}`,
        confirm: 'Create',
        label: 'Link name',
        initial: request.name,
        stem: stemLength(request.name, request.dir),
        verify: false,
      };
    }
  }
}

/** Something to tell the user once a dialog is done: the new file was made, but not opened. */
export interface Notice {
  text: string;
  error: boolean;
}

/** The name the owner puts its cursor on, and what to tell the user. */
export interface Done {
  name: string;
  notice?: Notice;
}

/** A new file of a program or script type is never opened; the backend says so by answering `false`. */
const NOT_OPENED = 'Created; not opened because it is a program or script';

async function makeFile(ipc: Transport, path: string, name: string): Promise<Done> {
  try {
    const opened = await ipc.invoke('ops_mkfile', { path, name });
    return opened ? { name } : { name, notice: { text: NOT_OPENED, error: false } };
  } catch (error) {
    // The file was made, only opening it failed.
    const failure = IpcFailure.from(error);
    if (failure.code !== 'process') {
      throw failure;
    }

    return { name, notice: { text: failure.message, error: true } };
  }
}

/**
 * The folders a copy or move takes its items from, and the names in each. For search results `within` says where the
 * folder is below the one searched, so that the backend can tell it is still the one that was searched.
 */
function folders(request: Extract<OpRequest, { kind: 'copy' | 'move' }>): { folder: string; names: string[]; within?: Within }[] {
  if (!request.results) {
    return [{ folder: request.from, names: request.names }];
  }

  return groupResults(request.from, request.names).map(({ folder, names, dir }) => ({ folder, names, within: { root: request.from, dir } }));
}

/**
 * `ipc` that calls `onCall` once a command was handed to it. A call that throws before that (a refusal of the page's own)
 * asked nothing of the backend.
 */
export function watched(ipc: Transport, onCall: () => void): Transport {
  return {
    invoke<K extends CommandName>(...call: [K, CommandArgs<K>, InvokeOptions?]) {
      const answer = ipc.invoke(...call);
      onCall();
      return answer;
    },
  };
}

/** Asks the backend for what the dialog stands for; a refusal rejects. */
export async function perform(ipc: Transport, request: OpRequest, value: string, verify: boolean): Promise<Done> {
  switch (request.kind) {
    case 'copy':
    case 'move':
      // Search results are in many folders: one job for each, in the order their folders first appear; one that is refused stops the rest.
      for (const { folder, names, within } of folders(request)) {
        await ipc.invoke('ops_start', { kind: request.kind, from: folder, names, to: value, verify, within });
      }
      return { name: value };
    case 'remote':
      await ipc.invoke('ops_remote', {
        kind: request.move ? 'move' : 'copy',
        from: request.from,
        to: request.to,
        names: request.names,
        verify,
      });
      return { name: value };
    case 'add':
      await ipc.invoke('ops_add_to_archive', { archive: request.archive, dir: request.dir, from: request.from, names: request.names });
      return { name: value };
    case 'extract':
      // One job for each archive; one that is refused stops the rest, which the dialog shows.
      for (const { archive, dir } of request.archives) {
        await ipc.invoke('ops_extract', { archive, dir, names: request.names, to: value });
      }
      return { name: value };
    case 'combine':
      await ipc.invoke('ops_task', { from: request.from, names: [request.name], task: { kind: 'combine', to: value } });
      return { name: value };
    case 'rename':
      if (request.site === undefined) {
        await ipc.invoke('ops_rename', { path: request.path, from: request.name, to: value });
      } else {
        await serverRename(ipc, { site: request.site, dir: request.path }, request.name, value);
      }
      return { name: value };
    case 'mkdir':
      if (request.site !== undefined) {
        return { name: await serverMkdir(ipc, { site: request.site, dir: request.path }, value) };
      }
      return { name: await ipc.invoke('ops_mkdir', { path: request.path, name: value }) };
    case 'mkfile':
      return makeFile(ipc, request.path, value);
    case 'symlink':
    case 'hardlink':
      await ipc.invoke('ops_link', {
        kind: request.kind === 'symlink' ? 'symbolic' : 'hard',
        path: request.path,
        name: request.name,
        to: request.to,
        linkName: value,
      });
      return { name: value };
  }
}
