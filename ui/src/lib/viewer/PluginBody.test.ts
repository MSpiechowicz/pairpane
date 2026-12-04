import { render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { derivedOpened, NOTHING_TO_SHOW, pictureBytes, turnOnPlugins, viewerInfo } from '../../../tests/plugins';
import { FakeFile, openedSession } from '../../../tests/view';
import PluginBody from './PluginBody.svelte';

const pictures = viewerInfo('pictures', ['ppm']);
const OUT = 70;

/** A binary file a plugin is on for, with the backend's answers `extra`, drawn as the plugin view. */
async function open(extra: Record<string, (args: never) => unknown>) {
  turnOnPlugins(pictures);
  const world = await openedSession(new FakeFile(Uint8Array.from([80, 54])), () => ({ kind: 'binary' }), extra, 'a.ppm');
  const view = render(PluginBody, { session: world.session });

  return { ...world, view };
}

/** The answers of a plugin that makes this text. */
function makesText(text: string) {
  const out = new FakeFile(text);

  return {
    view_plugin: () => ({ kind: 'text', opened: derivedOpened(OUT, out.size) }),
    view_text: (({ query }: { query: Parameters<FakeFile['window']>[0] }) => out.window(query)) as never,
  };
}

describe('PluginBody', () => {
  it('says the plugin is working until it has made something', async () => {
    await open({ view_plugin: () => new Promise(() => {}) });

    expect(await screen.findByText('Working…')).toBeInTheDocument();
  });

  it('shows the text the plugin made with the text view, read from the session that holds it', async () => {
    const { sent } = await open(makesText('hello\nworld\n'));

    expect(await screen.findByText('hello')).toBeInTheDocument();
    expect(screen.getByText('world')).toBeInTheDocument();
    expect(screen.queryByText('Working…')).not.toBeInTheDocument();
    expect(sent('view_text')[0]).toMatchObject({ session: OUT, query: { encoding: 'UTF-8' } });
  });

  it('wraps the text as the session asks, and stops when it does not', async () => {
    const { session } = await open(makesText('hello\n'));
    const text = await screen.findByRole('textbox', { name: /^Text of/ });
    expect(text).toHaveAttribute('data-wrap', 'false');

    session.wrap = true;
    await vi.waitFor(() => expect(text).toHaveAttribute('data-wrap', 'true'));

    session.wrap = false;
    await vi.waitFor(() => expect(text).toHaveAttribute('data-wrap', 'false'));
  });

  it('shows why the plugin made nothing', async () => {
    await open({ view_plugin: () => Promise.reject(NOTHING_TO_SHOW) });

    expect(await screen.findByRole('alert')).toHaveTextContent('the plugin has nothing to show for this file');
    expect(screen.queryByText('Working…')).not.toBeInTheDocument();
  });

  it('writes the characters of what the backend says that reorder text out', async () => {
    await open({ view_plugin: () => Promise.reject({ code: 'io', message: 'bad‮doc' }) });

    expect(await screen.findByRole('alert')).toHaveTextContent('bad⟨U+202E⟩doc');
  });

  describe('a picture', () => {
    const createImageData = vi.fn<(width: number, height: number) => { data: Uint8ClampedArray }>();
    const putImageData = vi.fn<(image: { data: Uint8ClampedArray }, x: number, y: number) => void>();
    const getContext = HTMLCanvasElement.prototype.getContext;
    const bytes = pictureBytes(3, 2, 9);
    const picture = {
      view_plugin: () => ({ kind: 'image', opened: derivedOpened(OUT, bytes.length), width: 3, height: 2 }),
      view_bytes: (({ session, offset, length }: { session: number; offset: number; length: number }) =>
        (session === OUT ? bytes : new Uint8Array(2)).slice(offset, offset + length).buffer) as never,
    };

    beforeEach(() => {
      createImageData.mockReset().mockImplementation((width, height) => ({ data: new Uint8ClampedArray(width * height * 4) }));
      putImageData.mockReset();
      HTMLCanvasElement.prototype.getContext = (() => ({ createImageData, putImageData })) as never;
    });

    afterEach(() => {
      HTMLCanvasElement.prototype.getContext = getContext;
    });

    it('is drawn on a canvas as large as it, named after the file', async () => {
      await open(picture);

      const canvas = await screen.findByRole('img', { name: 'a.ppm' });

      expect(canvas.tagName).toBe('CANVAS');
      expect(canvas).toHaveAttribute('width', '3');
      expect(canvas).toHaveAttribute('height', '2');
      await vi.waitFor(() => expect(putImageData).toHaveBeenCalledOnce());
      expect(Array.from(putImageData.mock.calls[0][0].data)).toEqual(Array(24).fill(9));
      expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    });

    it('is not shown when there is no canvas to draw it on', async () => {
      HTMLCanvasElement.prototype.getContext = (() => null) as never;
      await open(picture);

      expect(await screen.findByRole('alert')).toHaveTextContent('This image cannot be shown here');
      expect(screen.queryByRole('img')).not.toBeInTheDocument();
    });

    it('is not shown when the webview refuses one so big', async () => {
      createImageData.mockImplementation(() => {
        throw new Error('out of memory');
      });
      const { session } = await open(picture);

      expect(await screen.findByRole('alert')).toHaveTextContent('This image is too big to show here');
      expect(screen.queryByRole('img')).not.toBeInTheDocument();
      expect(session.plugin?.image).toBeUndefined(); // the pixels it could not draw are not kept
    });
  });
});
