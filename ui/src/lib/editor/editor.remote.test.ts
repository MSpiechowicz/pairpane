import { fireEvent, screen, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';

vi.mock('$lib/editor/cm', () => import('../../../tests/editor'));

import type { Answers } from '../../../tests/app';
import { startEditor, type, typed } from '../../../tests/editor';
import { SERVER_FILE_NOTICE } from './editor.svelte';

const SERVER_FILE = { path: '/srv', name: 'notes.txt', site: 7 };
const FILE_ARGS = { site: 7, dir: '/srv', name: 'notes.txt' };
const toolbarSave = () => within(screen.getByRole('toolbar', { name: 'Editor' })).getByRole('button', { name: 'Save' });
const conflict = async () => within(await screen.findByRole('dialog', { name: /^The file (changed|was removed)/ }));
const EXTERNAL = { settings_editor: () => ({ program: 'code', args: [] }) };

/** A server file opened (`builtin` skips the external editor, as the Files menu's item does) and waited for. */
async function opened(answers: Answers = {}, builtin = false) {
  const world = startEditor(answers, {}, SERVER_FILE);
  await world.editor.open(SERVER_FILE, { builtin });
  await screen.findByRole('textbox', { name: 'Text of notes.txt' });

  return world;
}

describe('a file on a server in the editor', () => {
  it('opens through the server’s commands, by server, folder and name, and never touches the one for this computer', async () => {
    const { sent } = await opened();

    expect(typed()).toHaveValue('one\ntwo\n');
    expect(sent('remote_edit_open')).toEqual([{ ...FILE_ARGS, encoding: null }]);
    expect(sent('edit_open')).toEqual([]);
    expect(sent('edit_external')).toEqual([]);
  });

  it('is never handed to the external editor; with none set up there is no card either', async () => {
    const { sent, say } = await opened();

    expect(sent('edit_external')).toEqual([]);
    expect(say).not.toHaveBeenCalled();
  });

  it('with an external editor set up, a card says the built-in editor opens it, and it does', async () => {
    const { sent, say } = await opened(EXTERNAL);

    expect(say).toHaveBeenCalledExactlyOnceWith(SERVER_FILE_NOTICE, false);
    expect(sent('edit_external')).toEqual([]);
    expect(typed()).toBeInTheDocument();
  });

  it('asked for the built-in editor (the Files menu), it says nothing about the external one', async () => {
    const { sent, say } = await opened(EXTERNAL, true);

    expect(say).not.toHaveBeenCalled();
    expect(sent('settings_editor')).toEqual([]);
    expect(sent('edit_external')).toEqual([]);
  });

  it('a server that cannot be asked for the external editor opens it in the built-in one all the same', async () => {
    await opened({ settings_editor: () => Promise.reject({ code: 'io', message: 'no settings' }) });

    expect(typed()).toBeInTheDocument();
  });

  it('a file too large to edit is shown in the viewer, as the file on that server', async () => {
    const world = startEditor({ remote_edit_open: () => ({ kind: 'tooLarge', size: 9 * 1024 * 1024 }) }, {}, SERVER_FILE);

    await world.editor.open(SERVER_FILE, { builtin: true });

    expect(world.view).toHaveBeenCalledWith(SERVER_FILE, expect.stringContaining('too large to edit'));
    expect(world.editor.session).toBeUndefined();
  });

  it('a file that is no text is refused in a card', async () => {
    const world = startEditor({ remote_edit_open: () => ({ kind: 'binary' }) }, {}, SERVER_FILE);

    await world.editor.open(SERVER_FILE, { builtin: true });

    expect(world.say).toHaveBeenCalledWith('notes.txt is not a text file; F3 views it.', true);
  });

  it('a changed encoding reads it again from the server', async () => {
    const { sent } = await opened();

    await fireEvent.change(screen.getByRole('combobox', { name: 'Encoding' }), { target: { value: 'windows-1250' } });

    await vi.waitFor(() => expect(sent('remote_edit_open')).toEqual([{ ...FILE_ARGS, encoding: null }, { ...FILE_ARGS, encoding: 'windows-1250' }]));
    expect(sent('edit_open')).toEqual([]);
  });
});

describe('saving a file on a server', () => {
  it('writes through the server’s command with the revision it was read at, then tells the hook which folder', async () => {
    const { sent, saved } = await opened();
    await type('mine');

    await fireEvent.click(toolbarSave());

    await vi.waitFor(() => expect(saved).toHaveBeenCalledExactlyOnceWith({ site: 7, dir: '/srv' }));
    expect(sent('remote_edit_save')).toEqual([
      { ...FILE_ARGS, text: 'mine', options: { encoding: 'UTF-8', bom: false, lineEnding: 'lf', revision: 'r1', force: false } },
    ]);
    expect(sent('edit_save')).toEqual([]);
    expect(screen.queryByRole('img', { name: 'Unsaved changes' })).not.toBeInTheDocument();
  });

  it('shows the note that comes with the save, and takes the next revision', async () => {
    const answers = { remote_edit_save: () => ({ kind: 'saved', size: 4, revision: 'server-4-9', note: 'It keeps the permission to be read by its owner' }) };
    const { options } = await opened(answers);
    await type('mine');

    await fireEvent.click(toolbarSave());

    expect(await screen.findByRole('status')).toHaveTextContent('It keeps the permission to be read by its owner');
    await type('mine again');
    await fireEvent.click(toolbarSave());
    await vi.waitFor(() => expect(options()).toHaveLength(2));
    expect(options()[1].revision).toBe('server-4-9');
  });

  it('a save that is refused tells nobody the folder changed, and the text stays changed', async () => {
    const { saved } = await opened({ remote_edit_save: () => Promise.reject({ code: 'io', message: 'The folder on the server changed, so the file was not saved' }) });
    await type('mine');

    await fireEvent.click(toolbarSave());

    expect(await screen.findByRole('alert')).toHaveTextContent('The folder on the server changed, so the file was not saved');
    expect(saved).not.toHaveBeenCalled();
    expect(screen.getByRole('img', { name: 'Unsaved changes' })).toBeInTheDocument();
  });

  it('a file that changed on the server asks about the server; Overwrite saves again with force and tells the hook once', async () => {
    const changed = (args: { options: { force: boolean } }) =>
      args.options.force ? { kind: 'saved', size: 9, revision: 'later' } : { kind: 'changed', gone: false };
    const { options, saved } = await opened({ remote_edit_save: changed });
    await type('mine');

    await fireEvent.click(toolbarSave());
    const dialog = await conflict();
    expect(screen.getByRole('dialog', { name: 'The file changed on the server' })).toBeInTheDocument();
    expect(saved).not.toHaveBeenCalled();
    await fireEvent.click(dialog.getByRole('button', { name: 'Overwrite' }));

    await vi.waitFor(() => expect(saved).toHaveBeenCalledExactlyOnceWith({ site: 7, dir: '/srv' }));
    expect(options().map((option) => option.force)).toEqual([false, true]);
  });

  it('Reload after a change reads the file from the server and saves nothing', async () => {
    const { sent, saved } = await opened({ remote_edit_save: () => ({ kind: 'changed', gone: false }) });
    await type('mine');
    await fireEvent.click(toolbarSave());

    await fireEvent.click((await conflict()).getByRole('button', { name: 'Reload' }));

    await vi.waitFor(() => expect(sent('remote_edit_open')).toHaveLength(2));
    expect(saved).not.toHaveBeenCalled();
    expect(sent('edit_open')).toEqual([]);
  });

  it('a file that is gone from the server is offered Save anyway, which forces', async () => {
    const gone = (args: { options: { force: boolean } }) =>
      args.options.force ? { kind: 'saved', size: 9, revision: 'later' } : { kind: 'changed', gone: true };
    const { options, saved } = await opened({ remote_edit_save: gone });
    await type('mine');
    await fireEvent.click(toolbarSave());

    expect(await screen.findByRole('dialog', { name: 'The file was removed' })).toBeInTheDocument();
    await fireEvent.click((await conflict()).getByRole('button', { name: 'Save anyway' }));

    await vi.waitFor(() => expect(saved).toHaveBeenCalledTimes(1));
    expect(options().map((option) => option.force)).toEqual([false, true]);
  });

  it('a file on this computer saves the way it did, and tells no hook', async () => {
    const world = startEditor();
    await world.editor.open({ path: '/dir', name: 'notes.txt' }, { builtin: true });
    await screen.findByRole('textbox', { name: 'Text of notes.txt' });
    await type('mine');

    await fireEvent.click(toolbarSave());

    await vi.waitFor(() => expect(world.sent('edit_save')).toHaveLength(1));
    expect(world.sent('remote_edit_save')).toEqual([]);
    expect(world.saved).not.toHaveBeenCalled();
  });
});
