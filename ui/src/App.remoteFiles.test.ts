import { fireEvent, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('$lib/ipc/client', () => ({ ipc: { invoke } }));
vi.mock('$lib/editor/cm', () => import('../tests/editor'));

import { SERVER_FILE_NOTICE } from '$lib/editor/editor.svelte';
import { REMOTE_NOTICE } from '$lib/ops/targets';
import { keymap } from '$lib/shell/keymap.svelte';
import { preferences } from '$lib/shell/preferences.svelte';

import { key, listbox } from '../tests/app';
import { editAnswers, type } from '../tests/editor';
import { connectedServer } from '../tests/server';
import { FakeFile, numbered, viewAnswers } from '../tests/view';
import { entry } from '../tests/panes';

const FILE = { site: 3, dir: '/home/ann', name: 'notes.txt' };
const answers = { ...viewAnswers(new FakeFile(numbered(10))), ...editAnswers({ name: 'notes.txt' }) };

/** The server `ann@work` in the left pane with the cursor on `notes.txt`. */
async function onServer(extra = {}) {
  const backend = await connectedServer(invoke, { ...answers, ...extra });
  await key(listbox('Left'), 'ArrowDown');

  return backend;
}

const cursorRow = () => document.getElementById(listbox('Left').getAttribute('aria-activedescendant') ?? '')?.textContent;

beforeEach(() => {
  invoke.mockReset();
  window.localStorage.clear();
  keymap.resetAll();
  preferences.set({ confirmTransfer: true });
});

describe('F3 on a file on a server', () => {
  it('opens the viewer on the server’s copy: by server, folder and name, never as a file on this computer', async () => {
    const backend = await onServer();

    await key(listbox('Left'), 'F3');

    expect(await screen.findByRole('dialog', { name: 'notes.txt' })).toBeInTheDocument();
    expect(backend.sent('remote_view_open')).toEqual([FILE]);
    expect(backend.sent('view_open')).toEqual([]);
    expect(await screen.findByText('line 0')).toBeInTheDocument();
    expect(screen.queryByText(REMOTE_NOTICE)).not.toBeInTheDocument();
  });

  it('on `..` opens nothing', async () => {
    const backend = await onServer();
    await key(listbox('Left'), 'ArrowUp');

    await key(listbox('Left'), 'F3');

    expect(backend.sent('remote_view_open')).toEqual([]);
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('is refused by the server in the viewer, in its words', async () => {
    const refuse = () => Promise.reject({ code: 'invalid', message: 'Not enough free space to view this file — copy it here first (F5)' });
    await onServer({ remote_view_open: refuse });

    await key(listbox('Left'), 'F3');

    expect(await screen.findByRole('alert')).toHaveTextContent('Not enough free space to view this file — copy it here first (F5)');
  });

  it('the quick view still shows nothing for it, and asks the server for nothing', async () => {
    const backend = await onServer();

    await key(listbox('Left'), 'q', { ctrlKey: true });

    expect(screen.getByRole('region', { name: 'Quick view' })).toBeInTheDocument();
    expect(backend.sent('remote_view_open')).toEqual([]);
    expect(backend.sent('view_open')).toEqual([]);
  });
});

describe('F4 on a file on a server', () => {
  it('opens it in the built-in editor, from the server, and never asks for the external one', async () => {
    const backend = await onServer();

    await key(listbox('Left'), 'F4');

    expect(await screen.findByRole('textbox', { name: 'Text of notes.txt' })).toHaveValue('one\ntwo\n');
    expect(backend.sent('remote_edit_open')).toEqual([{ ...FILE, encoding: null }]);
    expect(backend.sent('edit_external')).toEqual([]);
    expect(backend.sent('edit_open')).toEqual([]);
    expect(screen.queryByText(REMOTE_NOTICE)).not.toBeInTheDocument();
  });

  it('the dock’s Edit button and the Files menu’s built-in editor do the same', async () => {
    const backend = await onServer();

    await fireEvent.click(screen.getByRole('button', { name: 'Edit (F4)' }));
    await screen.findByRole('textbox', { name: 'Text of notes.txt' });
    await key(window, 'Escape');
    await vi.waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
    await fireEvent.click(screen.getByRole('button', { name: 'Files' }));
    await fireEvent.click(screen.getByRole('menuitem', { name: 'Edit in built-in editor' }));

    await vi.waitFor(() => expect(backend.sent('remote_edit_open')).toHaveLength(2));
    expect(backend.sent('edit_external')).toEqual([]);
  });

  it('with an external editor set up, a card says the built-in one opens it, and it opens', async () => {
    const backend = await onServer({ settings_editor: () => ({ program: 'code', args: [] }) });

    await key(listbox('Left'), 'F4');

    expect(await screen.findByText(SERVER_FILE_NOTICE)).toBeInTheDocument();
    expect(await screen.findByRole('textbox', { name: 'Text of notes.txt' })).toBeInTheDocument();
    expect(backend.sent('edit_external')).toEqual([]);
  });

  it('Shift+F4 (a new file) is still refused on a server', async () => {
    await onServer();

    await key(listbox('Left'), 'F4', { shiftKey: true });

    expect(await screen.findByText(REMOTE_NOTICE)).toBeInTheDocument();
  });

  it('a save writes to the server and lists the folder there again; the cursor stays on the file', async () => {
    const backend = await onServer();
    await key(listbox('Left'), 'F4');
    await screen.findByRole('textbox', { name: 'Text of notes.txt' });
    await type('mine');
    const before = backend.sent('remote_open').length;

    await key(window, 's', { ctrlKey: true });

    await vi.waitFor(() => expect(backend.sent('remote_edit_save')).toHaveLength(1));
    expect(backend.sent('remote_edit_save')[0]).toMatchObject({ ...FILE, text: 'mine' });
    await vi.waitFor(() => expect(backend.sent('remote_open')).toHaveLength(before + 1));
    expect(backend.sent('remote_open').at(-1)).toMatchObject({ pane: 'left', site: 3, dir: '/home/ann' });
    backend.listRemote('left', 3, 'ann@work', '/home/ann', [entry('notes.txt', 'file', { size: 4 })]);
    expect(cursorRow()).toContain('notes.txt');
    expect(backend.sent('ops_remote')).toEqual([]);
  });

  it('a save that fails lists nothing again', async () => {
    const backend = await onServer({ remote_edit_save: () => Promise.reject({ code: 'io', message: 'The folder on the server changed, so the file was not saved' }) });
    await key(listbox('Left'), 'F4');
    await screen.findByRole('textbox', { name: 'Text of notes.txt' });
    await type('mine');
    const before = backend.sent('remote_open').length;

    await key(window, 's', { ctrlKey: true });

    expect(await screen.findByRole('alert')).toHaveTextContent('The folder on the server changed');
    expect(backend.sent('remote_open')).toHaveLength(before);
  });
});
