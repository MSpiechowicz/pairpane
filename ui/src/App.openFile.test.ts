import { fireEvent, screen, within } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('$lib/ipc/client', () => ({ ipc: { invoke } }));
vi.mock('$lib/editor/cm', () => import('../tests/editor'));

import { ELSEWHERE_NOTICE, NO_PROGRAM_NOTICE, PROGRAM_NOTICE } from '$lib/panes/openFile';
import { keymap } from '$lib/shell/keymap.svelte';

import { type Answers, appShown, key, listbox, pane, withArchiveOnRight } from '../tests/app';
import { editAnswers } from '../tests/editor';
import { connectedServer } from '../tests/server';

const shown = (answers: Answers = {}) => appShown(invoke, editAnswers({}, answers));
const refuse = (code: string, message: string) => () => Promise.reject({ code, message });

beforeEach(() => {
  invoke.mockReset();
  window.localStorage.clear();
  keymap.resetAll();
});

describe('Enter on a file', () => {
  it('hands the file to its program: the real folder and the name', async () => {
    const backend = await shown({ file_open: () => 'opened' });

    await key(listbox('Left'), 'Enter');

    await vi.waitFor(() => expect(backend.sent('file_open')).toEqual([{ path: '/left', name: 'a.pdf' }]));
    expect(screen.queryByText(PROGRAM_NOTICE)).not.toBeInTheDocument();
    expect(backend.sent('edit_open')).toEqual([]);
  });

  it('a double click does the same', async () => {
    const backend = await shown({ file_open: () => 'opened' });

    await fireEvent.dblClick(within(pane('Left pane')).getByRole('option', { name: /^b/ }));

    await vi.waitFor(() => expect(backend.sent('file_open')).toEqual([{ path: '/left', name: 'b.txt' }]));
  });

  it('a program is not run: a notice says F3 and F4 are for it, and it is not an error', async () => {
    await shown({ file_open: () => 'runnable' });

    await key(listbox('Left'), 'Enter');

    const notice = await screen.findByText(PROGRAM_NOTICE);
    expect(notice.closest('.toast')).not.toHaveClass('error');
  });

  it('a type with no rule opens the Open with… dialog for the file, not a notice', async () => {
    await shown({ file_open: () => 'noProgram', file_open_with_list: () => [] });

    await key(listbox('Left'), 'Enter');

    expect(await screen.findByRole('dialog', { name: 'Open with…' })).toBeInTheDocument();
    expect(screen.queryByText(NO_PROGRAM_NOTICE)).not.toBeInTheDocument();
  });

  it('a refusal of the backend is shown as an error', async () => {
    await shown({ file_open: refuse('process', 'no program is set up for this file') });

    await key(listbox('Left'), 'Enter');

    const notice = await screen.findByText('no program is set up for this file');
    expect(notice.closest('.toast')).toHaveClass('error');
  });

  it('on a folder opens the folder, and sends nothing to a program', async () => {
    const backend = await shown({ file_open: () => 'opened' });
    await key(listbox('Left'), 'ArrowDown');
    await key(listbox('Left'), 'ArrowDown'); // `sub`

    await key(listbox('Left'), 'Enter');

    await vi.waitFor(() => expect(backend.sent('pane_open').at(-1)).toMatchObject({ path: '/left', child: 'sub' }));
    expect(backend.sent('file_open')).toEqual([]);
  });

  it('on an archive opens it in the pane, and sends nothing to a program', async () => {
    const backend = await withArchiveOnRight(invoke, 'd.tar.gz', { file_open: () => 'opened' });

    expect(backend.sent('archive_open')).toHaveLength(1);
    expect(backend.sent('file_open')).toEqual([]);
  });

  it('inside an archive says where files are opened, and sends nothing', async () => {
    const backend = await withArchiveOnRight(invoke, 'd.tar.gz', { file_open: () => 'opened' });
    await key(document.body, 'Tab');
    await key(listbox('Right'), 'ArrowDown');
    await key(listbox('Right'), 'ArrowDown'); // readme.txt

    await key(listbox('Right'), 'Enter');

    expect(await screen.findByText(ELSEWHERE_NOTICE)).toBeInTheDocument();
    expect(backend.sent('file_open')).toEqual([]);
  });

  it('on a server says where files are opened, and sends nothing', async () => {
    const backend = await connectedServer(invoke, { file_open: () => 'opened' });
    await key(listbox('Left'), 'ArrowDown');

    await key(listbox('Left'), 'Enter');

    expect(await screen.findByText(ELSEWHERE_NOTICE)).toBeInTheDocument();
    expect(backend.sent('file_open')).toEqual([]);
  });
});

describe('Shift+Enter', () => {
  it('edits the file like F4', async () => {
    const backend = await shown({ file_open: () => 'opened' });

    await key(listbox('Left'), 'Enter', { shiftKey: true });

    expect(await screen.findByRole('textbox', { name: 'Text of a.pdf' })).toBeInTheDocument();
    expect(backend.sent('edit_external')).toEqual([{ path: '/left', name: 'a.pdf' }]);
    expect(backend.sent('file_open')).toEqual([]);
  });

  it('still opens a folder', async () => {
    const backend = await shown();
    await key(listbox('Left'), 'ArrowDown');
    await key(listbox('Left'), 'ArrowDown'); // `sub`

    await key(listbox('Left'), 'Enter', { shiftKey: true });

    await vi.waitFor(() => expect(backend.sent('pane_open').at(-1)).toMatchObject({ path: '/left', child: 'sub' }));
    expect(backend.sent('edit_external')).toEqual([]);
  });
});
