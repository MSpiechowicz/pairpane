import { render } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { describe, expect, it } from 'vitest';

import { PluginCatalog } from '$lib/plugins/catalog.svelte';
import { Preferences } from '$lib/shell/preferences.svelte';

import { arrive, fakeBackend } from '../../../tests/panes';
import { hashOf, pluginAnswers, pluginInfo } from '../../../tests/plugins';
import WatchHost from '../../../tests/WatchHost.svelte';
import { followPreferences } from './hidden.svelte';
import { PaneTabs } from './tabs.svelte';

describe('followPreferences', () => {
  it('lists both panes again when the preference changes, with or without hidden files', async () => {
    const backend = fakeBackend();
    const preferences = new Preferences();
    const hooks = { showHidden: () => preferences.value.showHidden };
    const panes = { left: new PaneTabs(backend.ipc, 'left', hooks), right: new PaneTabs(backend.ipc, 'right', hooks) };
    await panes.left.view.listing.open('/left');
    await panes.right.view.listing.open('/right');
    backend.opens.forEach((open, index) => arrive(open, index === 0 ? '/left' : '/right'));
    render(WatchHost, { start: () => followPreferences(panes, preferences) });
    flushSync();
    expect(backend.opens).toHaveLength(2); // nothing changed: nothing listed again

    preferences.set({ showHidden: true });
    flushSync();

    expect(backend.opens.slice(2).map((open) => [open.args.pane, open.args.path, open.args.showHidden])).toEqual([
      ['left', '/left', true],
      ['right', '/right', true],
    ]);

    preferences.set({ showHidden: false });
    flushSync();
    expect(backend.opens.slice(4).map((open) => open.args.showHidden)).toEqual([false, false]);
  });

  it('sorts a pane by name when the column it is sorted by is hidden, also when a tab brings that sort back', () => {
    const backend = fakeBackend();
    const preferences = new Preferences();
    const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
    panes.left.view.sortBy('size');
    panes.right.view.sortBy('modified');
    render(WatchHost, { start: () => followPreferences(panes, preferences) });
    flushSync();

    preferences.set({ showSize: false });
    flushSync();
    expect([panes.left.view.column, panes.right.view.column]).toEqual(['name', 'modified']);

    panes.left.view.restoreSort('size', true);
    flushSync();
    expect(panes.left.view.column).toBe('name');
  });

  it('does the same for the extra columns, which are off until the settings show them', () => {
    const backend = fakeBackend();
    const preferences = new Preferences();
    const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
    preferences.set({ showDimensions: true, showChecksum: true });
    panes.left.view.restoreSort('dimensions', true);
    panes.right.view.restoreSort('checksum', false);
    render(WatchHost, { start: () => followPreferences(panes, preferences) });
    flushSync();
    expect([panes.left.view.column, panes.right.view.column]).toEqual(['dimensions', 'checksum']);

    preferences.set({ showDimensions: false });
    flushSync();
    expect([panes.left.view.column, panes.right.view.column]).toEqual(['name', 'checksum']);

    preferences.set({ showDimensions: true });
    flushSync();
    expect([panes.left.view.column, panes.left.view.desc]).toEqual(['dimensions', true]);
  });

  it('brings the sort back when its column is shown again, unless the pane was sorted otherwise meanwhile', () => {
    const backend = fakeBackend();
    const preferences = new Preferences();
    const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
    panes.left.view.restoreSort('size', true);
    panes.right.view.restoreSort('size', false);
    render(WatchHost, { start: () => followPreferences(panes, preferences) });
    flushSync();

    preferences.set({ showSize: false });
    flushSync();
    panes.right.view.sortBy('ext');
    flushSync();
    preferences.set({ showSize: true });
    flushSync();

    expect([panes.left.view.column, panes.left.view.desc]).toEqual(['size', true]);
    expect(panes.right.view.column).toBe('ext');
  });
});

describe('followPreferences: the columns of plugins', () => {
  it('sorts a pane by name once the plugin of the column it was sorted by is turned off, and brings the sort back when it is turned on again', () => {
    const backend = fakeBackend();
    const preferences = new Preferences();
    const catalog = new PluginCatalog();
    const plugin = { id: 'age', hash: 'a'.repeat(64) };
    catalog.list = { available: true, plugins: [{ ...plugin, file: 'age.wasm', name: 'Age', version: '1', kind: 'column', label: 'Age', width: 90, headBytes: 0, sort: 'number', extensions: [] }] };
    catalog.enabled = [plugin];
    const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
    panes.left.view.restoreSort('plugin:age', true);
    render(WatchHost, { start: () => followPreferences(panes, preferences, () => catalog.columns) });
    flushSync();
    expect([panes.left.view.column, panes.left.view.desc]).toEqual(['plugin:age', true]);

    catalog.enabled = [];
    flushSync();
    expect(panes.left.view.column).toBe('name');

    catalog.enabled = [plugin];
    flushSync();
    expect([panes.left.view.column, panes.left.view.desc]).toEqual(['plugin:age', true]);
  });

  it('keeps the column and the sort by it when listing the plugins folder again fails', async () => {
    const backend = fakeBackend(pluginAnswers({ plugins: [pluginInfo('age', { sort: 'number' })] }));
    const catalog = new PluginCatalog();
    await catalog.follow(backend.ipc, [{ id: 'age', hash: hashOf('a') }]);
    const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
    panes.left.view.restoreSort('plugin:age', true);
    render(WatchHost, { start: () => followPreferences(panes, new Preferences(), () => catalog.columns) });
    flushSync();

    await catalog.load({ invoke: () => Promise.reject({ code: 'busy', message: 'busy' }) } as never);
    flushSync();

    expect(catalog.failure).toBe('busy');
    expect(catalog.columns).toHaveLength(1);
    expect([panes.left.view.column, panes.left.view.desc]).toEqual(['plugin:age', true]);
  });

  it('sorts by name a pane sorted by the column of a plugin that is not turned on (a restored tab)', () => {
    const backend = fakeBackend();
    const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
    panes.right.view.restoreSort('plugin:gone', false);
    render(WatchHost, { start: () => followPreferences(panes, new Preferences(), () => []) });
    flushSync();

    expect(panes.right.view.column).toBe('name');
  });
});
