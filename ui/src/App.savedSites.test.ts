import { fireEvent, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('$lib/ipc/client', () => ({ ipc: { invoke } }));

import type { SavedConnectOutcome } from '$lib/ipc/bindings/SavedConnectOutcome';
import type { SavedSite } from '$lib/ipc/bindings/SavedSite';
import { keymap } from '$lib/shell/keymap.svelte';

import { appShown, key, listbox } from '../tests/app';
import { saved } from '../tests/saved';
import { command } from '../tests/server';

beforeEach(() => {
  invoke.mockReset();
  window.localStorage.clear();
  keymap.resetAll();
});

const field = () => screen.getByRole('combobox', { name: 'Command, folder or name' });

const WORK = saved('Work', { path: '/srv/data' });
const CONNECTED = { kind: 'connected', site: 3, label: 'ann@work.example', home: '/home/ann' } as const;
const ASK = { kind: 'secretNeeded', reason: null, secret: 'password', wrong: false, other: null } as const;

/** The app, whose backend keeps `sites` and answers the saved connection's tries with `answers`, one per try. */
async function shown(answers: SavedConnectOutcome[], sites: SavedSite[] = [WORK]) {
  const queue = [...answers];

  return appShown(invoke, {
    remote_hosts: () => [],
    sites_list: () => ({ sites, problem: null, keychain: true }),
    remote_connect_saved: () => queue.shift(),
  } as never);
}

async function search(text: string) {
  await key(listbox('Left'), 'k', { ctrlKey: true });
  await fireEvent.input(field(), { target: { value: text } });
  await tick();
}

describe('saved connections in the palette', () => {
  it('lists them when the palette opens, by what is typed, and not while nothing is typed', async () => {
    const backend = await shown([]);

    await key(listbox('Left'), 'k', { ctrlKey: true });
    expect(screen.queryByRole('option', { name: /Connect to Work/ })).not.toBeInTheDocument();
    await fireEvent.input(field(), { target: { value: 'work' } });

    expect(backend.sent('sites_list')).toHaveLength(1);
    expect(await screen.findByRole('option', { name: /Connect to Work/ })).toBeInTheDocument();
  });

  it('connects to the one that is picked, asks for its password, and opens its start folder in the active pane', async () => {
    const backend = await shown([
      { outcome: ASK, site: WORK, note: null },
      { outcome: CONNECTED, site: WORK, note: null },
    ]);

    await search('connect to work');
    await fireEvent.keyDown(field(), { key: 'Enter' });
    const password = await screen.findByLabelText('Password');
    expect(screen.getByRole('dialog', { name: 'Password for “Work”' })).toBeInTheDocument();
    await fireEvent.input(password, { target: { value: 'pw' } });
    await fireEvent.keyDown(password, { key: 'Enter' });

    await vi.waitFor(() => expect(backend.sent('remote_open')).toHaveLength(1));
    expect(backend.sent('remote_connect_saved')).toEqual([
      { id: WORK.id, secret: null, kind: null, remember: false },
      { id: WORK.id, secret: 'pw', kind: 'password', remember: false },
    ]);
    expect(backend.sent('remote_connect')).toEqual([]);
    expect(backend.sent('remote_open')[0]).toMatchObject({ pane: 'left', site: 3, dir: '/srv/data' });
  });

  it('opens the home folder when the connection has no start folder', async () => {
    const home = saved('Home');
    const backend = await shown([{ outcome: CONNECTED, site: home, note: null }], [home]);

    await search('home');
    await fireEvent.keyDown(field(), { key: 'Enter' });

    await vi.waitFor(() => expect(backend.sent('remote_open')).toHaveLength(1));
    expect(backend.sent('remote_open')[0]).toMatchObject({ site: 3, dir: '/home/ann' });
  });

  it('tells a refusal in a card, since no dialog is open to tell it in', async () => {
    await shown([]);
    invoke.mockImplementation(async (name: string) => {
      if (name === 'sites_list') {
        return { sites: [WORK], problem: null, keychain: true };
      }

      if (name === 'remote_connect_saved') {
        throw { code: 'forbidden', message: 'The host key of this server has changed.' };
      }

      return null;
    });

    await search('work');
    await fireEvent.keyDown(field(), { key: 'Enter' });

    expect(await screen.findByText('The host key of this server has changed.')).toBeInTheDocument();
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });
});

describe('saved connections in the Connect dialog', () => {
  it('lists them above the fields when the dialog is opened from the palette', async () => {
    await shown([]);

    await command('connect to server');

    expect(await screen.findByRole('group', { name: 'Work' })).toBeInTheDocument();
  });
});
