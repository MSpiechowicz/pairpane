import type { Entry } from '$lib/ipc/bindings/Entry';
import { IpcFailure, type Transport } from '$lib/ipc/transport';

import type { Listing } from './listing.svelte';

/** Says something to the user; `error` marks a failure. */
export type Say = (text: string, error: boolean) => void;

/** Opens the Open with… dialog for a file in the folder `path`. */
export type OpenWith = (path: string, entry: Entry) => void;

export const PROGRAM_NOTICE = 'This is a program; Pairpane does not run it. F3 views it, F4 edits it.';
export const ELSEWHERE_NOTICE = 'Files here are opened with F3 or F4.';
export const NO_PROGRAM_NOTICE = 'No program is set for this type of file. Add an open rule in Settings, or use F3 or F4.';

/**
 * Enter on a file (any other entry is not its business): hands it to the program the user's `open` rules name for its
 * type; a type no rule names opens the Open with… dialog (a notice, when there is none). Only a file in a real folder on this computer goes there; one in an archive, on a server
 * or a paired device, or among search results has no such folder to give, so a notice points to the viewer and the
 * editor instead.
 */
export async function openFile(
  ipc: Transport,
  listing: Listing,
  entry: Entry | undefined,
  say: Say | undefined,
  openWith?: OpenWith,
): Promise<void> {
  if (entry?.kind !== 'file') {
    return;
  }

  const folder = listing.path;
  if (folder === undefined) {
    say?.(ELSEWHERE_NOTICE, false);
    return;
  }

  try {
    const outcome = await ipc.invoke('file_open', { path: folder, name: entry.name });
    if (outcome === 'runnable') {
      say?.(PROGRAM_NOTICE, false);
    } else if (outcome === 'noProgram' && openWith !== undefined) {
      openWith(folder, entry);
    } else if (outcome === 'noProgram') {
      say?.(NO_PROGRAM_NOTICE, false);
    }
  } catch (error) {
    say?.(IpcFailure.from(error).message, true);
  }
}
