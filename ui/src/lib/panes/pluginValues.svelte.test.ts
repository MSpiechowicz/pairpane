import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { PluginOutcome } from '$lib/ipc/bindings/PluginOutcome';
import type { PluginRef } from '$lib/ipc/bindings/PluginRef';
import type { Transport } from '$lib/ipc/transport';

import { hashOf } from '../../../tests/plugins';
import { refusal } from '../../../tests/thumbs';
import type { ExtraTarget, PluginWant } from './extras';
import { Extras } from './extras.svelte';
import { PLUGIN_BATCH } from './pluginValues.svelte';

const age: PluginRef = { id: 'age', hash: hashOf('a') };
const words: PluginRef = { id: 'words', hash: hashOf('b') };

const target = (name: string, folder = '/docs'): ExtraTarget => ({ key: `${folder}/${name}`, folder, name, picture: false });
const wanting = (plugin: PluginRef, ...list: ExtraTarget[]): PluginWant => ({ plugin, targets: list });
const wants = (...plugins: PluginWant[]) => ({ dimensions: [], checksums: [], plugins, git: [], reloads: 0 });
const named = (...list: string[]) => list.map((name) => target(name));

type Ask = { path: string; names: string[]; plugin: PluginRef };

/** An `Extras` whose backend answers `columns_plugin` as `answer` says; `asked` has what it was asked, in order. */
function world(answer: (ask: Ask) => unknown) {
  const asked: Ask[] = [];
  const invoke = vi.fn(async (command: string, ask: Ask) => {
    if (command !== 'columns_plugin') {
      return null;
    }

    asked.push(ask);
    return answer(ask);
  });
  const on = new Map<string, PluginRef>([
    ['plugin:age', age],
    ['plugin:words', words],
  ]);

  return { extras: new Extras({ invoke } as unknown as Transport, { pluginOf: (column) => on.get(column) }), asked };
}

const text = (extras: Extras, plugin: PluginRef, name: string) => extras.cells(target(name), undefined, [plugin]).plugins[0].text;

/** A request the test settles when it likes, by the folder it is for. */
const held = () => {
  const out = new Map<string, (value: unknown) => void>();
  return { out, answer: (path: string) => new Promise((resolve) => out.set(path, resolve)) };
};

/** Lets the answers that are ready be taken in. */
const settled = () => vi.advanceTimersByTimeAsync(0);

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe('Extras: the values of the plugins', () => {
  it('asks a plugin for the files of a folder in one request, and shows what it says of each, in the order of the names', async () => {
    const { extras, asked } = world(({ names }) => names.map((name) => (name === 'b.txt' ? null : { text: `${name.length} chars`, sort: name.length })));

    extras.want(wants(wanting(age, ...named('a.txt', 'b.txt', 'ccc.txt'))));
    expect(text(extras, age, 'a.txt')).toBe(''); // not answered yet
    await settled();

    expect(asked).toEqual([{ path: '/docs', names: ['a.txt', 'b.txt', 'ccc.txt'], plugin: age }]);
    expect(extras.cells(target('a.txt'), undefined, [age]).plugins[0]).toEqual({ text: '5 chars', tip: '5 chars' });
    expect(text(extras, age, 'b.txt')).toBe(''); // the plugin has no value for it
    expect(text(extras, age, 'ccc.txt')).toBe('7 chars');
  });

  it('has a cell for each plugin whose column is shown, and a sort key for the column of the plugin that is turned on', async () => {
    const { extras } = world(({ plugin, names }) => names.map((name) => ({ text: plugin.id, sort: plugin === age ? name.length : name })));

    extras.want(wants(wanting(age, target('a.txt')), wanting(words, target('a.txt'))));
    await settled();

    expect(extras.cells(target('a.txt'), undefined, [words, age]).plugins.map((cell) => cell.text)).toEqual(['words', 'age']);
    expect(extras.sortKey('plugin:age', target('a.txt'))).toBe(5);
    expect(extras.sortKey('plugin:words', target('a.txt'))).toBe('a.txt');
    expect(extras.sortKey('plugin:gone', target('a.txt'))).toBeUndefined();
    expect(extras.sortKey('plugin:age', target('other.txt'))).toBeUndefined(); // not answered yet
  });

  it('shows a dash with the reason for a file the plugin failed on, and sorts it by nothing', async () => {
    const { extras } = world(() => [{ problem: 'the plugin took too long' }]);

    extras.want(wants(wanting(age, target('a.txt'))));
    await settled();

    expect(extras.cells(target('a.txt'), undefined, [age]).plugins[0]).toEqual({ text: '–', tip: 'the plugin took too long' });
    expect(extras.sortKey('plugin:age', target('a.txt'))).toBeUndefined();
  });

  it(`asks for ${PLUGIN_BATCH} names at the most in a request`, async () => {
    const names = Array.from({ length: PLUGIN_BATCH + 6 }, (_, i) => `f${i}.txt`);
    const { extras, asked } = world(({ names: sent }) => sent.map(() => ({ text: 'x' })));

    extras.want(wants(wanting(age, ...names.map((name) => target(name)))));
    await settled();

    expect(asked.map((ask) => ask.names.length)).toEqual([PLUGIN_BATCH, 6]);
    expect(asked[1].names[0]).toBe(`f${PLUGIN_BATCH}.txt`);
  });

  it('keeps what the backend answered for and asks again for the files after them (the answer is the files it had time for)', async () => {
    const { extras, asked } = world(({ names }) => names.slice(0, 2).map((name) => ({ text: `read ${name}` })));

    extras.want(wants(wanting(age, ...named('a', 'b', 'c', 'd', 'e'))));
    await settled();

    expect(asked.map((ask) => ask.names)).toEqual([['a', 'b', 'c', 'd', 'e'], ['c', 'd', 'e'], ['e']]);
    expect(['a', 'b', 'c', 'd', 'e'].map((name) => text(extras, age, name))).toEqual(['read a', 'read b', 'read c', 'read d', 'read e']);
  });

  it('does not ask again in a loop when an answer holds nothing', async () => {
    const { extras, asked } = world(() => []);

    extras.want(wants(wanting(age, target('a'))));
    await settled();
    await vi.advanceTimersByTimeAsync(9_999);
    expect(asked).toHaveLength(1);

    await vi.advanceTimersByTimeAsync(1);
    expect(asked).toHaveLength(2);
  });

  it('makes a request for each plugin and folder, two at a time for all the plugins, and takes them turn about', async () => {
    const { out, answer } = held();
    const { extras, asked } = world(({ path, plugin }) => answer(`${plugin.id}${path}`));

    extras.want(wants(wanting(age, target('a', '/x'), target('b', '/y')), wanting(words, target('c', '/x'))));
    await settled();

    expect(asked.map(({ plugin, path }) => [plugin.id, path])).toEqual([['age', '/x'], ['words', '/x']]);

    out.get('age/x')?.([{ text: 'one' }]);
    await settled();

    expect(asked.map(({ plugin, path }) => [plugin.id, path])).toEqual([['age', '/x'], ['words', '/x'], ['age', '/y']]);
    expect(extras.cells(target('a', '/x'), undefined, [age]).plugins[0].text).toBe('one');
  });

  it('asks for a file again when the plugin file has changed (another hash), not before', async () => {
    const { extras, asked } = world(({ plugin }) => [{ text: plugin.hash.slice(0, 1) }]);
    const changed = { id: 'age', hash: hashOf('c') };

    extras.want(wants(wanting(age, target('a'))));
    await settled();
    extras.want(wants(wanting(age, target('a'))));
    await settled();
    expect(asked).toHaveLength(1);

    extras.want(wants(wanting(changed, target('a'))));
    await settled();

    expect(asked.map((ask) => ask.plugin)).toEqual([age, changed]);
    expect(text(extras, changed, 'a')).toBe('c');
    expect(text(extras, age, 'a')).toBe('a');
  });

  it('waits when the backend is busy, and then asks for the same names again', async () => {
    let refusals = 1;
    const { extras, asked } = world(() => {
      if (refusals > 0) {
        refusals -= 1;
        throw refusal('busy');
      }

      return [{ text: 'done' }];
    });

    extras.want(wants(wanting(age, target('a'))));
    await settled();
    expect(asked).toHaveLength(1);

    await vi.advanceTimersByTimeAsync(299);
    expect(asked).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);

    expect(asked).toHaveLength(2);
    expect(text(extras, age, 'a')).toBe('done');
  });

  it('keeps nothing when the call fails: the files wait about 10 seconds and are asked for again if still wanted', async () => {
    let failures = 1;
    const { extras, asked } = world(() => {
      if (failures > 0) {
        failures -= 1;
        throw refusal('io');
      }

      return [{ text: 'late' }];
    });

    extras.want(wants(wanting(age, target('a'))));
    await settled();
    expect(text(extras, age, 'a')).toBe('');

    extras.want(wants(wanting(age, target('a'))));
    await vi.advanceTimersByTimeAsync(9_999);
    expect(asked).toHaveLength(1);

    await vi.advanceTimersByTimeAsync(1);
    expect(asked).toHaveLength(2);
    expect(text(extras, age, 'a')).toBe('late');
  });

  it('drops what was queued and is no longer wanted, and asks for nothing when no plugin is wanted', async () => {
    const { out, answer } = held();
    const { extras, asked } = world(({ path }) => answer(path));
    const many = (folder: string) => wanting(age, target('a', folder));

    extras.want(wants(many('/1'), many('/2'), many('/3')));
    await settled();
    expect(asked.map((ask) => ask.path)).toEqual(['/1', '/2']);

    extras.want(wants(many('/2')));
    out.get('/1')?.([{ text: 'x' }] satisfies PluginOutcome[]);
    await settled();

    expect(asked.map((ask) => ask.path)).toEqual(['/1', '/2']); // /3 went from the queue
    extras.want(wants());
    out.get('/2')?.([{ text: 'y' }]);
    await settled();
    expect(asked).toHaveLength(2);
  });
});
