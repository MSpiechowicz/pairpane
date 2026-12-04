import { render } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { describe, expect, it, vi } from 'vitest';

import type { PluginRef } from '$lib/ipc/bindings/PluginRef';
import { Preferences } from '$lib/shell/preferences.svelte';

import { fakeBackend } from '../../../tests/panes';
import { archiveInfo, hashOf, pluginAnswers, type PluginWorld, pluginInfo, viewerInfo } from '../../../tests/plugins';
import WatchHost from '../../../tests/WatchHost.svelte';
import { followPlugins, PluginCatalog } from './catalog.svelte';

const age = pluginInfo('age', { label: 'Age', width: 80, name: 'File age' });
const words = pluginInfo('words', { label: 'Words', width: 120 });
const refOf = ({ id, hash }: { id: string; hash: string }): PluginRef => ({ id, hash });

/** A backend with these plugin files; what it was asked is in `asked`. */
function backend(world: PluginWorld = { plugins: [age, words] }) {
  const fake = fakeBackend(pluginAnswers(world));
  const asked = () => fake.invoke.mock.calls.map(([command]) => command);
  const calls = (command: string) => fake.invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);

  return { ...fake, asked, calls };
}

describe('PluginCatalog', () => {
  it('lists the plugins folder, and has a column for each plugin that is turned on, in the order they were turned on', async () => {
    const { ipc } = backend();
    const catalog = new PluginCatalog();

    await catalog.load(ipc);
    expect(catalog.list?.plugins.map((plugin) => plugin.id)).toEqual(['age', 'words']);
    expect(catalog.columns).toEqual([]);

    await catalog.follow(ipc, [refOf(words), refOf(age)]);

    expect(catalog.columns).toEqual([
      { column: 'plugin:words', label: 'Words', width: 120, plugin: refOf(words), name: 'Plugin words' },
      { column: 'plugin:age', label: 'Age', width: 80, plugin: refOf(age), name: 'File age' },
    ]);
    expect(catalog.refOf('plugin:age')).toEqual(refOf(age));
    expect(catalog.refOf('plugin:other')).toBeUndefined();
  });

  it('has no column for a plugin the backend did not agree to run (gone, changed since, or with a problem)', async () => {
    const broken = pluginInfo('broken', { problem: 'the plugin asks for access the app does not give' });
    const { ipc } = backend({ plugins: [age, broken] });
    const catalog = new PluginCatalog();

    await catalog.load(ipc);
    await catalog.follow(ipc, [{ id: 'age', hash: hashOf('9') }, refOf(broken), { id: 'gone', hash: hashOf('3') }]);

    expect(catalog.enabled).toEqual([]);
    expect(catalog.columns).toEqual([]);
  });

  it('drops a column when the list shows the plugin file changed since it was turned on', async () => {
    const { ipc } = backend();
    const catalog = new PluginCatalog();
    await catalog.load(ipc);
    await catalog.follow(ipc, [refOf(age)]);
    expect(catalog.columns).toHaveLength(1);

    catalog.list = { available: true, plugins: [{ ...age, hash: hashOf('7') }] };

    expect(catalog.columns).toEqual([]);
  });

  it('has none when plugins cannot run on this system', async () => {
    const { ipc } = backend({ plugins: [age], available: false });
    const catalog = new PluginCatalog();

    await catalog.load(ipc);
    await catalog.follow(ipc, [refOf(age)]);

    expect(catalog.list?.available).toBe(false);
    expect(catalog.columns).toEqual([]);
  });

  it('shows why the folder could not be listed, and nothing of a list that is not one', async () => {
    const catalog = new PluginCatalog();
    const refused = { invoke: vi.fn().mockRejectedValue({ code: 'busy', message: 'the plugins are busy' }) };

    await catalog.load(refused as never);
    expect(catalog.failure).toBe('the plugins are busy');
    expect(catalog.list).toBeUndefined();

    await catalog.load({ invoke: vi.fn().mockResolvedValue(null) } as never);
    expect(catalog.failure).toBe('The plugins cannot be listed.');

    await catalog.load(backend().ipc);
    expect(catalog.failure).toBeUndefined();
    expect(catalog.list?.plugins).toHaveLength(2);
  });

  it('asks the backend nothing while no plugin is turned on and none runs', async () => {
    const { ipc, asked } = backend();
    const catalog = new PluginCatalog();

    await catalog.follow(ipc, []);

    expect(asked()).toEqual([]);
  });

  it('lists the folder once and then tells the backend the set, again only when it changes', async () => {
    const { ipc, asked, calls } = backend();
    const catalog = new PluginCatalog();

    await catalog.follow(ipc, [refOf(age)]);
    await catalog.follow(ipc, [refOf(age)]);
    expect(asked()).toEqual(['plugins_list', 'plugins_enable']);
    expect(catalog.columns.map((column) => column.column)).toEqual(['plugin:age']);

    await catalog.follow(ipc, [refOf(age), refOf(words)]);
    expect(asked()).toEqual(['plugins_list', 'plugins_enable', 'plugins_enable']);
    expect(calls('plugins_enable')).toEqual([{ enabled: [refOf(age)] }, { enabled: [refOf(age), refOf(words)] }]);

    await catalog.follow(ipc, []);
    expect(calls('plugins_enable').at(-1)).toEqual({ enabled: [] });
    expect(catalog.columns).toEqual([]);
  });

  it('sends the set again after each listing, which may have turned plugins off in the backend', async () => {
    const { ipc, calls } = backend();
    const catalog = new PluginCatalog();
    await catalog.follow(ipc, [refOf(age)]);
    expect(calls('plugins_enable')).toHaveLength(1);

    await catalog.load(ipc);
    await catalog.retry(ipc);

    expect(calls('plugins_enable')).toEqual([{ enabled: [refOf(age)] }, { enabled: [refOf(age)] }]);
    expect(catalog.columns.map((column) => column.column)).toEqual(['plugin:age']);
  });

  it('keeps the list it has, and its columns, when listing the folder again fails or answers with something else', async () => {
    const { ipc } = backend();
    const catalog = new PluginCatalog();
    await catalog.follow(ipc, [refOf(age)]);
    expect(catalog.columns).toHaveLength(1);

    expect(await catalog.load({ invoke: vi.fn().mockRejectedValue({ code: 'busy', message: 'the plugins are busy' }) } as never)).toBe(false);
    expect(catalog.failure).toBe('the plugins are busy');
    expect(catalog.columns.map((column) => column.column)).toEqual(['plugin:age']);

    await catalog.load({ invoke: vi.fn().mockResolvedValue(null) } as never);
    expect(catalog.failure).toBe('The plugins cannot be listed.');
    expect(catalog.list?.plugins).toHaveLength(2);
    expect(catalog.columns).toHaveLength(1);

    expect(await catalog.load(ipc)).toBe(true);
    expect(catalog.failure).toBeUndefined();
  });

  it('sends one set at a time: a choice made while one is out is sent after it, with the latest refs, and the answer in between is not shown', async () => {
    const releases: ((value: PluginRef[]) => void)[] = [];
    const { ipc, invoke } = fakeBackend({
      ...pluginAnswers({ plugins: [age, words] }),
      plugins_enable: (({ enabled }: { enabled: PluginRef[] }) => new Promise((resolve) => releases.push(() => resolve(enabled)))) as never,
    });
    const sent = () => invoke.mock.calls.filter(([name]) => name === 'plugins_enable').map(([, args]) => (args as unknown as { enabled: PluginRef[] }).enabled.map((ref) => ref.id));
    const catalog = new PluginCatalog();

    const first = catalog.follow(ipc, [refOf(age)]);
    await vi.waitFor(() => expect(releases).toHaveLength(1));
    const second = catalog.follow(ipc, [refOf(age), refOf(words)]);
    const third = catalog.follow(ipc, [refOf(words)]);
    await Promise.resolve();
    expect(sent()).toEqual([['age']]); // nothing is sent twice, nor before the one out is answered

    releases[0]([refOf(age)]);
    await vi.waitFor(() => expect(releases).toHaveLength(2));
    expect(catalog.enabled).toEqual([]); // the answer for [age] is out of date and not shown
    expect(sent()).toEqual([['age'], ['words']]); // one more, with the latest

    releases[1]([refOf(words)]);
    await Promise.all([first, second, third]);

    expect(catalog.enabled).toEqual([refOf(words)]);
    expect(sent()).toHaveLength(2);
  });

  it('has nothing running when the backend refuses the set, and asks again later (not in a loop)', async () => {
    vi.useFakeTimers();
    try {
      let failing = true;
      const { ipc, invoke } = fakeBackend({
        ...pluginAnswers({ plugins: [age] }),
        plugins_enable: (({ enabled }: { enabled: PluginRef[] }) => (failing ? Promise.reject({ code: 'busy', message: 'busy' }) : enabled)) as never,
      });
      const catalog = new PluginCatalog();
      const enables = () => invoke.mock.calls.filter(([name]) => name === 'plugins_enable').length;

      await catalog.follow(ipc, [refOf(age)]);
      expect(catalog.columns).toEqual([]);
      expect(enables()).toBe(1);

      await vi.advanceTimersByTimeAsync(2000);
      expect(enables()).toBe(1);
      await vi.advanceTimersByTimeAsync(1000);
      expect(enables()).toBe(2); // the wait doubles each time
      await vi.advanceTimersByTimeAsync(5000);
      expect(enables()).toBe(2);

      failing = false;
      await vi.advanceTimersByTimeAsync(2000);
      expect(catalog.columns.map((column) => column.column)).toEqual(['plugin:age']);

      await vi.advanceTimersByTimeAsync(10 * 60_000);
      expect(enables()).toBe(3);
    } finally {
      vi.useRealTimers();
    }
  });

  it('sends nothing before the folder is listed, and when listing fails the set is sent once a later try lists it', async () => {
    vi.useFakeTimers();
    try {
      let failing = true;
      const { ipc, asked } = (() => {
        const fake = fakeBackend({
          ...pluginAnswers({ plugins: [age] }),
          plugins_list: (() => (failing ? Promise.reject({ code: 'busy', message: 'busy' }) : { available: true, plugins: [age] })) as never,
        });
        return { ...fake, asked: () => fake.invoke.mock.calls.map(([command]) => command) };
      })();
      const catalog = new PluginCatalog();

      await catalog.follow(ipc, [refOf(age)]);
      expect(asked()).toEqual(['plugins_list']); // the backend, with no listing, would have agreed to none
      expect(catalog.columns).toEqual([]);

      failing = false;
      await vi.advanceTimersByTimeAsync(3000);

      expect(asked()).toEqual(['plugins_list', 'plugins_list', 'plugins_enable']);
      expect(catalog.columns.map((column) => column.column)).toEqual(['plugin:age']);
      expect(catalog.failure).toBeUndefined();

      await vi.advanceTimersByTimeAsync(10 * 60_000);
      expect(asked()).toHaveLength(3); // nothing more is asked once all is as the user chose
    } finally {
      vi.useRealTimers();
    }
  });

  it('tries again when the settings page is opened (retry), and has no timer when no plugin is turned on', async () => {
    vi.useFakeTimers();
    try {
      const { ipc, asked } = (() => {
        const fake = fakeBackend(pluginAnswers({ plugins: [age] }));
        return { ...fake, asked: () => fake.invoke.mock.calls.map(([command]) => command) };
      })();
      const catalog = new PluginCatalog();
      await catalog.follow(ipc, []);
      await catalog.retry(ipc);
      await vi.advanceTimersByTimeAsync(10 * 60_000);
      expect(asked()).toEqual([]);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it('lists again after the one that is out when asked for a fresh listing, once for any number of asks', async () => {
    const releases: ((value: unknown) => void)[] = [];
    const folder = { available: true, plugins: [age] as ReturnType<typeof pluginInfo>[] };
    const { ipc, invoke } = fakeBackend({
      plugins_list: (() => {
        const snapshot = { ...folder, plugins: [...folder.plugins] };
        return new Promise((resolve) => releases.push(() => resolve(snapshot)));
      }) as never,
    });
    const catalog = new PluginCatalog();

    const stale = catalog.load(ipc);
    folder.plugins.push(words);
    const fresh = catalog.refresh(ipc);
    const again = catalog.refresh(ipc);
    expect(invoke).toHaveBeenCalledTimes(1);

    releases[0](undefined);
    await stale;
    expect(catalog.list?.plugins).toHaveLength(1);
    await vi.waitFor(() => expect(releases).toHaveLength(2));
    releases[1](undefined);
    await Promise.all([fresh, again]);

    expect(catalog.list?.plugins.map((plugin) => plugin.id)).toEqual(['age', 'words']);
    expect(invoke).toHaveBeenCalledTimes(2);
  });
});

describe('PluginCatalog: viewers', () => {
  const pictures = viewerInfo('pictures', ['ppm', 'pgm'], { label: 'Picture', name: 'Netpbm' });
  const archives = viewerInfo('archives', ['gz', 'tar.gz']);
  const MIB = 1024 * 1024;

  async function turnedOn(...plugins: ReturnType<typeof pluginInfo>[]) {
    const { ipc } = backend({ plugins });
    const catalog = new PluginCatalog();
    await catalog.load(ipc);
    await catalog.follow(ipc, plugins.map(refOf));

    return catalog;
  }

  it('a viewer that is turned on is a viewer, and never a column; a column is not a viewer', async () => {
    const catalog = await turnedOn(age, pictures);

    expect(catalog.columns.map((column) => column.column)).toEqual(['plugin:age']);
    expect(catalog.refOf('plugin:pictures')).toBeUndefined();
    expect(catalog.viewers).toEqual([
      { id: 'pictures', label: 'Picture', name: 'Netpbm', extensions: ['ppm', 'pgm'], plugin: refOf(pictures) },
    ]);
  });

  it('has no viewer for one that is off, changed since it was turned on, or has a problem', async () => {
    const broken = viewerInfo('broken', ['ppm'], { problem: 'the plugin asks for access the app does not give' });
    const { ipc } = backend({ plugins: [pictures, broken] });
    const catalog = new PluginCatalog();
    await catalog.load(ipc);

    expect(catalog.viewers).toEqual([]);
    await catalog.follow(ipc, [{ id: 'pictures', hash: hashOf('9') }, refOf(broken)]);
    expect(catalog.viewers).toEqual([]);
  });

  it('offers the viewer whose extension matches the name, and none for another name', async () => {
    const catalog = await turnedOn(pictures);

    expect(catalog.viewerFor('Cat.PPM', 10)?.plugin).toEqual(refOf(pictures));
    expect(catalog.viewerFor('cat.png', 10)).toBeUndefined();
    expect(catalog.viewerFor('.ppm', 10)).toBeUndefined();
  });

  it('offers none for a file over 64 MiB, and one for a file of exactly 64 MiB', async () => {
    const catalog = await turnedOn(pictures);

    expect(catalog.viewerFor('a.ppm', 64 * MIB)).toBeDefined();
    expect(catalog.viewerFor('a.ppm', 64 * MIB + 1)).toBeUndefined();
  });

  it('chooses by the longest extension, then by the lowest id', async () => {
    const same = viewerInfo('aaa', ['gz']);
    const catalog = await turnedOn(archives, same);

    expect(catalog.viewerFor('x.tar.gz', 1)?.id).toBe('archives');
    expect(catalog.viewerFor('x.gz', 1)?.id).toBe('aaa');
  });
});

describe('PluginCatalog: archives', () => {
  const ar = archiveInfo('ar', ['a', 'lib.a'], { label: 'Unix archive', name: 'Ar' });
  const MIB = 1024 * 1024;

  async function turnedOn(...plugins: ReturnType<typeof pluginInfo>[]) {
    const { ipc } = backend({ plugins });
    const catalog = new PluginCatalog();
    await catalog.load(ipc);
    await catalog.follow(ipc, plugins.map(refOf));

    return catalog;
  }

  it('an archive plugin that is turned on is an archive plugin, and never a column or a viewer', async () => {
    const catalog = await turnedOn(age, ar);

    expect(catalog.columns.map((column) => column.column)).toEqual(['plugin:age']);
    expect(catalog.viewers).toEqual([]);
    expect(catalog.archives).toEqual([{ id: 'ar', label: 'Unix archive', name: 'Ar', extensions: ['a', 'lib.a'], plugin: refOf(ar) }]);
  });

  it('has none for one that is off or changed since it was turned on', async () => {
    const { ipc } = backend({ plugins: [ar] });
    const catalog = new PluginCatalog();
    await catalog.load(ipc);

    expect(catalog.archives).toEqual([]);
    expect(catalog.archiveFor('x.a', 1)).toBeUndefined();
    await catalog.follow(ipc, [{ id: 'ar', hash: hashOf('9') }]);
    expect(catalog.archives).toEqual([]);
  });

  it('offers the plugin whose extension matches the name, and none for another name', async () => {
    const catalog = await turnedOn(ar);

    expect(catalog.archiveFor('Libc.A', 10)?.plugin).toEqual(refOf(ar));
    expect(catalog.archiveFor('libc.b', 10)).toBeUndefined();
    expect(catalog.archiveFor('.a', 10)).toBeUndefined();
  });

  it('offers none for an archive over 64 MiB, and one of exactly 64 MiB', async () => {
    const catalog = await turnedOn(ar);

    expect(catalog.archiveFor('x.a', 64 * MIB)).toBeDefined();
    expect(catalog.archiveFor('x.a', 64 * MIB + 1)).toBeUndefined();
  });

  it('chooses by the longest extension, then by the lowest id', async () => {
    const catalog = await turnedOn(ar, archiveInfo('aaa', ['a']));

    expect(catalog.archiveFor('x.lib.a', 1)?.id).toBe('ar');
    expect(catalog.archiveFor('x.a', 1)?.id).toBe('aaa');
  });

  it('never offers a name a built-in archive kind has', async () => {
    const catalog = await turnedOn(archiveInfo('zippy', ['zip', 'tar.gz', 'x']));

    expect(catalog.archiveFor('a.zip', 1)).toBeUndefined();
    expect(catalog.archiveFor('a.TAR.GZ', 1)).toBeUndefined();
    expect(catalog.archiveFor('a.x', 1)?.id).toBe('zippy');
  });
});

describe('followPlugins', () => {
  it('follows the plugins the user turned on: nothing is asked until one is, then the list and the set', async () => {
    const { ipc, asked, calls } = backend();
    const preferences = new Preferences();
    const catalog = new PluginCatalog();
    render(WatchHost, { start: () => followPlugins(ipc, preferences, catalog) });
    flushSync();

    preferences.set({ showExt: false });
    flushSync();
    expect(asked()).toEqual([]);

    preferences.set({ plugins: [refOf(age)] });
    flushSync();
    await vi.waitFor(() => expect(catalog.columns).toHaveLength(1));
    expect(asked()).toEqual(['plugins_list', 'plugins_enable']);

    preferences.set({ plugins: [] });
    flushSync();
    await vi.waitFor(() => expect(catalog.columns).toHaveLength(0));
    expect(calls('plugins_enable').at(-1)).toEqual({ enabled: [] });
  });

  it('asks for the plugins that were turned on in an earlier session as soon as they are restored', async () => {
    const { ipc, calls } = backend();
    const preferences = new Preferences();
    const catalog = new PluginCatalog();
    render(WatchHost, { start: () => followPlugins(ipc, preferences, catalog) });
    flushSync();

    preferences.restore({ plugins: [refOf(words)] });
    flushSync();

    await vi.waitFor(() => expect(catalog.columns.map((column) => column.label)).toEqual(['Words']));
    expect(calls('plugins_enable')).toEqual([{ enabled: [refOf(words)] }]);
  });
});
