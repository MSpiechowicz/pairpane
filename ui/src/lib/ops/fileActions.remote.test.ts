import { afterEach, describe, expect, it } from 'vitest';

import type { Entry } from '$lib/ipc/bindings/Entry';
import { IpcFailure } from '$lib/ipc/transport';
import { PaneTabs } from '$lib/panes/tabs.svelte';
import { preferences } from '$lib/shell/preferences.svelte';

import { arrive, deliverRemote, entry, fakeBackend, remoteStart } from '../../../tests/panes';
import { FileActions } from './fileActions.svelte';

afterEach(() => preferences.set({ confirmTrash: true }));

/** The left pane (active) lists `/srv` (docs, a.txt, b.txt) on the server `me@host` (site 1); the right one lists nothing yet. */
async function world(answers: Parameters<typeof fakeBackend>[0] = {}) {
  const backend = fakeBackend(answers);
  const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
  await deliverRemote(backend, panes.left.view.listing, '/srv', [entry('docs', 'dir'), entry('a.txt'), entry('b.txt')]);

  return { backend, panes, left: panes.left.view, files: new FileActions(backend.ipc, panes, () => 'left') };
}

const sent = (backend: ReturnType<typeof fakeBackend>, command: string) =>
  backend.invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);

/** The server lists `/srv` again, with `entries`, on the channel its last open made. */
function listed(backend: ReturnType<typeof fakeBackend>, entries: Entry[]) {
  backend.last().emit(remoteStart(1, 'me@host', '/srv', entries.length));
  backend.last().emit({ kind: 'batch', offset: 0, entries });
  backend.last().emit({ kind: 'done', dirs: 0, files: entries.length, bytes: 0, free: null });
}

describe('deleting on a server', () => {
  it.each(['trash', 'deletePermanently'] as const)('%s asks to delete for good, and starts no move to the Trash', async (action) => {
    const { backend, files, left } = await world();
    left.setCursor(2);

    files.run(action);

    expect(files.removal).toMatchObject({ permanent: true, path: '/srv', names: ['a.txt'], server: { site: 1, dir: '/srv' } });
    expect(files.toast).toBeUndefined();
    expect(sent(backend, 'ops_trash')).toEqual([]);
  });

  it.each(['trash', 'deletePermanently'] as const)('%s asks even when the setting for the Trash question is off', async (action) => {
    preferences.set({ confirmTrash: false });
    const { backend, files, left } = await world();
    left.setCursor(2);

    files.run(action);

    expect(files.removal?.permanent).toBe(true);
    expect(sent(backend, 'ops_remote_delete')).toEqual([]);
    expect(files.modal).toBe(true);
  });

  it('confirming queues one job with the server, its folder and the selected names, and clears the selection', async () => {
    const { backend, files, left } = await world({ ops_remote_delete: () => 5 });
    left.pick(2, 'toggle');
    left.pick(3, 'toggle');

    files.run('deletePermanently');
    await files.confirmRemoval();

    expect(sent(backend, 'ops_remote_delete')).toEqual([{ site: 1, dir: '/srv', names: ['a.txt', 'b.txt'] }]);
    expect(sent(backend, 'ops_delete')).toEqual([]);
    expect(sent(backend, 'ops_trash')).toEqual([]);
    expect(left.selectedShown()).toEqual([]);
    expect(files.removal).toBeUndefined();
  });

  it('a folder is deleted by name like a file, and nothing is asked when the cursor is on `..`', async () => {
    const { backend, files, left } = await world({ ops_remote_delete: () => 5 });

    left.setCursor(0);
    files.run('deletePermanently');
    expect(files.removal).toBeUndefined();

    left.setCursor(1);
    files.run('deletePermanently');
    await files.confirmRemoval();
    expect(sent(backend, 'ops_remote_delete')).toEqual([{ site: 1, dir: '/srv', names: ['docs'] }]);
  });

  it('a refusal rejects and keeps the question, for the dialog to show', async () => {
    const { files, left } = await world({
      ops_remote_delete: () => {
        throw new IpcFailure({ code: 'invalidInput', message: 'Cannot reach this server: it is not connected.' });
      },
    });
    left.setCursor(2);

    files.run('deletePermanently');

    await expect(files.confirmRemoval()).rejects.toThrow('Cannot reach this server');
    expect(files.removal).toBeDefined();
  });

  it('a folder on this computer is still asked about as a move to the Trash when the other pane is a server', async () => {
    const { backend, panes } = await world();
    await panes.right.view.listing.open('/work');
    arrive(backend.last(), '/work', [entry('c.txt')]);
    panes.right.view.setCursor(1);

    const files = new FileActions(backend.ipc, panes, () => 'right');
    files.run('trash');

    expect(files.removal).toMatchObject({ permanent: false, path: '/work', names: ['c.txt'] });
    expect(files.removal?.server).toBeUndefined();
    expect(sent(backend, 'ops_remote_delete')).toEqual([]);
  });
});

describe('renaming and making folders on a server', () => {
  it('a renamed item is asked of the server, every pane on the folder lists it again, and the cursor goes to the new name', async () => {
    const { backend, files, left } = await world({ ops_remote_rename: () => null });
    left.setCursor(2);
    files.run('rename');
    const opened = backend.opens.length;

    expect(files.dialog?.request).toEqual({ kind: 'rename', path: '/srv', name: 'a.txt', dir: false, site: 1 });
    files.dialogDone('z.txt');

    expect(backend.opens).toHaveLength(opened + 1);
    listed(backend, [entry('docs', 'dir'), entry('b.txt'), entry('z.txt')]);
    expect(left.entryAt(left.cursor)?.name).toBe('z.txt');
    expect(files.dialog).toBeUndefined();
  });

  it('a new folder lists the folder again and puts the cursor on the first folder made', async () => {
    const { backend, files, left } = await world();
    files.run('newFolder');
    const opened = backend.opens.length;

    expect(files.dialog?.request).toEqual({ kind: 'mkdir', path: '/srv', site: 1 });
    files.dialogDone('new');

    expect(backend.opens).toHaveLength(opened + 1);
    listed(backend, [entry('docs', 'dir'), entry('new', 'dir'), entry('a.txt'), entry('b.txt')]);
    expect(left.entryAt(left.cursor)?.name).toBe('new');
  });

  it('a pane on another folder is left alone', async () => {
    const { backend, files, panes } = await world();
    await deliverRemote(backend, panes.right.view.listing, '/other', [entry('x')]);
    files.run('newFolder');
    const opened = backend.opens.length;

    files.dialogDone('new');

    expect(backend.opens).toHaveLength(opened + 1);
  });

  it('a rename that failed in the dialog lists the folder again and leaves the cursor and the dialog', async () => {
    const { backend, files, left } = await world();
    left.setCursor(2);
    files.run('rename');
    const opened = backend.opens.length;

    files.dialogFailed();

    expect(backend.opens).toHaveLength(opened + 1);
    expect(files.dialog?.request).toMatchObject({ kind: 'rename', name: 'a.txt' });
    expect(left.entryAt(left.cursor)?.name).toBe('a.txt');
  });

  it('a new folder that failed in the dialog lists the folder again, as folders made before the failure stay', async () => {
    const { backend, files } = await world();
    files.run('newFolder');
    const opened = backend.opens.length;

    files.dialogFailed();

    expect(backend.opens).toHaveLength(opened + 1);
    expect(files.dialog).toBeDefined();
  });

  it('a failure of a dialog that is not about a server lists nothing again', async () => {
    const { backend, files } = await world();
    files.dialogFailed();

    expect(backend.opens).toHaveLength(1);
  });

  it('inline renaming that fails or is not certain lists the folder again, tells why, and keeps the field and the cursor', async () => {
    const { backend, files, left } = await world({
      ops_remote_rename: () => {
        throw new IpcFailure({ code: 'io', message: 'It was renamed, but the folder it is in could not be checked afterwards' });
      },
    });
    left.setCursor(3);
    const opened = backend.opens.length;

    files.run('renameInline');
    files.rename.value = 'c.txt';
    await files.rename.commit();

    expect(sent(backend, 'ops_remote_rename')).toHaveLength(1);
    expect(backend.opens).toHaveLength(opened + 1);
    expect(files.toast).toMatchObject({ text: 'It was renamed, but the folder it is in could not be checked afterwards', error: true });
    expect(files.rename.current).toBeDefined();
    expect(left.entryAt(left.cursor)?.name).toBe('b.txt');
  });

  it('inline renaming asks the server, then lists the folder again', async () => {
    const { backend, files, left, panes } = await world({ ops_remote_rename: () => null });
    left.setCursor(3);
    const opened = backend.opens.length;

    files.run('renameInline');
    expect(files.rename.current).toMatchObject({ path: '/srv', name: 'b.txt', dir: false, site: 1 });
    files.rename.value = 'c.txt';
    await files.rename.commit();

    expect(sent(backend, 'ops_remote_rename')).toEqual([{ site: 1, dir: '/srv', from: 'b.txt', to: 'c.txt' }]);
    expect(sent(backend, 'ops_rename')).toEqual([]);
    expect(backend.opens).toHaveLength(opened + 1);
    expect(files.rename.current).toBeUndefined();
    expect(panes.left.view).toBe(left);
  });
});
