import { fireEvent, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { PluginInfo } from '$lib/ipc/bindings/PluginInfo';
import type { PluginRef } from '$lib/ipc/bindings/PluginRef';
import { PaneTabs } from '$lib/panes/tabs.svelte';
import { pluginCatalog } from '$lib/plugins/catalog.svelte';

import { mountPane } from '../../../tests/pane';
import { arrive, entry, fakeBackend } from '../../../tests/panes';
import { hashOf, pluginAnswers, pluginInfo, type PluginWorld } from '../../../tests/plugins';
import { settle } from '../../../tests/thumbs';

const age = pluginInfo('age', { name: 'File age', label: 'Age', width: 90 });
const ref = ({ id, hash }: PluginInfo): PluginRef => ({ id, hash });

const SAMPLE = [entry('sub', 'dir'), entry('a.txt'), entry('b.txt'), entry('c.txt')];
const DAYS: Record<string, number | null> = { 'a.txt': 30, 'b.txt': 4, 'c.txt': null };

/** What the plugin says of a file: its age in days, nothing for a file it has no value for. */
const days: PluginWorld['value'] = (name) => (DAYS[name] === null || DAYS[name] === undefined ? null : { text: `${DAYS[name]} days`, sort: DAYS[name] });

/** A pane in the detailed layout over `/docs` (so row 0 is `..`); the plugin `age` is turned on when `on` is. */
async function shown(world: PluginWorld = { plugins: [age], value: days }, on: PluginInfo[] = [age], layout: 'detailed' | 'brief' | 'thumbnails' = 'detailed') {
  const backend = fakeBackend(pluginAnswers(world));
  pluginCatalog.list = { available: true, plugins: world.plugins ?? [] };
  pluginCatalog.enabled = on.map(ref);
  const tabs = new PaneTabs(backend.ipc, 'left');
  await tabs.view.listing.open('/docs');
  arrive(backend.last(), '/docs', SAMPLE);
  tabs.view.layout = layout;
  await mountPane(backend, tabs);

  return { backend, tabs, view: tabs.view };
}

const asks = (backend: ReturnType<typeof fakeBackend>) =>
  backend.invoke.mock.calls.filter(([name]) => name === 'columns_plugin').map(([, args]) => args as unknown as Record<string, unknown>);
const headers = () => within(screen.getByRole('group', { name: 'Sort by' })).getAllByRole('button').map((button) => /^\w+/.exec(button.textContent ?? '')?.[0]);
const cells = () => [...document.querySelectorAll<HTMLElement>('.row .pl')];
const rowNames = () => [...document.querySelectorAll('.row')].map((row) => row.querySelector('.nm')?.textContent);

beforeEach(() => {
  pluginCatalog.list = undefined;
  pluginCatalog.enabled = [];
});

afterEach(() => {
  pluginCatalog.list = undefined;
  pluginCatalog.enabled = [];
  vi.restoreAllMocks();
});

describe('Pane: the column of a plugin', () => {
  it('has no column and asks for nothing while no plugin is turned on', async () => {
    const { backend } = await shown({ plugins: [age], value: days }, []);
    await settle();

    expect(headers()).toEqual(['Name', 'Ext', 'Size', 'Modified']);
    expect(cells()).toHaveLength(0);
    expect(asks(backend)).toEqual([]);
  });

  it('adds the column after the others, titled by the plugin, with its width in the grid and its name as the tooltip', async () => {
    await shown();
    await settle();

    expect(headers()).toEqual(['Name', 'Ext', 'Size', 'Modified', 'Age']);
    expect(screen.getByRole('button', { name: 'Age' })).toHaveAttribute('title', 'From plugin File age');
    expect((document.querySelector('.pane') as HTMLElement).style.getPropertyValue('--cols-full')).toBe('20px minmax(0, 1fr) 48px 74px 118px 90px');
    expect((document.querySelector('.pane') as HTMLElement).style.getPropertyValue('--cols-narrow')).toBe('20px minmax(0, 1fr) 74px');
    expect(document.querySelector('.head .pl')).not.toBeNull(); // the narrow layout hides these
  });

  it('asks the plugin for the files in view, a folder at a time and without a path of its own, and fills the cells in', async () => {
    const { backend } = await shown();
    await settle();

    expect(asks(backend)).toEqual([{ path: '/docs', names: ['a.txt', 'b.txt', 'c.txt'], plugin: ref(age) }]);
    // The rows sub, a.txt, b.txt and c.txt (`..` has no cells): a folder has no value, nor has a file the plugin has none for.
    expect(cells().map((cell) => cell.textContent)).toEqual(['', '30 days', '4 days', '']);
    expect(cells()[1]).toHaveAttribute('title', '30 days');
  });

  it('sorts by what the plugin gave from its header, the files it gave nothing for last, folders on top', async () => {
    await shown();
    await settle();

    await fireEvent.click(screen.getByRole('button', { name: 'Age' }));
    expect(rowNames()).toEqual(['..', 'sub', 'b.txt', 'a.txt', 'c.txt']);
    expect(screen.getByRole('button', { name: /Age\s*sorted ascending/ })).toBeInTheDocument();

    await fireEvent.click(screen.getByRole('button', { name: /Age/ }));
    expect(rowNames()).toEqual(['..', 'sub', 'a.txt', 'b.txt', 'c.txt']);
  });

  it('shows a dash with the reason for a file the plugin failed on', async () => {
    await shown({ plugins: [age], value: (name) => (name === 'a.txt' ? { problem: 'the plugin took too long' } : null) });
    await settle();

    expect(cells()[1]).toHaveTextContent('–');
    expect(cells()[1]).toHaveAttribute('title', 'the plugin took too long');
  });

  it('writes out what could mislead in the text of a plugin, and shows it as text', async () => {
    await shown({ plugins: [age], value: (name) => (name === 'a.txt' ? { text: '<i>x</i>‮' } : null) });
    await settle();

    expect(cells()[1]).toHaveTextContent('<i>x</i>⟨U+202E⟩');
    expect(document.querySelector('.row i')).toBeNull();
  });

  it('asks for nothing in the brief and thumbnails layouts, and shows no column in them', async () => {
    const { backend, view } = await shown(undefined, undefined, 'brief');
    await settle();

    expect(asks(backend)).toEqual([]);
    expect(cells()).toHaveLength(0);
    view.layout = 'thumbnails';
    await settle();
    expect(asks(backend)).toEqual([]);

    view.layout = 'detailed';
    await settle();
    expect(asks(backend)).toHaveLength(1);
  });

  it('goes with the plugin when it is turned off, and asks nothing more', async () => {
    const { backend } = await shown();
    await settle();

    pluginCatalog.enabled = [];
    await settle();

    expect(headers()).toEqual(['Name', 'Ext', 'Size', 'Modified']);
    expect(cells()).toHaveLength(0);
    expect(asks(backend)).toHaveLength(1);
  });

  it('asks again with the new hash when the plugin file has changed and was turned on again', async () => {
    const { backend } = await shown();
    await settle();
    const newer = { ...age, hash: hashOf('z') };

    pluginCatalog.list = { available: true, plugins: [newer] };
    pluginCatalog.enabled = [ref(newer)];
    await settle();

    expect(asks(backend).map((ask) => ask.plugin)).toEqual([ref(age), ref(newer)]);
    expect(cells().map((cell) => cell.textContent)).toEqual(['', '30 days', '4 days', '']);
  });

  it('has a column for each plugin that is turned on, in the order they were turned on', async () => {
    const words = pluginInfo('words', { label: 'Words', width: 120 });
    const { backend } = await shown({ plugins: [age, words], value: (name, plugin) => ({ text: `${plugin.id}:${name}` }) }, [words, age]);
    await settle();

    expect(headers()).toEqual(['Name', 'Ext', 'Size', 'Modified', 'Words', 'Age']);
    expect((document.querySelector('.pane') as HTMLElement).style.getPropertyValue('--cols-full')).toBe('20px minmax(0, 1fr) 48px 74px 118px 120px 90px');
    expect(asks(backend).map((ask) => (ask.plugin as PluginRef).id)).toEqual(['words', 'age']);
    expect(cells().map((cell) => cell.textContent)).toEqual(['', '', 'words:a.txt', 'age:a.txt', 'words:b.txt', 'age:b.txt', 'words:c.txt', 'age:c.txt']);
  });
});
