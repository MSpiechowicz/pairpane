import { describe, expect, it, vi } from 'vitest';

import type { PluginView } from '$lib/ipc/bindings/PluginView';

import { derivedOpened, pictureBytes, turnOnPlugins, viewerInfo } from '../../../tests/plugins';
import { FakeFile, openedSession } from '../../../tests/view';

const pictures = viewerInfo('pictures', ['ppm'], { label: 'Picture' });
const PICTURE = 60;

/** A binary file a viewer plugin is on for, with the backend's answers `extra`; the plugin is started. */
async function started(extra: Record<string, (args: never) => unknown>) {
  turnOnPlugins(pictures);
  const world = await openedSession(new FakeFile(Uint8Array.from([80, 54])), () => ({ kind: 'binary' }), extra, 'a.ppm');
  world.session.openPlugin();

  return { ...world, output: world.session.plugin! };
}

/** `view_bytes` that serves `bytes` as the session the plugin's picture is in. */
const serving = (bytes: Uint8Array) => ({
  view_bytes: (({ session, offset, length }: { session: number; offset: number; length: number }) =>
    (session === PICTURE ? bytes : new Uint8Array(2)).slice(offset, offset + length).buffer) as never,
});

const picture = (bytes: Uint8Array, width = 2, height = 1): { view_plugin: () => PluginView } & ReturnType<typeof serving> => ({
  view_plugin: () => ({ kind: 'image', opened: derivedOpened(PICTURE, bytes.length), width, height }),
  ...serving(bytes),
});

describe('PluginOutput', () => {
  it('asks the backend once, for the session and the plugin, and is working until it answers', async () => {
    const { output, sent } = await started({ view_plugin: () => new Promise(() => {}) });

    output.start();

    expect(output.state).toBe('working');
    expect(sent('view_plugin')).toEqual([{ session: 1, plugin: { id: 'pictures', hash: pictures.hash } }]);
  });

  it('adopts a text as a session of its own, which is read like any text file', async () => {
    const { output } = await started({ view_plugin: () => ({ kind: 'text', opened: derivedOpened(70, 5) }) });

    await vi.waitFor(() => expect(output.state).toBe('text'));

    expect(output.text?.id).toBe(70);
    expect(output.text?.status).toBe('ready');
    expect(output.text?.encoding).toBe('UTF-8');
    expect(output.text?.offer).toBeUndefined();
  });

  it('reads a picture whole, parses it, and closes the session that held it, not the file`s', async () => {
    const bytes = pictureBytes(2, 1, 7);
    const { output, sent } = await started(picture(bytes));

    await vi.waitFor(() => expect(output.state).toBe('image'));

    expect(output.image).toMatchObject({ width: 2, height: 1 });
    expect(Array.from(output.image!.pixels)).toEqual(Array(8).fill(7));
    expect(sent('view_bytes')).toEqual([{ session: PICTURE, offset: 0, length: bytes.length }]);
    expect(sent('view_close')).toEqual([{ session: PICTURE }]);
  });

  it.each([
    ['a header that is cut short', new Uint8Array(4)],
    ['a picture that does not fit its size', pictureBytes(2, 2).slice(0, 20)],
  ])('says so for %s, and still closes the session that held it', async (_why, bytes) => {
    const { output, sent } = await started(picture(bytes));

    await vi.waitFor(() => expect(output.state).toBe('failed'));

    expect(output.error).toMatch(/^The decoded image /);
    expect(output.image).toBeUndefined();
    expect(sent('view_close')).toEqual([{ session: PICTURE }]);
  });

  it('does not read a picture that is bigger than the biggest one a plugin may make', async () => {
    const { output, sent } = await started({
      view_plugin: () => ({ kind: 'image', opened: derivedOpened(PICTURE, 64 * 1024 * 1024 + 9), width: 1, height: 1 }),
    });

    await vi.waitFor(() => expect(output.state).toBe('failed'));

    expect(sent('view_bytes')).toEqual([]);
    expect(sent('view_close')).toEqual([{ session: PICTURE }]);
  });

  it('keeps the backend`s words when it refuses', async () => {
    const { output, sent } = await started({
      view_plugin: () => Promise.reject({ code: 'io', message: 'the plugin did not finish in time' }),
    });

    await vi.waitFor(() => expect(output.state).toBe('failed'));

    expect(output.error).toBe('the plugin did not finish in time');
    expect(sent('view_close')).toEqual([]);
  });

  it('asks again after a wait while the backend is busy', async () => {
    let asked = 0;
    const { output, sent } = await started({
      view_plugin: () => {
        asked += 1;
        return asked < 2 ? Promise.reject({ code: 'busy', message: 'busy' }) : { kind: 'text', opened: derivedOpened(70, 5) };
      },
    });

    await vi.waitFor(() => expect(output.state).toBe('text'));

    expect(sent('view_plugin')).toHaveLength(2);
  });

  it('is failed, with the backend`s word, when every try finds it busy', async () => {
    vi.useFakeTimers();
    try {
      const { output, sent } = await started({ view_plugin: () => Promise.reject({ code: 'busy', message: 'busy' }) });

      await vi.advanceTimersByTimeAsync(250 + 500 + 1000 + 2000 + 4000);

      expect(output.state).toBe('failed');
      expect(output.error).toBe('busy');
      expect(sent('view_plugin')).toHaveLength(6);
    } finally {
      vi.useRealTimers();
    }
  });

  it('closing stops it: a result that arrives later is closed at once and shows nothing', async () => {
    let answer: (view: PluginView) => void = () => {};
    const { output, sent } = await started({ view_plugin: () => new Promise((resolve) => (answer = resolve)) });

    output.close();
    answer({ kind: 'text', opened: derivedOpened(70, 5) });

    await vi.waitFor(() => expect(sent('view_close')).toEqual([{ session: 70 }]));
    expect(output.state).toBe('working');
    expect(output.text).toBeUndefined();
  });

  it('closing during the wait for a busy backend asks no more', async () => {
    vi.useFakeTimers();
    try {
      const { output, sent } = await started({ view_plugin: () => Promise.reject({ code: 'busy', message: 'busy' }) });
      expect(sent('view_plugin')).toHaveLength(1);

      output.close();
      await vi.advanceTimersByTimeAsync(10_000);

      expect(sent('view_plugin')).toHaveLength(1);
      expect(output.state).toBe('working');
    } finally {
      vi.useRealTimers();
    }
  });

  it('closing during the read of a picture stops reading and closes the session', async () => {
    let release: (bytes: ArrayBuffer) => void = () => {};
    const bytes = pictureBytes(2, 1);
    const { output, sent } = await started({
      ...picture(bytes),
      view_bytes: (() => new Promise<ArrayBuffer>((resolve) => (release = resolve))) as never,
    });
    await vi.waitFor(() => expect(sent('view_bytes')).toHaveLength(1));

    output.close();
    release(bytes.buffer as ArrayBuffer);

    await vi.waitFor(() => expect(sent('view_close')).toEqual([{ session: PICTURE }]));
    expect(output.image).toBeUndefined();
    expect(output.state).toBe('working');
  });

  it('closing lets go of the text it made', async () => {
    const { output, sent } = await started({ view_plugin: () => ({ kind: 'text', opened: derivedOpened(70, 5) }) });
    await vi.waitFor(() => expect(output.state).toBe('text'));

    output.close();

    expect(sent('view_close')).toEqual([{ session: 70 }]);
  });
});
