// Test helpers for the whole app: a backend with a left pane in `/left` and a right pane in `/right`.
import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { expect, type Mock, vi } from 'vitest';

import type { ArchiveSpot } from '$lib/ipc/bindings/ArchiveSpot';
import type { Entry } from '$lib/ipc/bindings/Entry';
import type { ListEvent } from '$lib/ipc/bindings/ListEvent';
import type { OpsEvent } from '$lib/ipc/bindings/OpsEvent';

import App from '../src/App.svelte';
import { archiveStart, entry, folderStart, remoteStart } from './panes';
import { pluginAnswers } from './plugins';

export type Answers = Record<string, (args: never) => unknown>;

/** The test sends the listings of the panes and the job events; `invoke` is the mocked transport's. */
export function appWorld(invoke: Mock, given: Answers = {}) {
  // The plugins folder is empty unless a test says so.
  const answers: Answers = { ...pluginAnswers(), ...given };
  const opens: { pane: string; emit: (event: ListEvent) => void }[] = [];
  let ops: (event: OpsEvent) => void = () => {};
  invoke.mockImplementation(async (name: string, args: { pane?: string; onEvent?: never }) => {
    if (name === 'pane_open' || name === 'archive_open' || name === 'remote_open') {
      opens.push({ pane: args.pane as string, emit: args.onEvent as never });
    } else if (name === 'ops_subscribe') {
      ops = args.onEvent as never;
    }

    return answers[name]?.(args as never) ?? null;
  });

  /** Lists a folder in a pane (the one whose listing was asked last). */
  const list = (side: 'left' | 'right', path: string, entries: Entry[]) => {
    const channel = opens.filter((open) => open.pane === side).at(-1)!;
    channel.emit(
      folderStart(path, entries.length, {
        parent: '/',
        crumbs: [
          { name: '/', path: '/' },
          { name: path.slice(1), path },
        ],
      }),
    );
    channel.emit({ kind: 'batch', offset: 0, entries });
    channel.emit({ kind: 'done', dirs: 0, files: entries.length, bytes: 0, free: null });
  };

  /** Lists the folder `dir` of the server `site` in a pane (the one whose listing was asked last). */
  const listRemote = (side: 'left' | 'right', site: number, label: string, dir: string, entries: Entry[]) => {
    const channel = opens.filter((open) => open.pane === side).at(-1)!;
    channel.emit(remoteStart(site, label, dir, entries.length));
    channel.emit({ kind: 'batch', offset: 0, entries });
    channel.emit({ kind: 'done', dirs: 0, files: entries.length, bytes: 0, free: null });
  };

  /** Lists a folder of an archive in `/<side>` in a pane (the one whose listing was asked last). */
  const listIn = (side: 'left' | 'right', spot: ArchiveSpot, entries: Entry[]) => {
    const channel = opens.filter((open) => open.pane === side).at(-1)!;
    channel.emit(
      archiveStart(`/${side}`, entries.length, spot, {
        parent: '/',
        crumbs: [
          { name: '/', path: '/' },
          { name: side, path: `/${side}` },
          { name: spot.archive.split('/').pop() ?? '', path: spot.archive, inside: '' },
        ],
      }),
    );
    channel.emit({ kind: 'batch', offset: 0, entries });
    channel.emit({ kind: 'done', dirs: 0, files: entries.length, bytes: 0, free: null });
  };

  const sent = (name: string) => invoke.mock.calls.filter(([command]) => command === name).map(([, args]) => args);

  return {
    sent,
    list,
    listIn,
    listRemote,
    ops: (...events: OpsEvent[]) => events.forEach((event) => ops(event)),
    ready: async () => {
      await vi.waitFor(() => expect(opens.length).toBeGreaterThanOrEqual(2));
      await vi.waitFor(() => expect(sent('ops_subscribe')).toHaveLength(1));
    },
  };
}

export const pane = (name: string) => screen.getByRole('region', { name });
export const listbox = (side: 'Left' | 'Right') => screen.getByRole('listbox', { name: `${side} pane files` });
export const key = (target: Element | Window, k: string, init: KeyboardEventInit = {}) =>
  fireEvent.keyDown(target, { key: k, ...init });

/** Both panes listed (`a.pdf`, `b.txt`, `sub` in the left one, `c.md` in the right one); the left cursor on `a.pdf`. */
export async function appShown(invoke: Mock, answers: Answers = {}) {
  const backend = appWorld(invoke, answers);
  render(App);
  await backend.ready();
  backend.list('left', '/left', [entry('a.pdf'), entry('b.txt', 'file'), entry('sub', 'dir')]);
  backend.list('right', '/right', [entry('c.md')]);
  await tick();
  await key(listbox('Left'), 'ArrowDown');
  return backend;
}

/**
 * The left pane in `/left` (`a.zip`, `b.txt`, `f.7z`) with the cursor on `a.zip`, the right one inside the archive `/right/<name>` (its folder
 * `dir`; rows `..`, docs, readme.txt, notes.txt), opened from the folder `/right` that holds just that file.
 */
export async function withArchiveOnRight(invoke: Mock, name: string, answers: Answers = {}, dir = '') {
  const backend = appWorld(invoke, answers);
  render(App);
  await backend.ready();
  backend.list('left', '/left', [entry('a.zip'), entry('b.txt'), entry('f.7z')]);
  backend.list('right', '/right', [entry(name)]);
  await tick();
  await key(listbox('Left'), 'ArrowDown');
  await key(document.body, 'Tab');
  await key(listbox('Right'), 'ArrowDown');
  await key(listbox('Right'), 'Enter');
  await vi.waitFor(() => expect(backend.sent('archive_open')).toHaveLength(1));
  backend.listIn('right', { archive: `/right/${name}`, dir }, [entry('docs', 'dir'), entry('readme.txt'), entry('notes.txt')]);
  await tick();
  await key(document.body, 'Tab');

  return backend;
}
