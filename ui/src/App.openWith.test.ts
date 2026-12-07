import { fireEvent, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('$lib/ipc/client', () => ({ ipc: { invoke } }));
vi.mock('$lib/editor/cm', () => import('../tests/editor'));

import type { OpenChoice } from '$lib/ipc/bindings/OpenChoice';
import { FORGOTTEN_NOTICE } from '$lib/ops/tools.svelte';
import { ELSEWHERE_NOTICE, NO_PROGRAM_NOTICE, PROGRAM_NOTICE } from '$lib/panes/openFile';
import { keymap } from '$lib/shell/keymap.svelte';

import { type Answers, appShown, key, listbox, withArchiveOnRight } from '../tests/app';
import { editAnswers } from '../tests/editor';
import { entry } from '../tests/panes';

const app = (name: string, args: string[] = []): OpenChoice => ({ id: name, name, program: name.toLowerCase(), args, source: 'app', default: false });
const VIEWER = { ...app('Viewer'), default: true };
const CHOICES = [VIEWER, app('Editor'), { ...app('Sketch'), source: 'rule' as const, program: '/opt/sketch', args: ['--new', '{file}'] }];

const shown = (answers: Answers = {}) => appShown(invoke, editAnswers({}, { file_open_with_list: () => CHOICES, file_open_with: () => 'opened', ...answers }));
const dialog = () => screen.findByRole('dialog', { name: 'Open with…' });
const open = () => screen.getByRole('button', { name: 'Open' });
const always = () => screen.getByRole('checkbox', { name: /^Always open/ });
const refuse = (message: string) => () => Promise.reject({ code: 'process', message });

beforeEach(() => {
  invoke.mockReset();
  window.localStorage.clear();
  keymap.resetAll();
});

describe('Open with…', () => {
  it('Ctrl+Enter lists the programs of the file under the cursor, the default first and chosen', async () => {
    const backend = await shown();

    await key(listbox('Left'), 'Enter', { ctrlKey: true });

    const box = await dialog();
    expect(backend.sent('file_open_with_list')).toEqual([{ path: '/left', name: 'a.pdf' }]);
    expect(within(box).getByText('a.pdf')).toBeInTheDocument();
    const rows = await within(box).findAllByRole('radio');
    expect(rows.map((row) => row.closest('label')?.textContent?.replace(/\s+/g, ' ').trim())).toEqual([
      'Viewer Default',
      'Editor',
      'Sketch /opt/sketch --new {file}',
      'Other program…',
    ]);
    expect(rows[0]).toBeChecked();
    expect(rows[0]).toHaveFocus();
    expect(always()).toBeChecked();
    expect(within(box).getByText('Always open .pdf files with this')).toBeInTheDocument();
  });

  it('the Files menu opens it as well, and the program is started by Open: the id, and a rule saved', async () => {
    const backend = await shown();
    await fireEvent.click(screen.getByRole('button', { name: 'Files' }));
    await fireEvent.click(screen.getByRole('menuitem', { name: 'Open with…' }));
    await dialog();
    await screen.findByRole('radio', { name: /^Editor/ });

    await fireEvent.click(screen.getByRole('radio', { name: /^Editor/ }));
    await fireEvent.click(open());

    await vi.waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
    expect(backend.sent('file_open_with')).toEqual([{ path: '/left', name: 'a.pdf', choice: { id: 'Editor' }, always: true }]);
    expect(screen.queryByText(PROGRAM_NOTICE)).not.toBeInTheDocument();
  });

  it('is in the palette too', async () => {
    const backend = await shown();
    await key(listbox('Left'), 'k', { ctrlKey: true });
    const field = screen.getByRole('combobox', { name: 'Command, folder or name' });

    await fireEvent.input(field, { target: { value: 'open with' } });
    await fireEvent.keyDown(field, { key: 'Enter' });

    await dialog();
    expect(backend.sent('file_open_with_list')).toHaveLength(1);
  });

  it('Enter does Open, with the first program and the rule remembered', async () => {
    const backend = await shown();
    await key(listbox('Left'), 'Enter', { ctrlKey: true });
    const first = await screen.findByRole('radio', { name: /^Viewer/ });

    // The repeat of an Enter still held from opening the dialog does not confirm it.
    await key(first, 'Enter', { repeat: true });
    expect(backend.sent('file_open_with')).toEqual([]);

    await key(first, 'Enter');

    await vi.waitFor(() => expect(backend.sent('file_open_with')).toEqual([{ path: '/left', name: 'a.pdf', choice: { id: 'Viewer' }, always: true }]));
  });

  it('with the box unticked the rule is not asked for', async () => {
    const backend = await shown();
    await key(listbox('Left'), 'Enter', { ctrlKey: true });
    await screen.findByRole('radio', { name: /^Viewer/ });

    await fireEvent.click(always());
    await fireEvent.click(open());

    await vi.waitFor(() => expect(backend.sent('file_open_with')).toEqual([{ path: '/left', name: 'a.pdf', choice: { id: 'Viewer' }, always: false }]));
  });

  it('Other program… asks for a program and its arguments, {file} to begin with, split at the spaces', async () => {
    const backend = await shown();
    await key(listbox('Left'), 'Enter', { ctrlKey: true });
    await fireEvent.click(await screen.findByRole('radio', { name: 'Other program…' }));

    expect(open()).toBeDisabled();
    const args = screen.getByRole('textbox', { name: 'Arguments' });
    expect(args).toHaveValue('{file}');
    await fireEvent.input(screen.getByRole('textbox', { name: 'Program' }), { target: { value: ' /usr/bin/zathura ' } });
    await fireEvent.input(args, { target: { value: '--fork   -- {file}' } });
    expect(open()).toBeEnabled();
    await fireEvent.click(open());

    await vi.waitFor(() =>
      expect(backend.sent('file_open_with')).toEqual([
        { path: '/left', name: 'a.pdf', choice: { program: '/usr/bin/zathura', args: ['--fork', '--', '{file}'] }, always: true },
      ]),
    );
  });

  it.each(['Makefile', '.bashrc'])('%s has no extension, so no rule to save: the box is not offered', async (name) => {
    const backend = await shown();
    backend.list('left', '/left', [entry(name)]);
    await tick();

    await key(listbox('Left'), 'Enter', { ctrlKey: true });
    await screen.findByRole('radio', { name: /^Viewer/ });
    expect(screen.queryByRole('checkbox')).not.toBeInTheDocument();
    await fireEvent.click(open());

    await vi.waitFor(() => expect(backend.sent('file_open_with')).toEqual([{ path: '/left', name, choice: { id: 'Viewer' }, always: false }]));
  });

  it('a type with no program says so, and Other program… still works', async () => {
    const backend = await shown({ file_open_with_list: () => [] });

    await key(listbox('Left'), 'Enter', { ctrlKey: true });

    expect(await screen.findByText('No installed program was found for this type.')).toBeInTheDocument();
    expect(screen.getAllByRole('radio')).toHaveLength(1);
    const program = screen.getByRole('textbox', { name: 'Program' });
    expect(program).toHaveFocus();
    await fireEvent.input(program, { target: { value: 'viewer' } });
    await fireEvent.click(open());

    await vi.waitFor(() => expect(backend.sent('file_open_with')).toEqual([{ path: '/left', name: 'a.pdf', choice: { program: 'viewer', args: ['{file}'] }, always: true }]));
  });

  it('a refusal stays in the dialog, and Open can be tried again', async () => {
    let answer = refuse('The program is not allowed.');
    const backend = await shown({ file_open_with: () => answer() });
    await key(listbox('Left'), 'Enter', { ctrlKey: true });
    await screen.findByRole('radio', { name: /^Viewer/ });

    await fireEvent.click(open());

    expect(await screen.findByRole('alert')).toHaveTextContent('The program is not allowed.');
    expect(screen.getByRole('dialog', { name: 'Open with…' })).toBeInTheDocument();
    answer = () => 'opened' as never;
    await fireEvent.click(open());
    await vi.waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
    expect(backend.sent('file_open_with')).toHaveLength(2);
  });

  it('a program is not run: the notice says F3 and F4 are for it', async () => {
    await shown({ file_open_with: () => 'runnable' });
    await key(listbox('Left'), 'Enter', { ctrlKey: true });
    await screen.findByRole('radio', { name: /^Viewer/ });

    await fireEvent.click(open());

    expect(await screen.findByText(PROGRAM_NOTICE)).toBeInTheDocument();
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('Cancel closes it and starts nothing', async () => {
    const backend = await shown();
    await key(listbox('Left'), 'Enter', { ctrlKey: true });
    await screen.findByRole('radio', { name: /^Viewer/ });

    await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(backend.sent('file_open_with')).toEqual([]);
  });

  it('on a folder asks for a file', async () => {
    const backend = await shown();
    await key(listbox('Left'), 'ArrowDown');
    await key(listbox('Left'), 'ArrowDown'); // `sub`

    await key(listbox('Left'), 'Enter', { ctrlKey: true });

    expect(await screen.findByText('Choose a file.')).toBeInTheDocument();
    expect(backend.sent('file_open_with_list')).toEqual([]);
  });

  it('in an archive says where files are opened, and lists nothing', async () => {
    const backend = await withArchiveOnRight(invoke, 'd.tar.gz', { file_open_with_list: () => CHOICES });
    await key(document.body, 'Tab');
    await key(listbox('Right'), 'ArrowDown');
    await key(listbox('Right'), 'ArrowDown'); // readme.txt

    await key(listbox('Right'), 'Enter', { ctrlKey: true });

    expect(await screen.findByText(ELSEWHERE_NOTICE)).toBeInTheDocument();
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(backend.sent('file_open_with_list')).toEqual([]);
  });
});

describe('Enter on a file whose type has no program', () => {
  it('opens the dialog for that file instead of a notice', async () => {
    const backend = await shown({ file_open: () => 'noProgram' });

    await key(listbox('Left'), 'Enter');

    await dialog();
    expect(backend.sent('file_open_with_list')).toEqual([{ path: '/left', name: 'a.pdf' }]);
    expect(screen.queryByText(NO_PROGRAM_NOTICE)).not.toBeInTheDocument();
  });
});

describe('Forget allowed programs', () => {
  it('asks the backend to forget them, and says they will be asked about again', async () => {
    const backend = await shown({ approvals_forget: () => null });
    await key(listbox('Left'), 'k', { ctrlKey: true });
    const field = screen.getByRole('combobox', { name: 'Command, folder or name' });

    await fireEvent.input(field, { target: { value: 'forget allowed' } });
    await fireEvent.keyDown(field, { key: 'Enter' });

    expect(await screen.findByText(FORGOTTEN_NOTICE)).toBeInTheDocument();
    expect(FORGOTTEN_NOTICE).toBe('Pairpane will ask again before starting a program.');
    expect(backend.sent('approvals_forget')).toHaveLength(1);
  });
});
