import { fireEvent, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('$lib/ipc/client', () => ({ ipc: { invoke } }));

import type { ClipEvent } from '$lib/ipc/bindings/ClipEvent';
import type { PairedDevice } from '$lib/ipc/bindings/PairedDevice';
import { keymap } from '$lib/shell/keymap.svelte';

import { appShown, key, listbox } from '../tests/app';
import { ONE, paired, TWO } from '../tests/devices';
import { command } from '../tests/server';

beforeEach(() => {
  invoke.mockReset();
  window.localStorage.clear();
  keymap.resetAll();
});

const field = () => screen.getByRole('combobox', { name: 'Command, folder or name' });
const LAPTOP = paired(ONE, 'Laptop');
const PHONE = paired(TWO, 'Phone');

/** The app whose backend has these devices; `hear` is what the app sends on the clipboard channel. */
async function shown(devices: PairedDevice[], answers: Record<string, (args: never) => unknown> = {}) {
  let hear: (event: ClipEvent) => void = () => {};
  const backend = await appShown(invoke, {
    devices_list: () => devices,
    clip_send: () => ({ kind: 'sent', content: 'text' }),
    clip_subscribe: ((args: { onEvent: (event: ClipEvent) => void }) => {
      hear = args.onEvent;
      return null;
    }) as never,
    ...answers,
  });

  return { backend, hear: (event: ClipEvent) => hear(event) };
}

const shortcut = () => key(listbox('Left'), 'y', { ctrlKey: true, shiftKey: true });

describe('sending the clipboard to a paired device', () => {
  it('hears of the clipboards that arrive from the start, without asking the device link for anything', async () => {
    const { backend } = await shown([LAPTOP]);

    await vi.waitFor(() => expect(backend.sent('clip_subscribe')).toHaveLength(1));
    expect(invoke.mock.calls.filter(([name]) => String(name).startsWith('devices_'))).toEqual([]);
  });

  it('tells in a card that a clipboard arrived, by its kind', async () => {
    const { backend, hear } = await shown([LAPTOP]);
    await vi.waitFor(() => expect(backend.sent('clip_subscribe')).toHaveLength(1));

    hear({ kind: 'received', device: 'Laptop', content: 'richText' });

    expect(await screen.findByText('Clipboard received from Laptop (rich text)')).toBeInTheDocument();
  });

  it('with no device paired, says so on the shortcut', async () => {
    const { backend } = await shown([]);

    await shortcut();

    expect(await screen.findByText('No device is paired.')).toBeInTheDocument();
    expect(backend.sent('clip_send')).toEqual([]);
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).not.toBeInTheDocument();
  });

  it('with one device, sends on the shortcut and says so', async () => {
    const { backend } = await shown([LAPTOP]);

    await shortcut();

    expect(await screen.findByText('Clipboard sent to Laptop.')).toBeInTheDocument();
    expect(backend.sent('clip_send')).toEqual([{ nodeId: ONE }]);
  });

  it('shows the message of a failed sending', async () => {
    await shown([LAPTOP], { clip_send: () => Promise.reject({ code: 'forbidden', message: 'The clipboard is empty.' }) });

    await shortcut();

    expect(await screen.findByText('The clipboard is empty.')).toBeInTheDocument();
    expect(screen.queryByText('Clipboard sent to Laptop.')).not.toBeInTheDocument();
  });

  it('with several devices, opens the palette with only the devices, and sends to the one that is taken', async () => {
    const { backend } = await shown([LAPTOP, PHONE]);

    await shortcut();

    expect(await screen.findByRole('option', { name: /Send clipboard to Laptop/ })).toBeInTheDocument();
    expect(within(screen.getByRole('listbox', { name: 'Matches' })).getAllByRole('option').map((option) => option.textContent)).toEqual([
      expect.stringContaining('Send clipboard to Laptop'),
      expect.stringContaining('Send clipboard to Phone'),
    ]);
    expect(backend.sent('clip_send')).toEqual([]);

    await fireEvent.keyDown(field(), { key: 'ArrowDown' });
    await fireEvent.keyDown(field(), { key: 'Enter' });

    expect(await screen.findByText('Clipboard sent to Phone.')).toBeInTheDocument();
    expect(backend.sent('clip_send')).toEqual([{ nodeId: TWO }]);
  });

  it('is found in the palette by “send”: a row for each device and the command that asks which', async () => {
    const { backend } = await shown([LAPTOP, PHONE]);

    await key(listbox('Left'), 'k', { ctrlKey: true });
    await fireEvent.input(field(), { target: { value: 'send' } });
    await tick();

    expect(await screen.findByRole('option', { name: 'Send clipboard to Laptop Device' })).toBeInTheDocument();
    expect(screen.getByRole('option', { name: 'Send clipboard to Phone Device' })).toBeInTheDocument();
    expect(screen.getByRole('option', { name: /^Send clipboard to a device… Ctrl\+Shift\+Y$/ })).toBeInTheDocument();

    await fireEvent.click(screen.getByRole('option', { name: 'Send clipboard to Laptop Device' }));

    await vi.waitFor(() => expect(backend.sent('clip_send')).toEqual([{ nodeId: ONE }]));
  });

  it('is a command of the palette that does what the shortcut does', async () => {
    const { backend } = await shown([LAPTOP]);

    await command('send clipboard to a device');

    expect(await screen.findByText('Clipboard sent to Laptop.')).toBeInTheDocument();
    expect(backend.sent('clip_send')).toEqual([{ nodeId: ONE }]);
  });

  it('leaves the shortcut to a text field', async () => {
    const { backend } = await shown([LAPTOP]);
    await key(listbox('Left'), 'k', { ctrlKey: true });

    await key(field(), 'y', { ctrlKey: true, shiftKey: true });

    expect(backend.sent('clip_send')).toEqual([]);
  });

  it('shows a card for a large clipboard that waits for an answer, and sends it when the user says so', async () => {
    const { backend, hear } = await shown([LAPTOP], { clip_sync_large: () => ({ content: 'image' }) });
    await vi.waitFor(() => expect(backend.sent('clip_subscribe')).toHaveLength(1));

    hear({ kind: 'asking', id: 3, content: 'image', bytes: 12 * 1024 * 1024, devices: ['Laptop'] });

    expect(await screen.findByText('Send this large clipboard (12 MB) to Laptop?')).toBeInTheDocument();

    await fireEvent.click(screen.getByRole('button', { name: 'Send' }));

    expect(await screen.findByText('Clipboard sent to Laptop.')).toBeInTheDocument();
    expect(backend.sent('clip_sync_large')).toEqual([{ id: 3, send: true }]);
    expect(screen.queryByText('Send this large clipboard (12 MB) to Laptop?')).not.toBeInTheDocument();
  });

  it("leaves a large clipboard on Don't send, and the card goes when the app says it ended", async () => {
    const { backend, hear } = await shown([LAPTOP]);
    await vi.waitFor(() => expect(backend.sent('clip_subscribe')).toHaveLength(1));
    hear({ kind: 'asking', id: 3, content: 'image', bytes: 12 * 1024 * 1024, devices: ['Laptop'] });
    hear({ kind: 'asking', id: 4, content: 'text', bytes: 2 * 1024 * 1024, devices: ['Laptop'] });
    await fireEvent.click((await screen.findAllByRole('button', { name: "Don't send" }))[0]);

    hear({ kind: 'askGone', id: 4 });

    await vi.waitFor(() => expect(screen.queryByRole('alertdialog', { name: 'Large clipboard' })).not.toBeInTheDocument());
    expect(backend.sent('clip_sync_large')).toEqual([{ id: 3, send: false }]);
    expect(screen.queryByText('Clipboard sent to Laptop.')).not.toBeInTheDocument();
  });
});
