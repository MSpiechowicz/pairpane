import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('$lib/ipc/client', () => ({ ipc: { invoke } }));

import type { PluginRef } from '$lib/ipc/bindings/PluginRef';
import type { SavedState } from '$lib/ipc/bindings/SavedState';
import { pluginCatalog } from '$lib/plugins/catalog.svelte';
import { DEFAULT_PREFERENCES } from '$lib/shell/preferences.svelte';

import App from './App.svelte';
import { type Answers, appWorld, pane } from '../tests/app';
import { entry } from '../tests/panes';
import { hashOf, pluginAnswers, pluginInfo, type PluginWorld } from '../tests/plugins';

const age = pluginInfo('age', { name: 'File age', label: 'Age', width: 90 });
const left = () => within(pane('Left pane'));
const settings = () => screen.getByRole('dialog', { name: 'Settings' });

/** The app with `notes.txt` in the left pane, and the plugins folder `world`; the plugin says "5 days" of each file. */
async function shown(world: PluginWorld = { plugins: [age] }, answers: Answers = {}) {
  const backend = appWorld(invoke, { ...pluginAnswers({ value: () => ({ text: '5 days', sort: 5 }), ...world }), ...answers });
  render(App);
  await backend.ready();
  backend.list('left', '/left', [entry('notes.txt'), entry('sub', 'dir')]);
  backend.list('right', '/right', [entry('c.md')]);
  await tick();

  return backend;
}

/** A state saved by an earlier session, with the plugins the user had turned on. */
const savedWith = (plugins: PluginRef[]): SavedState => ({
  active: 'left',
  left: { tabs: [{ path: '/left', sort: 'name', desc: false }], active: 0 },
  right: { tabs: [{ path: '/right', sort: 'name', desc: false }], active: 0 },
  hotlist: [],
  preferences: { ...DEFAULT_PREFERENCES, plugins },
});

async function openSettings() {
  await fireEvent.click(screen.getByRole('button', { name: /^Settings/ }));
  await fireEvent.click(screen.getByRole('menuitem', { name: 'Settings…' }));
}

beforeEach(() => {
  invoke.mockReset();
  window.localStorage.clear();
  pluginCatalog.list = undefined;
  pluginCatalog.enabled = [];
  pluginCatalog.failure = undefined;
});

describe('the columns of plugins', () => {
  it('start nothing while no plugin is turned on: the folder is not listed and nothing is asked', async () => {
    const backend = await shown();

    expect(backend.sent('plugins_list')).toEqual([]);
    expect(backend.sent('plugins_enable')).toEqual([]);
    expect(backend.sent('columns_plugin')).toEqual([]);
    expect(left().queryByRole('button', { name: 'Age' })).not.toBeInTheDocument();
  });

  it('come back as the last session left them: the folder is listed, the backend is told, the column fills', async () => {
    const backend = await shown({ plugins: [age] }, { state_load: () => savedWith([{ id: 'age', hash: age.hash }]) });

    expect(await left().findByRole('button', { name: 'Age' })).toHaveAttribute('title', 'From plugin File age');
    expect(backend.sent('plugins_enable')).toEqual([{ enabled: [{ id: 'age', hash: age.hash }] }]);
    expect(await left().findAllByText('5 days')).toHaveLength(1); // the file, not the folder
    expect(backend.sent('columns_plugin')).toEqual(expect.arrayContaining([{ path: '/left', names: ['notes.txt'], plugin: { id: 'age', hash: age.hash } }]));
    expect(await within(pane('Right pane')).findByText('5 days')).toBeInTheDocument();
  });

  it('are not there for a plugin that changed since it was turned on, which is off until ticked again', async () => {
    const backend = await shown({ plugins: [age] }, { state_load: () => savedWith([{ id: 'age', hash: hashOf('9') }]) });
    await vi.waitFor(() => expect(backend.sent('plugins_enable')).toHaveLength(1));
    await tick();

    expect(left().queryByRole('button', { name: 'Age' })).not.toBeInTheDocument();
    expect(backend.sent('columns_plugin')).toEqual([]);

    await openSettings();
    expect(await within(settings()).findByText(/has changed since you enabled it/)).toBeInTheDocument();
  });

  it('appear once the plugin is ticked in the settings, in both panes, and go when it is unticked', async () => {
    const backend = await shown();

    await openSettings();
    const box = await within(settings()).findByRole('checkbox', { name: /File age/ });
    expect(box).not.toBeChecked();
    await fireEvent.click(box);
    await fireEvent.click(screen.getByRole('button', { name: 'Close' }));

    expect(await left().findByRole('button', { name: 'Age' })).toBeInTheDocument();
    expect(await left().findByText('5 days')).toBeInTheDocument();
    expect(backend.sent('plugins_enable')).toEqual([{ enabled: [{ id: 'age', hash: age.hash }] }]);

    await openSettings();
    await fireEvent.click(await within(settings()).findByRole('checkbox', { name: /File age/ }));
    await fireEvent.click(screen.getByRole('button', { name: 'Close' }));

    await vi.waitFor(() => expect(left().queryByRole('button', { name: 'Age' })).not.toBeInTheDocument());
    expect(left().queryByText('5 days')).not.toBeInTheDocument();
    expect(backend.sent('plugins_enable').at(-1)).toEqual({ enabled: [] });
  });
});
