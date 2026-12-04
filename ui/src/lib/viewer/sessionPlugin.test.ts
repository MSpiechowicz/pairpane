import { describe, expect, it, vi } from 'vitest';

import type { PluginView } from '$lib/ipc/bindings/PluginView';
import type { ViewKind } from '$lib/ipc/bindings/ViewKind';
import { ViewSession } from '$lib/viewer/session.svelte';

import { derivedOpened, NOTHING_TO_SHOW, turnOnPlugins, viewerInfo } from '../../../tests/plugins';
import { FakeFile, openedSession } from '../../../tests/view';

const MIB = 1024 * 1024;
const pictures = viewerInfo('pictures', ['ppm'], { label: 'Picture' });
const binary = (): ViewKind => ({ kind: 'binary' });

/** A session on a file called `name` of the kind `kind` says, with the backend's answers `extra`. */
const open = (name: string, kind: (name: string) => ViewKind = binary, extra = {}) =>
  openedSession(new FakeFile(Uint8Array.from([80, 54, 0, 1])), kind, extra, name);

const showsText = { view_plugin: () => ({ kind: 'text', opened: derivedOpened(50, 2) }) satisfies PluginView };
const failing = { view_plugin: () => Promise.reject(NOTHING_TO_SHOW) };

describe('ViewSession: what a viewer plugin adds', () => {
  it('offers the view of the plugin that is turned on for the name, and nothing for another name or without a plugin', async () => {
    const without = await open('a.ppm');
    expect(without.session.offer).toBeUndefined();

    turnOnPlugins(pictures);
    const { session } = await open('A.PPM');
    const other = (await open('a.png')).session;

    expect(session.offer?.label).toBe('Picture');
    expect(other.offer).toBeUndefined();
  });

  it('offers none for a file over 64 MiB (a file of 64 MiB gets one), and not for the output of a plugin', async () => {
    turnOnPlugins(pictures);
    const sized = (size: number) => ({
      view_open: ({ name }: { name: string }) => ({ ...derivedOpened(1, size), name, kind: binary() }),
    });
    const exact = await open('a.ppm', binary, sized(64 * MIB));
    const over = await open('a.ppm', binary, sized(64 * MIB + 1));
    const derived = new ViewSession(exact.backend.ipc, '/dir', 'a.ppm', undefined, undefined, undefined, derivedOpened(50));

    expect(exact.session.offer).toBeDefined();
    expect(over.session.offer).toBeUndefined();
    expect(over.session.modes).toEqual(['text', 'hex']);
    expect(over.session.shown).toBe('hex');
    expect(derived.status).toBe('ready');
    expect(derived.offer).toBeUndefined();
    expect(derived.modes).toEqual(['text', 'hex']);
  });

  it('adds the plugin mode after the others, for any kind, and shows the plugin in that mode', async () => {
    turnOnPlugins(pictures);
    const text = (await open('a.ppm', () => ({ kind: 'text' }), showsText)).session;
    const archive = (await open('a.ppm', () => ({ kind: 'archive', format: 'zip' }), showsText)).session;

    expect(text.modes).toEqual(['text', 'hex', 'plugin']);
    expect(archive.modes).toEqual(['auto', 'text', 'hex', 'plugin']);
    expect([text.shown, archive.shown]).toEqual(['text', 'preview']);

    text.mode = 'plugin';
    archive.mode = 'plugin';

    expect([text.shown, archive.shown]).toEqual(['plugin', 'plugin']);
    expect([text.marked, text.decoded, archive.decoded]).toEqual(['plugin', false, false]);
  });

  it('shows what a plugin makes by default only for a binary file it is offered for', async () => {
    turnOnPlugins(pictures);

    expect((await open('a.ppm')).session.shown).toBe('plugin');
    expect((await open('a.ppm', () => ({ kind: 'text' }))).session.shown).toBe('text');
    expect((await open('a.ppm', () => ({ kind: 'image', mime: 'image/png' }))).session.shown).toBe('preview');
    expect((await open('a.dat')).session.shown).toBe('hex');
  });

  it('falls back to the bytes in the default view when the plugin has nothing to show, and says why when it is asked for', async () => {
    turnOnPlugins(pictures);
    const { session } = await open('a.ppm', binary, failing);
    expect(session.shown).toBe('plugin');

    session.openPlugin();
    await vi.waitFor(() => expect(session.shown).toBe('hex'));
    expect(session.marked).toBe('hex');

    session.mode = 'plugin';

    expect(session.shown).toBe('plugin');
    expect(session.plugin?.error).toBe(NOTHING_TO_SHOW.message);
  });

  it('starts the plugin once, however often the view is drawn, and wraps only a text it made', async () => {
    turnOnPlugins(pictures);
    const { session, sent } = await open('a.ppm', binary, showsText);
    expect(session.wrappable).toBe(false);

    session.openPlugin();
    session.openPlugin();
    await vi.waitFor(() => expect(session.plugin?.state).toBe('text'));

    expect(sent('view_plugin')).toEqual([{ session: 1, plugin: { id: 'pictures', hash: pictures.hash } }]);
    expect(session.wrappable).toBe(true);
    session.mode = 'hex';
    expect(session.wrappable).toBe(false);
  });

  it('closes what the plugin made with the session, and the session after it', async () => {
    turnOnPlugins(pictures);
    const { session, sent } = await open('a.ppm', binary, showsText);
    session.openPlugin();
    await vi.waitFor(() => expect(session.plugin?.state).toBe('text'));

    session.close();
    session.close();

    expect(sent('view_close')).toEqual([{ session: 50 }, { session: 1 }]);
  });

  it('is not given to a plugin once it is closed', async () => {
    turnOnPlugins(pictures);
    const { session, sent } = await open('a.ppm', binary, showsText);

    session.close();

    expect(session.openPlugin()).toBeUndefined();
    expect(sent('view_plugin')).toEqual([]);
  });
});
