import type { JobId } from '$lib/ipc/bindings/JobId';
import type { JobRemote } from '$lib/ipc/bindings/JobRemote';
import type { Transport } from '$lib/ipc/transport';

/** `from` in the folder `place` of a server is renamed to `to`; a refusal (the server's, or a name already taken) rejects. */
export async function serverRename(ipc: Transport, place: JobRemote, from: string, to: string): Promise<void> {
  await ipc.invoke('ops_remote_rename', { site: place.site, dir: place.dir, from, to });
}

/** The folder `name` (`a/b/c` makes folders in folders) is made in the folder `place` of a server; answers the first folder it made. */
export function serverMkdir(ipc: Transport, place: JobRemote, name: string): Promise<string> {
  return ipc.invoke('ops_remote_mkdir', { site: place.site, dir: place.dir, name });
}

/** The `names` in the folder `place` of a server are deleted for good, by a job in the Transfers panel (a server has no Trash). */
export function deleteOnServer(ipc: Transport, place: JobRemote, names: string[]): Promise<JobId> {
  return ipc.invoke('ops_remote_delete', { site: place.site, dir: place.dir, names });
}
