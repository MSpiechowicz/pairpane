// A viewer plugin's view in the places the viewer shows it: the overlay (a toolbar button named by the plugin) and the quick view.
import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';

import type { ViewKind } from '$lib/ipc/bindings/ViewKind';

import { derivedOpened, NOTHING_TO_SHOW, turnOnPlugins, viewerInfo } from '../../../tests/plugins';
import { FakeFile, openedSession } from '../../../tests/view';
import QuickView from './QuickView.svelte';
import ViewerOverlay from './ViewerOverlay.svelte';

const OUT = 70;
const pictures = viewerInfo('pictures', ['ppm'], { label: 'Picture' });

/** What a plugin that makes this text answers. */
function makesText(text: string) {
  const out = new FakeFile(text);

  return {
    view_plugin: () => ({ kind: 'text', opened: derivedOpened(OUT, out.size) }),
    view_text: (({ query, session }: { query: Parameters<FakeFile['window']>[0]; session: number }) =>
      (session === OUT ? out : new FakeFile('')).window(query)) as never,
  };
}

/** A session on a file the plugin is on for, with the plugin the user turned on. */
function session(extra: Record<string, (args: never) => unknown>, kind: ViewKind = { kind: 'binary' }, name = 'a.ppm') {
  turnOnPlugins(pictures);

  return openedSession(new FakeFile(Uint8Array.from([80, 54, 0, 1])), () => kind, extra, name);
}

const button = (name: string) => screen.getByRole('button', { name });

describe('ViewerOverlay: a viewer plugin', () => {
  it('opens a binary file the plugin is for in its view, with a button named by the plugin that is pressed', async () => {
    const { session: made } = await session(makesText('hello\n'));
    render(ViewerOverlay, { session: made, onClose: vi.fn() });

    expect(await screen.findByText('hello')).toBeInTheDocument();
    expect(button('Picture')).toHaveAttribute('aria-pressed', 'true');
    expect(button('Hex')).toHaveAttribute('aria-pressed', 'false');
    expect(screen.queryByRole('textbox', { name: /^Bytes of/ })).not.toBeInTheDocument();
  });

  it('has no search in the plugin view, and Wrap for a text, which wraps it; Hex brings the search back', async () => {
    const { session: made } = await session(makesText('hello\n'));
    render(ViewerOverlay, { session: made, onClose: vi.fn() });
    await screen.findByText('hello');

    expect(screen.queryByRole('textbox', { name: 'Search' })).not.toBeInTheDocument();
    expect(screen.queryByRole('combobox', { name: 'Encoding' })).not.toBeInTheDocument();
    await fireEvent.click(button('Wrap'));
    await vi.waitFor(() => expect(screen.getByRole('textbox', { name: /^Text of/ })).toHaveAttribute('data-wrap', 'true'));

    await fireEvent.click(button('Hex'));

    expect(await screen.findByRole('textbox', { name: /^Bytes of/ })).toBeInTheDocument();
    expect(screen.getByRole('textbox', { name: 'Search' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Wrap' })).not.toBeInTheDocument();

    await fireEvent.click(button('Picture'));

    expect(await screen.findByText('hello')).toBeInTheDocument();
    expect(screen.queryByRole('textbox', { name: 'Search' })).not.toBeInTheDocument();
  });

  it('F3 does not search in the plugin view', async () => {
    const { session: made, sent } = await session(makesText('hello\n'));
    render(ViewerOverlay, { session: made, onClose: vi.fn() });
    await screen.findByText('hello');

    await fireEvent.keyDown(window, { key: 'F3' });

    expect(sent('view_search')).toEqual([]);
  });

  it('writes the label out as a name: what reorders text is shown', async () => {
    turnOnPlugins(viewerInfo('pictures', ['ppm'], { label: 'Pic‮txt' }));
    const { session: made } = await openedSession(new FakeFile(Uint8Array.from([1])), () => ({ kind: 'binary' }), makesText('x'), 'a.ppm');
    render(ViewerOverlay, { session: made, onClose: vi.fn() });

    expect(button('Pic⟨U+202E⟩txt')).toBeInTheDocument();
  });

  it('offers the plugin as a button for a text file too, which opens as text', async () => {
    const { session: made } = await session(makesText('from the plugin\n'), { kind: 'text' });
    render(ViewerOverlay, { session: made, onClose: vi.fn() });

    expect(await screen.findByRole('textbox', { name: /^Text of/ })).toBeInTheDocument();
    expect(button('Picture')).toHaveAttribute('aria-pressed', 'false');

    await fireEvent.click(button('Picture'));

    expect(await screen.findByText('from the plugin')).toBeInTheDocument();
  });

  it('has no button for a file the plugin is not for', async () => {
    const { session: made } = await session(makesText('x'), { kind: 'binary' }, 'a.png');
    render(ViewerOverlay, { session: made, onClose: vi.fn() });

    expect(await screen.findByRole('textbox', { name: /^Bytes of/ })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Picture' })).not.toBeInTheDocument();
  });

  it('falls back to the bytes when the plugin has nothing to show, and shows why when it is asked for', async () => {
    const { session: made } = await session({ view_plugin: () => Promise.reject(NOTHING_TO_SHOW) });
    render(ViewerOverlay, { session: made, onClose: vi.fn() });

    expect(await screen.findByRole('textbox', { name: /^Bytes of/ })).toBeInTheDocument();
    expect(button('Hex')).toHaveAttribute('aria-pressed', 'true');

    await fireEvent.click(button('Picture'));

    expect(await screen.findByRole('alert')).toHaveTextContent('the plugin has nothing to show for this file');
  });
});

describe('QuickView: a viewer plugin', () => {
  const quick = (shown: unknown) => ({ quickShown: shown, under: undefined, follow: vi.fn(), unfollow: vi.fn() }) as never;

  it('shows what the plugin makes of a binary file it is for, where it would show the bytes', async () => {
    const { session: made, sent } = await session(makesText('quick text\n'));
    render(QuickView, { viewer: quick(made) });

    expect(await screen.findByText('quick text')).toBeInTheDocument();
    expect(sent('view_plugin')).toHaveLength(1);
    expect(screen.queryByRole('textbox', { name: /^Bytes of/ })).not.toBeInTheDocument();
  });

  it('shows the bytes of a binary file the plugin is not for, and of one it fails on', async () => {
    const other = await session(makesText('x'), { kind: 'binary' }, 'a.png');
    const view = render(QuickView, { viewer: quick(other.session) });
    expect(await screen.findByRole('textbox', { name: /^Bytes of/ })).toBeInTheDocument();
    expect(other.sent('view_plugin')).toEqual([]);
    view.unmount();

    const failing = await session({ view_plugin: () => Promise.reject(NOTHING_TO_SHOW) });
    render(QuickView, { viewer: quick(failing.session) });

    expect(await screen.findByRole('textbox', { name: /^Bytes of/ })).toBeInTheDocument();
  });
});
