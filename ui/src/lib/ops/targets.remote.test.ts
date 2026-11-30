import { describe, expect, it } from 'vitest';

import { PaneView } from '$lib/panes/view.svelte';

import { archiveStart, deliver, deliverRemote, entry, fakeBackend, resultsStart } from '../../../tests/panes';
import type { FileAction } from './dialogs';
import { refusal, REMOTE_NOTICE, requestFor } from './targets';

const ACTIONS: FileAction[] = [
  'copy',
  'move',
  'rename',
  'renameInline',
  'multiRename',
  'newFolder',
  'newFile',
  'trash',
  'deletePermanently',
  'symlink',
  'hardlink',
  'properties',
  'attributes',
  'checksum',
  'verifyChecksum',
  'split',
  'combine',
  'extract',
  'pack',
];

/** A pane that has listed `path` on a folder on disk. */
async function local(path = '/work') {
  const backend = fakeBackend();
  const view = new PaneView(backend.ipc, 'right');
  await deliver(backend, () => view.listing.open(path), path, [entry('a.txt')]);
  return view;
}

/** A pane that has listed `/srv` on a server. */
async function server() {
  const backend = fakeBackend();
  const view = new PaneView(backend.ipc, 'left');
  await deliverRemote(backend, view.listing, '/srv', [entry('a.txt')]);
  return view;
}

/** A pane that shows the folder `dir` of the archive `/work/a.zip`. */
async function inArchive() {
  const backend = fakeBackend();
  const view = new PaneView(backend.ipc, 'right');
  const spot = { archive: '/work/a.zip', dir: '' };
  await view.listing.openArchive(spot);
  backend.last().emit(archiveStart('/work', 1, spot));
  backend.last().emit({ kind: 'batch', offset: 0, entries: [entry('a.txt')] });
  backend.last().emit({ kind: 'done', dirs: 0, files: 1, bytes: 0, free: null });
  return view;
}

/** A pane that shows the results of a search of `/work`. */
async function inResults() {
  const backend = fakeBackend();
  const view = new PaneView(backend.ipc, 'right');
  await view.listing.openResults(3);
  backend.last().emit(resultsStart('/work', 1, 3));
  backend.last().emit({ kind: 'batch', offset: 0, entries: [entry('a.txt')] });
  backend.last().emit({ kind: 'done', dirs: 0, files: 1, bytes: 0, free: null });
  return view;
}

/** What a server pane does in its own folder: renaming, deleting for good and making folders. */
const ON_SERVER: FileAction[] = ['rename', 'renameInline', 'newFolder', 'trash', 'deletePermanently'];

/** What a server pane has apart from copying and moving, which go to the folder on this computer, and what it does itself. */
const OTHERS = ACTIONS.filter((action) => action !== 'copy' && action !== 'move' && !ON_SERVER.includes(action));

describe('refusal with a pane on a server', () => {
  it.each(OTHERS)('refuses %s from the server with the notice about servers, not the archive one', async (action) => {
    const [remote, disk] = [await server(), await local()];

    expect(refusal(action, remote, disk)).toBe(REMOTE_NOTICE);
    expect(refusal(action, remote, remote)).toBe(REMOTE_NOTICE);
  });

  it.each(ON_SERVER)('lets %s through in the folder of the server, whatever the other pane shows', async (action) => {
    const [remote, disk] = [await server(), await local()];

    expect(refusal(action, remote, disk)).toBeUndefined();
    expect(refusal(action, remote, remote)).toBeUndefined();
    expect(refusal(action, remote, await inArchive())).toBeUndefined();
    expect(refusal(action, remote, new PaneView(fakeBackend().ipc, 'right'))).toBeUndefined();
  });

  it.each(['copy', 'move'] as const)('lets %s from the server into a folder on this computer through', async (action) => {
    const [remote, disk] = [await server(), await local()];

    expect(refusal(action, remote, disk)).toBeUndefined();
  });

  it.each(['copy', 'move'] as const)('refuses %s from the server into another server pane, an archive or a folder not listed yet', async (action) => {
    const remote = await server();
    const unlisted = new PaneView(fakeBackend().ipc, 'right');

    expect(refusal(action, remote, remote)).toBe(REMOTE_NOTICE);
    expect(refusal(action, remote, await inArchive())).toBe(REMOTE_NOTICE);
    expect(refusal(action, remote, unlisted)).toBe(REMOTE_NOTICE);
  });

  it('says what works on a server, in the notice', () => {
    expect(REMOTE_NOTICE).toBe('On a server, files can only be copied, moved, renamed, deleted, viewed and edited, and folders made, for now.');
  });

  it('does not treat copying out of a server as extracting (a read-only listing would be)', async () => {
    const [remote, disk] = [await server(), await local()];

    expect(disk.listing.readonly).toBe(false);
    expect(remote.listing.readonly).toBe(true);
    remote.setCursor(1);
    expect(refusal('copy', remote, disk)).toBeUndefined();
    expect(requestFor('copy', remote, disk)?.kind).toBe('remote');
    expect(refusal('extract', remote, disk)).toBe(REMOTE_NOTICE);
  });

  it.each(['symlink', 'hardlink', 'split', 'combine', 'extract'] as const)('refuses %s into a pane on a server', async (action) => {
    const [remote, disk] = [await server(), await local()];

    expect(refusal(action, disk, remote)).toBe(REMOTE_NOTICE);
  });

  it('lets the actions that only touch the pane’s own folder through when the other pane is on a server', async () => {
    const [remote, disk] = [await server(), await local()];

    expect(refusal('trash', disk, remote)).toBeUndefined();
    expect(refusal('newFolder', disk, remote)).toBeUndefined();
    expect(refusal('copy', disk, disk)).toBeUndefined();
  });
});

describe('refusal for copying or moving into a pane on a server', () => {
  it.each(['copy', 'move'] as const)('lets %s from a listed folder on this computer through', async (action) => {
    const [remote, disk] = [await server(), await local()];

    expect(refusal(action, disk, remote)).toBeUndefined();
  });

  it.each(['copy', 'move'] as const)('refuses %s from an archive, from search results, from a folder not listed yet and from another server', async (action) => {
    const [remote, disk] = [await server(), await local()];
    const unlisted = new PaneView(fakeBackend().ipc, 'right');

    expect(refusal(action, await inArchive(), remote)).toBe(REMOTE_NOTICE);
    expect(refusal(action, unlisted, remote)).toBe(REMOTE_NOTICE);
    expect(refusal(action, remote, remote)).toBe(REMOTE_NOTICE);
    expect(refusal(action, await inResults(), remote)).toBe(REMOTE_NOTICE);
    expect(refusal(action, disk, remote)).toBeUndefined();
  });
});

describe('the request for copying or moving out of a server', () => {
  it.each([
    ['copy', false],
    ['move', true],
  ] as const)('%s names the folder on the server, the folder here and the chosen items', async (kind, move) => {
    const [remote, disk] = [await server(), await local('/work')];
    remote.setCursor(1);

    expect(requestFor(kind, remote, disk)).toEqual({
      kind: 'remote',
      move,
      from: { kind: 'remote', site: 1, dir: '/srv' },
      to: { kind: 'folder', path: '/work' },
      names: ['a.txt'],
      shown: '/work',
    });
  });

  it('is not made for the other keys, a pane that is no plain folder, or when nothing is chosen', async () => {
    const [remote, disk] = [await server(), await local()];
    remote.setCursor(1);

    expect(requestFor('extract', remote, disk)).toBeUndefined();
    expect(requestFor('mkfile', remote, disk)).toBeUndefined();
    expect(requestFor('symlink', remote, disk)).toBeUndefined();
    expect(requestFor('copy', remote, await inArchive())).toBeUndefined();

    remote.setCursor(0); // the `..` row
    expect(requestFor('copy', remote, disk)).toBeUndefined();
  });
});

describe('the request for copying or moving into a server', () => {
  it.each([
    ['copy', false],
    ['move', true],
  ] as const)('%s names the folder here, the folder on the server and the chosen items, and shows the server by its label', async (kind, move) => {
    const [remote, disk] = [await server(), await local('/work')];
    disk.setCursor(1);

    expect(requestFor(kind, disk, remote)).toEqual({
      kind: 'remote',
      move,
      from: { kind: 'folder', path: '/work' },
      to: { kind: 'remote', site: 1, dir: '/srv' },
      names: ['a.txt'],
      shown: 'me@host: /srv',
    });
  });

  it('is not made when nothing is chosen, or when the pane is an archive or search results', async () => {
    const [remote, disk] = [await server(), await local()];

    disk.setCursor(0); // the `..` row
    expect(requestFor('copy', disk, remote)).toBeUndefined();
    expect(requestFor('copy', await inArchive(), remote)).toBeUndefined();
    expect(requestFor('copy', await inResults(), remote)).toBeUndefined();
  });

  it('is not made for the keys that only look at their own folder: a new folder is still made here', async () => {
    const [remote, disk] = [await server(), await local()];
    disk.setCursor(1);

    expect(requestFor('mkdir', disk, remote)).toEqual({ kind: 'mkdir', path: '/work' });
  });
});

describe('the request for renaming or making a folder on a server', () => {
  it('a rename names the server, its folder and the item under the cursor, and whether it is a folder', async () => {
    const backend = fakeBackend();
    const remote = new PaneView(backend.ipc, 'left');
    await deliverRemote(backend, remote.listing, '/srv', [entry('docs', 'dir'), entry('a.txt')], 4);
    const disk = await local();

    remote.setCursor(1);
    expect(requestFor('rename', remote, disk)).toEqual({ kind: 'rename', path: '/srv', name: 'docs', dir: true, site: 4 });
    remote.setCursor(2);
    expect(requestFor('rename', remote, disk)).toEqual({ kind: 'rename', path: '/srv', name: 'a.txt', dir: false, site: 4 });
  });

  it('a rename is not made for the `..` row', async () => {
    const [remote, disk] = [await server(), await local()];

    remote.setCursor(0);

    expect(requestFor('rename', remote, disk)).toBeUndefined();
  });

  it('a new folder is made in the folder of the server, whatever the other pane shows', async () => {
    const [remote, disk] = [await server(), await local()];

    expect(requestFor('mkdir', remote, disk)).toEqual({ kind: 'mkdir', path: '/srv', site: 1 });
    expect(requestFor('mkdir', remote, remote)).toEqual({ kind: 'mkdir', path: '/srv', site: 1 });
  });

  it('a rename and a new folder on this computer have no server', async () => {
    const disk = await local('/work');
    disk.setCursor(1);

    expect(requestFor('rename', disk, disk)).toEqual({ kind: 'rename', path: '/work', name: 'a.txt', dir: false });
    expect(requestFor('mkdir', disk, disk)).toEqual({ kind: 'mkdir', path: '/work' });
  });
});
