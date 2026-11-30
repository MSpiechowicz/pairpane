import { describe, expect, it } from 'vitest';

import { opsBackend } from '../../../tests/ops';
import { perform, specOf } from './dialogs';
import type { OpRequest } from './targets';

const request = (move: boolean, names = ['a.txt']): Extract<OpRequest, { kind: 'remote' }> => ({
  kind: 'remote',
  move,
  from: { kind: 'remote', site: 3, dir: '/srv/in' },
  to: { kind: 'folder', path: '/work' },
  names,
  shown: '/work',
});

describe('the dialog for copying or moving out of a server', () => {
  it('names the verb and the items, shows the folder here, cannot change it and offers verifying', () => {
    expect(specOf(request(false))).toMatchObject({ title: 'Copy “a.txt” to', confirm: 'Copy', initial: '/work', fixed: true, verify: true });
    expect(specOf(request(true, ['a', 'b']))).toMatchObject({ title: 'Move 2 items to', confirm: 'Move', initial: '/work', fixed: true });
  });
});

const upload = (move: boolean, names = ['a.txt']): Extract<OpRequest, { kind: 'remote' }> => ({
  kind: 'remote',
  move,
  from: { kind: 'folder', path: '/work' },
  to: { kind: 'remote', site: 3, dir: '/srv/in' },
  names,
  shown: 'ann@work: /srv/in',
});

describe('the dialog for copying or moving to a server', () => {
  it('names the verb and the items, shows the server and its folder, cannot change it and offers verifying', () => {
    expect(specOf(upload(false))).toMatchObject({
      title: 'Copy “a.txt” to',
      confirm: 'Copy',
      initial: 'ann@work: /srv/in',
      fixed: true,
      verify: true,
    });
    expect(specOf(upload(true, ['a', 'b']))).toMatchObject({ title: 'Move 2 items to', confirm: 'Move', initial: 'ann@work: /srv/in', fixed: true });
  });
});

describe('performing a transfer to a server', () => {
  it('asks ops_remote for one job with the folder here, the folder on the server, the names and the verify choice', async () => {
    const backend = opsBackend({ ops_remote: () => 7 });

    const done = await perform(backend.ipc, upload(true, ['a.txt', 'sub']), 'ann@work: /srv/in', true);

    expect(backend.calls('ops_remote')).toEqual([
      {
        kind: 'move',
        from: { kind: 'folder', path: '/work' },
        to: { kind: 'remote', site: 3, dir: '/srv/in' },
        names: ['a.txt', 'sub'],
        verify: true,
      },
    ]);
    expect(backend.calls('ops_start')).toEqual([]);
    expect(done).toEqual({ name: 'ann@work: /srv/in' });
  });
});

describe('the dialogs for renaming and making folders on a server', () => {
  const rename: OpRequest = { kind: 'rename', path: '/srv/in', name: 'a.txt', dir: false, site: 3 };
  const mkdir: OpRequest = { kind: 'mkdir', path: '/srv/in', site: 3 };

  it('look like the ones for this computer: the name starts as it is, a folder asks for names with `/` between them', () => {
    expect(specOf(rename)).toMatchObject({ title: 'Rename', initial: 'a.txt', stem: 1 });
    expect(specOf(mkdir)).toMatchObject({ title: 'New folder', initial: '', hint: 'Put / between names to make folders inside folders.' });
  });

  it('a rename asks ops_remote_rename for the server, its folder, the old and the new name; ops_rename is not asked', async () => {
    const backend = opsBackend();

    const done = await perform(backend.ipc, rename, 'b.txt', false);

    expect(backend.calls('ops_remote_rename')).toEqual([{ site: 3, dir: '/srv/in', from: 'a.txt', to: 'b.txt' }]);
    expect(backend.calls('ops_rename')).toEqual([]);
    expect(done).toEqual({ name: 'b.txt' });
  });

  it('a new folder asks ops_remote_mkdir, and the cursor goes to the first folder it made', async () => {
    const backend = opsBackend({ ops_remote_mkdir: () => 'a' });

    const done = await perform(backend.ipc, mkdir, 'a/b/c', false);

    expect(backend.calls('ops_remote_mkdir')).toEqual([{ site: 3, dir: '/srv/in', name: 'a/b/c' }]);
    expect(backend.calls('ops_mkdir')).toEqual([]);
    expect(done).toEqual({ name: 'a' });
  });

  it('this computer is still asked for a rename and a folder with no server', async () => {
    const backend = opsBackend({ ops_mkdir: () => 'x' });

    await perform(backend.ipc, { kind: 'rename', path: '/work', name: 'a', dir: false }, 'b', false);
    await perform(backend.ipc, { kind: 'mkdir', path: '/work' }, 'x', false);

    expect(backend.calls('ops_rename')).toEqual([{ path: '/work', from: 'a', to: 'b' }]);
    expect(backend.calls('ops_mkdir')).toEqual([{ path: '/work', name: 'x' }]);
    expect(backend.calls('ops_remote_rename')).toEqual([]);
  });

  it('lets a refusal of the server reject, for the dialog to show', async () => {
    const backend = opsBackend({
      ops_remote_rename: () => {
        throw new Error('An item with that name already exists.');
      },
    });

    await expect(perform(backend.ipc, rename, 'b.txt', false)).rejects.toThrow('An item with that name already exists.');
  });
});

describe('performing a transfer out of a server', () => {
  it.each([
    [false, 'copy'],
    [true, 'move'],
  ] as const)('%s asks ops_remote for one %s job with the two places, the names and the verify choice', async (move, kind) => {
    const backend = opsBackend({ ops_remote: () => 7 });

    const done = await perform(backend.ipc, request(move, ['a.txt', 'sub']), '/work', true);

    expect(backend.calls('ops_remote')).toEqual([
      {
        kind,
        from: { kind: 'remote', site: 3, dir: '/srv/in' },
        to: { kind: 'folder', path: '/work' },
        names: ['a.txt', 'sub'],
        verify: true,
      },
    ]);
    expect(backend.calls('ops_start')).toEqual([]);
    expect(done).toEqual({ name: '/work' });
  });

  it('lets a refusal of the backend reject, for the dialog to show', async () => {
    const backend = opsBackend({
      ops_remote: () => {
        throw new Error('no');
      },
    });

    await expect(perform(backend.ipc, request(false), '/work', false)).rejects.toThrow('no');
  });
});
