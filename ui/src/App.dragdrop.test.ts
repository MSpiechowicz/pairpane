import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('$lib/ipc/client', () => ({ ipc: { invoke } }));

import App from './App.svelte';
import { type Answers, appShown, appWorld, key, listbox, pane, withArchiveOnRight } from '../tests/app';
import { entry } from '../tests/panes';
import { DRAG_MIME } from './lib/panes/dragdrop.svelte';
import { preferences } from './lib/shell/preferences.svelte';

const shown = (answers: Answers = {}) => appShown(invoke, answers);
const left = () => within(pane('Left pane'));
const right = () => within(pane('Right pane'));

beforeEach(() => {
  invoke.mockReset();
  window.localStorage.clear();
  preferences.set({ confirmTransfer: true });
});

/** A `DataTransfer` stand-in: what the drag set, and what the drop read back. */
function dataTransfer() {
  const data = new Map<string, string>();
  return {
    get types() {
      return [...data.keys()];
    },
    setData(type: string, value: string) {
      data.set(type, value);
    },
    getData(type: string) {
      return data.get(type) ?? '';
    },
    effectAllowed: '',
    dropEffect: '',
  } as unknown as DataTransfer;
}

/** Fires a drag event of `type` on `target`, carrying `dt` and the modifiers of `init`. */
function drag(target: Element, type: string, dt: DataTransfer, init: { ctrlKey?: boolean; metaKey?: boolean } = {}) {
  const event = new Event(type, { bubbles: true, cancelable: true }) as DragEvent;
  Object.defineProperty(event, 'dataTransfer', { value: dt });
  Object.defineProperty(event, 'ctrlKey', { value: init.ctrlKey ?? false });
  Object.defineProperty(event, 'metaKey', { value: init.metaKey ?? false });
  return fireEvent(target, event);
}

/** Drags the row `name` of the left pane onto the right pane's list; `init` are the drop's modifiers. */
async function dragLeftToRight(name: RegExp, init: { ctrlKey?: boolean; metaKey?: boolean } = {}) {
  const dt = dataTransfer();
  await drag(left().getByRole('option', { name }), 'dragstart', dt);
  await drag(listbox('Right'), 'dragover', dt, init);
  await drag(listbox('Right'), 'drop', dt, init);
  return dt;
}

/** Both panes listed, the right one with the folder `docs` besides `c.md`; the left cursor on `a.pdf`. */
async function shownWithFolderOnRight() {
  const backend = appWorld(invoke, { ops_start: () => null });
  render(App);
  await backend.ready();
  backend.list('left', '/left', [entry('a.pdf'), entry('b.txt'), entry('sub', 'dir')]);
  backend.list('right', '/right', [entry('c.md'), entry('docs', 'dir')]);
  await tick();
  await key(listbox('Left'), 'ArrowDown');
  return backend;
}

describe('drag & drop between the panes', () => {
  it('a row dragged onto the other pane asks to move it there, and Enter runs the move', async () => {
    const backend = await shown({ ops_start: () => null });

    const dt = await dragLeftToRight(/a pdf/);
    expect(dt.getData(DRAG_MIME)).toBe('left');

    const dialog = screen.getByRole('dialog', { name: 'Move “a.pdf” to' });
    const field = screen.getByRole('textbox', { name: 'Target folder' });
    expect(field).toHaveValue('/right');
    await key(field, 'Enter');

    await vi.waitFor(() => expect(backend.sent('ops_start')).toHaveLength(1));
    expect(backend.sent('ops_start')[0]).toMatchObject({ kind: 'move', from: '/left', names: ['a.pdf'], to: '/right' });
    expect(dialog).not.toBeInTheDocument();
  });

  it('shows over the target pane what the drop would do, and Ctrl/Cmd makes it a copy', async () => {
    await shown();

    const dt = dataTransfer();
    await drag(left().getByRole('option', { name: /a pdf/ }), 'dragstart', dt);
    await drag(listbox('Right'), 'dragover', dt);
    expect(screen.getByText('Move to right')).toBeInTheDocument();

    await drag(listbox('Right'), 'dragover', dt, { ctrlKey: true });
    expect(screen.getByText('Copy to right')).toBeInTheDocument();

    await drag(listbox('Right'), 'drop', dt, { ctrlKey: true });
    expect(screen.getByRole('dialog', { name: 'Copy “a.pdf” to' })).toBeInTheDocument();
    expect(screen.queryByText(/to right/)).not.toBeInTheDocument();
  });

  it('goes straight to the other pane`s folder while the setting for the question is off', async () => {
    const backend = await shown({ ops_start: () => null });
    preferences.set({ confirmTransfer: false });

    await dragLeftToRight(/a pdf/);

    await vi.waitFor(() => expect(backend.sent('ops_start')).toHaveLength(1));
    expect(backend.sent('ops_start')[0]).toMatchObject({ kind: 'move', from: '/left', names: ['a.pdf'], to: '/right' });
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('drags the whole selection when the row is among the selected ones', async () => {
    const backend = await shown({ ops_start: () => null });
    await fireEvent.click(left().getByRole('option', { name: /b txt/ }), { ctrlKey: true });
    await fireEvent.click(left().getByRole('option', { name: /sub/ }), { ctrlKey: true });

    const dt = dataTransfer();
    await drag(left().getByRole('option', { name: /sub/ }), 'dragstart', dt);
    await drag(listbox('Right'), 'dragover', dt);
    await drag(listbox('Right'), 'drop', dt);

    const dialog = screen.getByRole('dialog', { name: 'Move 2 items to' });
    await key(screen.getByRole('textbox', { name: 'Target folder' }), 'Enter');
    await vi.waitFor(() => expect(backend.sent('ops_start')).toHaveLength(1));
    expect(backend.sent('ops_start')[0]).toMatchObject({ kind: 'move', names: ['b.txt', 'sub'] });
    expect(dialog).not.toBeInTheDocument();
  });

  it('a drop on a folder row of the other pane goes into that folder; on a file row, into the pane`s folder', async () => {
    const backend = await shownWithFolderOnRight();

    const dt = dataTransfer();
    await drag(left().getByRole('option', { name: /a pdf/ }), 'dragstart', dt);
    const docs = right().getByRole('option', { name: /docs/ });
    await drag(docs, 'dragover', dt);
    expect(screen.getByText('Move to docs')).toBeInTheDocument();
    await drag(docs, 'drop', dt);

    let field = screen.getByRole('textbox', { name: 'Target folder' });
    expect(screen.getByRole('dialog', { name: 'Move “a.pdf” to' })).toBeInTheDocument();
    expect(field).toHaveValue('/right/docs');
    await key(field, 'Enter');
    await vi.waitFor(() => expect(backend.sent('ops_start')).toHaveLength(1));
    expect(backend.sent('ops_start')[0]).toMatchObject({ kind: 'move', from: '/left', names: ['a.pdf'], to: '/right/docs' });

    // a file row is no target: the drop goes to the pane's folder
    const dt2 = dataTransfer();
    await drag(left().getByRole('option', { name: /b txt/ }), 'dragstart', dt2);
    const cMd = right().getByRole('option', { name: /c md/ });
    await drag(cMd, 'dragover', dt2);
    expect(screen.getByText('Move to right')).toBeInTheDocument();
    await drag(cMd, 'drop', dt2);

    field = screen.getByRole('textbox', { name: 'Target folder' });
    expect(field).toHaveValue('/right');
    await key(field, 'Enter');
    await vi.waitFor(() => expect(backend.sent('ops_start')).toHaveLength(2));
    expect(backend.sent('ops_start')[1]).toMatchObject({ kind: 'move', names: ['b.txt'], to: '/right' });
  });

  it('a drop on its own pane does nothing', async () => {
    const backend = await shown();

    const dt = dataTransfer();
    await drag(left().getByRole('option', { name: /a pdf/ }), 'dragstart', dt);
    await drag(listbox('Left'), 'dragover', dt);
    expect(screen.queryByText(/to left/)).not.toBeInTheDocument();
    await drag(listbox('Left'), 'drop', dt);

    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(backend.sent('ops_start')).toEqual([]);
  });

  it('a plain drop of an archive`s entries is refused, and Ctrl/Cmd copies (extracts) instead', async () => {
    await withArchiveOnRight(invoke, 'a.zip');

    const dt = dataTransfer();
    await drag(right().getByRole('option', { name: /readme txt/ }), 'dragstart', dt);
    await drag(listbox('Left'), 'dragover', dt);
    await drag(listbox('Left'), 'drop', dt);

    expect(await screen.findByRole('region', { name: 'Notice' })).toHaveTextContent('Archives are read-only here — extract first (F5).');

    const copy = dataTransfer();
    await drag(right().getByRole('option', { name: /readme txt/ }), 'dragstart', copy);
    await drag(listbox('Left'), 'dragover', copy, { ctrlKey: true });
    await drag(listbox('Left'), 'drop', copy, { ctrlKey: true });

    expect(screen.getByRole('dialog', { name: 'Extract “readme.txt” to' })).toBeInTheDocument();
  });
});
