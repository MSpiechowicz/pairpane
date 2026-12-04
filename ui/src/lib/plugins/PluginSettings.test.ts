import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { Preferences } from '$lib/shell/preferences.svelte';
import SettingsDialog from '$lib/shell/SettingsDialog.svelte';

import { fakeBackend } from '../../../tests/panes';
import { archiveInfo, hashOf, pluginAnswers, pluginInfo, type PluginWorld, viewerInfo } from '../../../tests/plugins';
import { pluginCatalog } from './catalog.svelte';
import PluginSettings from './PluginSettings.svelte';

const age = pluginInfo('age', { name: 'File age', version: '2.1.0', label: 'Age', headBytes: 4096 });
const sizes = pluginInfo('sizes', { name: 'Sizes', headBytes: 0 });

/** The plugin settings over a backend with the plugins folder `world`, and the preferences the user has. */
async function open(world: PluginWorld = { plugins: [age, sizes] }, preferences = new Preferences()) {
  const backend = fakeBackend(pluginAnswers(world));
  render(PluginSettings, { preferences, ipc: backend.ipc });
  await waitFor(() => expect(pluginCatalog.list).toBeDefined());
  const sent = (command: string) => backend.invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);

  return { backend, preferences, sent };
}

const box = (name: string) => screen.getByRole('checkbox', { name: new RegExp(name) });

beforeEach(() => {
  pluginCatalog.list = undefined;
  pluginCatalog.failure = undefined;
});

describe('PluginSettings', () => {
  it('lists each plugin file with what it says of itself, what it reads, and the start of its hash (the whole one in the tooltip)', async () => {
    await open();

    const item = box('File age').closest('li') as HTMLElement;
    expect(within(item).getByText('2.1.0')).toBeInTheDocument();
    expect(within(item).getByText('File age.wasm')).toBeInTheDocument();
    expect(within(item).getByText('Adds the column Age')).toBeInTheDocument();
    expect(within(item).getByText('Reads the first 4.0 KB of each file')).toBeInTheDocument();
    expect(within(item).getByText(`SHA-256 ${'a'.repeat(12)}`)).toHaveAttribute('title', hashOf('a'));
    expect(within(box('Sizes').closest('li') as HTMLElement).getByText('Reads only the name and size')).toBeInTheDocument();
  });

  it('lists a viewer with the view it adds, the files it is for and how much of a file it reads, and a column with neither', async () => {
    const pictures = viewerInfo('pictures', ['ppm', 'pgm'], { name: 'Netpbm', label: 'Picture' });
    await open({ plugins: [pictures, age] });

    const item = box('Netpbm').closest('li') as HTMLElement;
    expect(within(item).getByText('Adds the view Picture for .ppm, .pgm files')).toBeInTheDocument();
    expect(within(item).getByText('Reads the whole file it shows, up to 64 MiB')).toBeInTheDocument();
    expect(within(item).queryByText(/column/)).not.toBeInTheDocument();
    expect(within(box('File age').closest('li') as HTMLElement).queryByText(/view/)).not.toBeInTheDocument();
    expect(screen.getByText(/adds a column, a view or a kind of archive/)).toBeInTheDocument();
  });

  it('lists an archive plugin with the extensions it opens and how much of an archive it reads, and keeps it off until it is ticked', async () => {
    const ar = archiveInfo('ar', ['a', 'lib'], { name: 'Unix ar', label: 'Unix archive' });
    const { preferences } = await open({ plugins: [ar, age] });

    const item = box('Unix ar').closest('li') as HTMLElement;
    expect(within(item).getByText('Opens .a, .lib files as read-only archives')).toBeInTheDocument();
    expect(within(item).getByText('Reads the whole archive, up to 64 MiB')).toBeInTheDocument();
    expect(within(item).queryByText(/column|view/)).not.toBeInTheDocument();
    expect(box('Unix ar')).not.toBeChecked();

    await fireEvent.click(box('Unix ar'));

    expect(preferences.value.plugins).toEqual([{ id: 'ar', hash: hashOf('a') }]);
    expect(box('Unix ar')).toBeChecked();
  });

  it('keeps every plugin off until it is ticked, then turns it on with the hash of the file, and off again', async () => {
    const { preferences } = await open();
    expect(box('File age')).not.toBeChecked();
    expect(preferences.value.plugins).toEqual([]);

    await fireEvent.click(box('File age'));
    await fireEvent.click(box('Sizes'));
    expect(preferences.value.plugins).toEqual([
      { id: 'age', hash: hashOf('a') },
      { id: 'sizes', hash: hashOf('s') },
    ]);
    expect(box('File age')).toBeChecked();

    await fireEvent.click(box('File age'));

    expect(preferences.value.plugins).toEqual([{ id: 'sizes', hash: hashOf('s') }]);
    expect(box('File age')).not.toBeChecked();
  });

  it('shows a plugin whose file changed as off, says so, and turns the new file on, not the old one, when ticked', async () => {
    const preferences = new Preferences();
    preferences.set({ plugins: [{ id: 'age', hash: hashOf('9') }] });
    await open({ plugins: [age] }, preferences);

    expect(box('File age')).not.toBeChecked();
    expect(screen.getByText('This plugin file has changed since you enabled it. Tick it to turn the new file on.')).toBeInTheDocument();

    await fireEvent.click(box('File age'));

    expect(preferences.value.plugins).toEqual([{ id: 'age', hash: hashOf('a') }]);
    expect(screen.queryByText(/has changed since you enabled it/)).toBeNull();
  });

  it('shows the problem of a file that cannot be turned on, and does not let it be ticked', async () => {
    const broken = pluginInfo('', { hash: '', file: 'big.wasm', name: '', version: '', label: '', problem: 'the file is too big to be a plugin' });
    const clash = pluginInfo('twin', { problem: 'two plugins have the id twin; remove one' });
    await open({ plugins: [broken, clash] });

    expect(screen.getByText('the file is too big to be a plugin')).toBeInTheDocument();
    expect(screen.getByText('two plugins have the id twin; remove one')).toBeInTheDocument();
    expect(screen.getAllByRole('checkbox').every((checkbox) => (checkbox as HTMLInputElement).disabled)).toBe(true);
    expect(screen.getByText('File big.wasm')).toBeInTheDocument();
    expect(screen.getAllByText(/SHA-256/)).toHaveLength(1); // the file that was too big has none
  });

  it('says plugins are not available when they cannot run here, and lets none be ticked', async () => {
    await open({ plugins: [age], available: false, note: 'the plugins folder was cut short' });

    expect(screen.getByText('Plugins are not available on this system.')).toBeInTheDocument();
    expect(screen.getByText('the plugins folder was cut short')).toBeInTheDocument();
    expect(box('File age')).toBeDisabled();
  });

  it('lets a plugin that is on be turned off even when it can no longer run', async () => {
    const preferences = new Preferences();
    preferences.set({ plugins: [{ id: 'age', hash: hashOf('a') }] });
    await open({ plugins: [{ ...age, problem: 'the plugin failed' }], available: false }, preferences);

    expect(box('File age')).toBeChecked();
    await fireEvent.click(box('File age'));

    expect(preferences.value.plugins).toEqual([]);
  });

  it('says so when the folder holds no plugin file', async () => {
    await open({ plugins: [] });

    expect(screen.getByText(/No plugin files yet/)).toBeInTheDocument();
  });

  it('says why the folder could not be listed', async () => {
    const backend = fakeBackend({ plugins_list: () => Promise.reject({ code: 'busy', message: 'the plugins are busy' }) });
    render(PluginSettings, { preferences: new Preferences(), ipc: backend.ipc });

    expect(await screen.findByRole('alert')).toHaveTextContent('the plugins are busy');
    expect(screen.queryByRole('checkbox')).toBeNull();
  });

  it('shows the text of a plugin as text, with what could mislead written out', async () => {
    await open({ plugins: [pluginInfo('x', { name: '<b>bold</b>‮evil', label: 'a‮b' })] });

    expect(screen.getByRole('checkbox', { name: /<b>bold<\/b>⟨U\+202E⟩evil/ })).toBeInTheDocument();
    expect(screen.getByText('Adds the column a⟨U+202E⟩b')).toBeInTheDocument();
    expect(document.querySelector('b')).toBeNull();
  });

  it('asks the app to add a plugin without sending a path, lists the folder again, and says the plugin is added but off', async () => {
    const world: PluginWorld = { plugins: [age], added: sizes };
    const { sent, preferences } = await open(world);
    const before = sent('plugins_list').length;

    await fireEvent.click(screen.getByRole('button', { name: 'Add plugin…' }));

    expect(await screen.findByText('Added Sizes. Tick it to turn it on.')).toBeInTheDocument();
    expect(sent('plugins_add')).toEqual([undefined]);
    expect(sent('plugins_list').length).toBe(before + 1);
    expect(preferences.value.plugins).toEqual([]);
  });

  it('lists the folder again after the add even when a listing was out that read the folder before the copy', async () => {
    const files = [age];
    const lists: ((value: unknown) => void)[] = [];
    const { ipc, invoke } = fakeBackend({
      plugins_list: (() => {
        const snapshot = { available: true, plugins: [...files] };
        return new Promise((resolve) => lists.push(() => resolve(snapshot)));
      }) as never,
      plugins_add: (() => {
        files.push(sizes);
        return sizes;
      }) as never,
    });
    render(PluginSettings, { preferences: new Preferences(), ipc });
    await waitFor(() => expect(lists).toHaveLength(1)); // the first listing is out, and has read the folder without the new file

    await fireEvent.click(screen.getByRole('button', { name: 'Add plugin…' }));
    await waitFor(() => expect(invoke.mock.calls.some(([name]) => name === 'plugins_add')).toBe(true));
    lists[0](undefined);
    await waitFor(() => expect(lists).toHaveLength(2)); // a new one that starts after the add
    lists[1](undefined);

    expect(await screen.findByRole('checkbox', { name: /Sizes/ })).toBeInTheDocument();
    expect(await screen.findByText('Added Sizes. Tick it to turn it on.')).toBeInTheDocument();
  });

  it('says nothing when the picker is cancelled, and shows why an added file is refused', async () => {
    const { sent } = await open();
    await fireEvent.click(screen.getByRole('button', { name: 'Add plugin…' }));
    await waitFor(() => expect(sent('plugins_add')).toHaveLength(1));
    expect(screen.queryByRole('status')).toBeNull();
    expect(screen.queryByRole('alert')).toBeNull();

    const refusing = fakeBackend({
      ...pluginAnswers({ plugins: [] }),
      plugins_add: () => Promise.reject({ code: 'invalidInput', message: 'this file is not a Pairpane plugin' }),
    });
    render(PluginSettings, { preferences: new Preferences(), ipc: refusing.ipc });
    await fireEvent.click(screen.getAllByRole('button', { name: 'Add plugin…' })[1]);

    expect(await screen.findByRole('alert')).toHaveTextContent('this file is not a Pairpane plugin');
  });

  it('opens the plugins folder, asking the app without a path', async () => {
    const { sent } = await open();

    await fireEvent.click(screen.getByRole('button', { name: 'Open plugins folder' }));

    await waitFor(() => expect(sent('plugins_open_folder')).toEqual([undefined]));
  });

  it('says it runs in a sandbox, and that a plugin is off until it is turned on', async () => {
    await open();

    expect(screen.getByText(/runs in a sandbox/)).toBeInTheDocument();
    expect(screen.getByText(/It stays off until you turn it on/)).toBeInTheDocument();
  });
});

describe('the Plugins section of the settings', () => {
  it('is a group of the settings dialog when the app is there to ask, and left out otherwise', async () => {
    const backend = fakeBackend(pluginAnswers({ plugins: [age] }));
    const { unmount } = render(SettingsDialog, { preferences: new Preferences(), onEditSettings: vi.fn(), onClose: vi.fn() });
    expect(screen.queryByRole('group', { name: 'Plugins' })).toBeNull();
    unmount();

    render(SettingsDialog, { preferences: new Preferences(), ipc: backend.ipc, onEditSettings: vi.fn(), onClose: vi.fn() });

    expect(await within(screen.getByRole('group', { name: 'Plugins' })).findByRole('checkbox', { name: /File age/ })).not.toBeChecked();
  });
});
