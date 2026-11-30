import { fireEvent, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('$lib/ipc/client', () => ({ ipc: { invoke } }));

import { REMOTE_NOTICE } from '$lib/ops/targets';
import { keymap } from '$lib/shell/keymap.svelte';
import { preferences } from '$lib/shell/preferences.svelte';

import { appShown, key, listbox, pane } from '../tests/app';
import { job } from '../tests/ops';
import { entry } from '../tests/panes';

const field = () => screen.getByRole('combobox', { name: 'Command, folder or name' });

/** Runs a command of the palette by its name. */
async function command(text: string) {
  await key(listbox('Left'), 'k', { ctrlKey: true });
  await fireEvent.input(field(), { target: { value: text } });
  await fireEvent.keyDown(field(), { key: 'Enter' });
  await tick();
}

const answers = {
  remote_hosts: () => [{ alias: 'work', hostName: null, user: null, port: null }],
  remote_connect: ({ secret }: { secret: string | null }) =>
    secret === null
      ? { kind: 'secretNeeded', reason: null, secret: 'password', wrong: false }
      : { kind: 'connected', site: 3, label: 'ann@work', home: '/home/ann' },
  ops_remote_mkdir: () => 'a',
};

beforeEach(() => {
  invoke.mockReset();
  window.localStorage.clear();
  keymap.resetAll();
  preferences.set({ confirmTransfer: true });
});

/** Answers the Connect dialog (open) for `work` and its password question. */
async function connectToWork() {
  await fireEvent.input(await screen.findByLabelText('Host'), { target: { value: 'work' } });
  await fireEvent.click(screen.getByRole('button', { name: 'Connect' }));
  const password = await screen.findByLabelText('Password');
  await fireEvent.input(password, { target: { value: 'pw' } });
  await fireEvent.keyDown(password, { key: 'Enter' });
}

/** The left pane lists `/home/ann` (`notes.txt`) on the server `ann@work` (site 3); the right one is `/right` on this computer. */
async function connected() {
  const backend = await appShown(invoke, answers as never);
  await command('connect to sftp');
  await connectToWork();
  await vi.waitFor(() => expect(backend.sent('remote_open')).toHaveLength(1));
  backend.listRemote('left', 3, 'ann@work', '/home/ann', [entry('notes.txt')]);
  await tick();
  return backend;
}

const openDrives = () => fireEvent.click(within(pane('Left pane')).getByRole('button', { name: 'Drives' }));

describe('connecting to a server', () => {
  it('the palette’s entry asks for the server, then the password, and lists the home folder in the active pane', async () => {
    const backend = await appShown(invoke, answers as never);

    await command('connect to sftp');
    await connectToWork();

    await vi.waitFor(() => expect(backend.sent('remote_open')).toHaveLength(1));
    expect(backend.sent('remote_open')[0]).toMatchObject({ pane: 'left', site: 3, dir: '/home/ann', child: null });
    expect(backend.sent('remote_connect')).toEqual([
      { target: { host: 'work', port: null, user: null, keyFile: null }, secret: null, kind: null },
      { target: { host: 'work', port: null, user: null, keyFile: null }, secret: 'pw', kind: 'password' },
    ]);
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('the Drives menu has the entry too', async () => {
    await appShown(invoke, answers as never);

    await openDrives();
    await fireEvent.click(await screen.findByRole('button', { name: 'Connect to SFTP server…' }));

    expect(await screen.findByRole('dialog', { name: 'Connect to SFTP server' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Disconnect/ })).not.toBeInTheDocument();
  });
});

describe('a pane on a server', () => {
  it('refuses the keys that are not offered on a server with a card and no dialog', async () => {
    await connected();

    await key(listbox('Left'), 'F4', { shiftKey: true });

    expect(await screen.findByText(REMOTE_NOTICE)).toBeInTheDocument();
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('F5 asks to copy the item under the cursor to the folder of the other pane, which it cannot change; Enter queues the job', async () => {
    const backend = await connected();
    await key(listbox('Left'), 'ArrowDown');

    await key(listbox('Left'), 'F5');

    const field = screen.getByRole('textbox', { name: 'Target folder' });
    expect(screen.getByRole('dialog', { name: 'Copy “notes.txt” to' })).toBeInTheDocument();
    expect(field).toHaveValue('/right');
    await key(field, 'Enter');

    await vi.waitFor(() => expect(backend.sent('ops_remote')).toHaveLength(1));
    expect(backend.sent('ops_remote')[0]).toEqual({
      kind: 'copy',
      from: { kind: 'remote', site: 3, dir: '/home/ann' },
      to: { kind: 'folder', path: '/right' },
      names: ['notes.txt'],
      verify: false,
    });
    expect(backend.sent('ops_start')).toEqual([]);
    expect(screen.queryByText(REMOTE_NOTICE)).not.toBeInTheDocument();
  });

  it('F6 moves, and starting the job clears the selection', async () => {
    const backend = await connected();
    await key(listbox('Left'), 'Insert');
    await key(listbox('Left'), 'Insert');

    await key(listbox('Left'), 'F6');
    expect(screen.getByRole('dialog', { name: /^Move/ })).toBeInTheDocument();
    await key(screen.getByRole('textbox', { name: 'Target folder' }), 'Enter');

    await vi.waitFor(() => expect(backend.sent('ops_remote')).toHaveLength(1));
    expect(backend.sent('ops_remote')[0]).toMatchObject({ kind: 'move', names: ['notes.txt'] });
    await vi.waitFor(() => expect(within(pane('Left pane')).queryByText(/^Selected:/)).not.toBeInTheDocument());
  });

  it('goes straight to the folder of the other pane while the setting for the question is off', async () => {
    const backend = await connected();
    preferences.set({ confirmTransfer: false });
    await key(listbox('Left'), 'ArrowDown');

    await key(listbox('Left'), 'F5');

    await vi.waitFor(() => expect(backend.sent('ops_remote')).toHaveLength(1));
    expect(backend.sent('ops_remote')[0]).toMatchObject({ kind: 'copy', to: { kind: 'folder', path: '/right' }, verify: false });
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('F5 from the folder on this computer asks to copy to the folder on the server, which it cannot change; Enter queues the upload', async () => {
    const backend = await connected();
    await key(document.body, 'Tab');
    await key(listbox('Right'), 'ArrowDown');

    await key(listbox('Right'), 'F5');

    const field = screen.getByRole('textbox', { name: 'Target folder' });
    expect(screen.getByRole('dialog', { name: 'Copy “c.md” to' })).toBeInTheDocument();
    expect(field).toHaveValue('ann@work: /home/ann');
    await key(field, 'Enter');

    await vi.waitFor(() => expect(backend.sent('ops_remote')).toHaveLength(1));
    expect(backend.sent('ops_remote')[0]).toEqual({
      kind: 'copy',
      from: { kind: 'folder', path: '/right' },
      to: { kind: 'remote', site: 3, dir: '/home/ann' },
      names: ['c.md'],
      verify: false,
    });
    expect(backend.sent('ops_start')).toEqual([]);
    expect(screen.queryByText(REMOTE_NOTICE)).not.toBeInTheDocument();
  });

  it('F6 from the folder on this computer moves, and starting the job clears the selection', async () => {
    const backend = await connected();
    await key(document.body, 'Tab');
    await key(listbox('Right'), 'Insert');
    await key(listbox('Right'), 'Insert');

    await key(listbox('Right'), 'F6');
    expect(screen.getByRole('dialog', { name: /^Move/ })).toBeInTheDocument();
    await key(screen.getByRole('textbox', { name: 'Target folder' }), 'Enter');

    await vi.waitFor(() => expect(backend.sent('ops_remote')).toHaveLength(1));
    expect(backend.sent('ops_remote')[0]).toMatchObject({ kind: 'move', from: { kind: 'folder', path: '/right' }, names: ['c.md'] });
    await vi.waitFor(() => expect(within(pane('Right pane')).queryByText(/^Selected:/)).not.toBeInTheDocument());
  });

  it('refuses F3 with the same card and opens no viewer', async () => {
    const backend = await connected();

    await key(listbox('Left'), 'F3');

    expect(await screen.findByText(REMOTE_NOTICE)).toBeInTheDocument();
    expect(backend.sent('view_open')).toEqual([]);
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('is left by Disconnect, in the Drives menu, back to the folder it was in', async () => {
    const backend = await connected();

    await openDrives();
    await fireEvent.click(await screen.findByRole('button', { name: 'Disconnect from ann@work' }));

    await vi.waitFor(() => expect(backend.sent('remote_disconnect')).toEqual([{ site: 3 }]));
    await vi.waitFor(() => expect(backend.sent('pane_open').at(-1)).toMatchObject({ pane: 'left', path: '/left' }));
  });

  it('is left by the palette’s Disconnect too', async () => {
    const backend = await connected();

    await command('disconnect');

    await vi.waitFor(() => expect(backend.sent('remote_disconnect')).toEqual([{ site: 3 }]));
  });
});

describe('changing a folder on a server', () => {
  it('F7 asks for the folder names, makes them on the server, and lists the folder again', async () => {
    const backend = await connected();

    await key(listbox('Left'), 'F7');
    expect(screen.getByRole('dialog', { name: 'New folder' })).toBeInTheDocument();
    const field = screen.getByRole('textbox', { name: 'Folder name' });
    await fireEvent.input(field, { target: { value: 'a/b' } });
    await key(field, 'Enter');

    await vi.waitFor(() => expect(backend.sent('ops_remote_mkdir')).toEqual([{ site: 3, dir: '/home/ann', name: 'a/b' }]));
    expect(backend.sent('ops_mkdir')).toEqual([]);
    await vi.waitFor(() => expect(backend.sent('remote_open')).toHaveLength(2));
    expect(screen.queryByText(REMOTE_NOTICE)).not.toBeInTheDocument();
  });

  it('F2 renames in the row on the server, and lists the folder again', async () => {
    const backend = await connected();
    await key(listbox('Left'), 'ArrowDown');

    await key(listbox('Left'), 'F2');
    const field = screen.getByRole('textbox', { name: 'New name' });
    await fireEvent.input(field, { target: { value: 'todo.txt' } });
    await key(field, 'Enter');

    await vi.waitFor(() => expect(backend.sent('ops_remote_rename')).toEqual([{ site: 3, dir: '/home/ann', from: 'notes.txt', to: 'todo.txt' }]));
    expect(backend.sent('ops_rename')).toEqual([]);
    await vi.waitFor(() => expect(backend.sent('remote_open')).toHaveLength(2));
  });

  it('Shift+F6 renames in a dialog on the server', async () => {
    const backend = await connected();
    await key(listbox('Left'), 'ArrowDown');

    await key(listbox('Left'), 'F6', { shiftKey: true });
    const field = screen.getByRole('textbox', { name: 'New name' });
    await fireEvent.input(field, { target: { value: 'todo.txt' } });
    await key(field, 'Enter');

    await vi.waitFor(() => expect(backend.sent('ops_remote_rename')).toHaveLength(1));
    expect(backend.sent('ops_rename')).toEqual([]);
  });

  it.each([
    ['F8', {}],
    ['Delete', {}],
    ['F8', { shiftKey: true }],
    ['Delete', { shiftKey: true }],
  ])('%s %o asks to delete for good, whatever the Trash setting says, and Delete queues a job', async (name, init) => {
    preferences.set({ confirmTrash: false });
    const backend = await connected();
    await key(listbox('Left'), 'ArrowDown');

    await key(listbox('Left'), name, init);

    expect(screen.getByRole('dialog', { name: 'Delete “notes.txt” permanently?' })).toBeInTheDocument();
    expect(screen.getByText('Files on a server cannot be moved to the Trash. This cannot be undone.')).toBeInTheDocument();
    expect(backend.sent('ops_trash')).toEqual([]);
    await fireEvent.click(screen.getByRole('button', { name: 'Delete' }));

    await vi.waitFor(() => expect(backend.sent('ops_remote_delete')).toEqual([{ site: 3, dir: '/home/ann', names: ['notes.txt'] }]));
    expect(backend.sent('ops_delete')).toEqual([]);
    await vi.waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
  });

  it('Cancel in the delete question deletes nothing', async () => {
    const backend = await connected();
    await key(listbox('Left'), 'ArrowDown');

    await key(listbox('Left'), 'F8');
    await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

    expect(backend.sent('ops_remote_delete')).toEqual([]);
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });
});

describe('a transfer that used a server ends', () => {
  const ended = { kind: 'ended' as const, id: 1, outcome: { kind: 'done' as const }, skipped: 0, errors: [], moreErrors: 0 };

  it('lists the pane on that folder again, but not a folder on this computer', async () => {
    const backend = await connected();
    const opened = backend.sent('pane_open').length;

    backend.ops({ kind: 'added', job: job(1, { kind: 'move', remote: { site: 3, dir: '/home/ann' } }) }, ended);

    await vi.waitFor(() => expect(backend.sent('remote_open')).toHaveLength(2));
    expect(backend.sent('remote_open')[1]).toMatchObject({ pane: 'left', site: 3, dir: '/home/ann', child: null });
    expect(backend.sent('pane_open')).toHaveLength(opened);
  });

  it('a delete job lists the folder again', async () => {
    const backend = await connected();

    backend.ops({ kind: 'added', job: job(1, { kind: 'delete', to: '', remote: { site: 3, dir: '/home/ann' } }) }, ended);

    await vi.waitFor(() => expect(backend.sent('remote_open')).toHaveLength(2));
  });

  it('leaves a pane on another folder or another server, and a job with no server, alone', async () => {
    const backend = await connected();

    backend.ops(
      { kind: 'added', job: job(1, { kind: 'move', remote: { site: 3, dir: '/home/bob' } }) },
      { kind: 'added', job: job(2, { remote: { site: 4, dir: '/home/ann' } }) },
      { kind: 'added', job: job(3) },
      ended,
      { ...ended, id: 2 },
      { ...ended, id: 3 },
    );
    await tick();

    expect(backend.sent('remote_open')).toHaveLength(1);
  });
});
