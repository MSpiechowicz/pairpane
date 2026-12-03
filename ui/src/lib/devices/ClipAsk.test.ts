import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';

import type { ClipEvent } from '$lib/ipc/bindings/ClipEvent';

import { devicesBackend, ONE, paired } from '../../../tests/devices';
import ClipAsk from './ClipAsk.svelte';
import { ClipboardSend } from './clipboard.svelte';

/** The question card over a store that hears these events; `answers` is what the app does to an answer. */
async function shown(events: ClipEvent[], answers: Parameters<typeof devicesBackend>[1] = {}) {
  const backend = devicesBackend([paired(ONE, 'Laptop')], answers);
  const clipboard = new ClipboardSend(backend.ipc, () => {}, () => {});
  await clipboard.subscribe();
  const hear = (backend.calls('clip_subscribe')[0] as unknown as { onEvent: (event: ClipEvent) => void }).onEvent;
  render(ClipAsk, { clipboard });
  for (const event of events) {
    hear(event);
  }

  return { backend, hear };
}

const asking = (id: number, bytes: number, devices: string[]): ClipEvent => ({ kind: 'asking', id, content: 'image', bytes, devices });

describe('ClipAsk', () => {
  it('shows nothing while nothing is asked', async () => {
    await shown([]);

    expect(screen.queryByRole('alertdialog')).toBeNull();
  });

  it('asks with the size and the device, and offers both answers', async () => {
    await shown([asking(1, 12 * 1024 * 1024, ['Laptop'])]);

    const card = await screen.findByRole('alertdialog', { name: 'Large clipboard' });

    expect(card).toHaveAccessibleDescription('Send this large clipboard (12 MB) to Laptop?');
    expect(screen.getByRole('button', { name: 'Send' })).toBeEnabled();
    expect(screen.getByRole('button', { name: "Don't send" })).toBeEnabled();
  });

  it('is announced as an alert dialog and does not take the focus from where the user is', async () => {
    const outside = document.createElement('input');
    document.body.append(outside);
    outside.focus();

    await shown([asking(1, 12 * 1024 * 1024, ['Laptop'])]);

    expect(await screen.findByRole('alertdialog', { name: 'Large clipboard' })).not.toHaveAttribute('aria-modal');
    expect(document.activeElement).toBe(outside);
    outside.remove();
  });

  it('names every device it would go to', async () => {
    await shown([asking(1, 3 * 1024 * 1024 + 512 * 1024, ['Laptop', 'Phone'])]);

    expect(await screen.findByText('Send this large clipboard (3.5 MB) to Laptop and Phone?')).toBeInTheDocument();
  });

  it('sends on Send and goes away', async () => {
    const { backend } = await shown([asking(4, 9 * 1024 * 1024, ['Laptop'])], { clip_sync_large: () => ({ content: 'image' }) });

    await fireEvent.click(await screen.findByRole('button', { name: 'Send' }));

    expect(backend.calls('clip_sync_large')).toEqual([{ id: 4, send: true }]);
    await cardGone();
  });

  it("leaves it on Don't send and goes away", async () => {
    const { backend } = await shown([asking(4, 9 * 1024 * 1024, ['Laptop'])]);

    await fireEvent.click(await screen.findByRole('button', { name: "Don't send" }));

    expect(backend.calls('clip_sync_large')).toEqual([{ id: 4, send: false }]);
    await cardGone();
  });

  it('has a card for each question, and one goes when the app says it ended', async () => {
    const { hear } = await shown([asking(1, 9 * 1024 * 1024, ['Laptop']), asking(2, 20 * 1024 * 1024, ['Laptop'])]);
    expect(await screen.findAllByRole('alertdialog', { name: 'Large clipboard' })).toHaveLength(2);

    hear({ kind: 'askGone', id: 1 });

    expect(await screen.findByText('Send this large clipboard (20 MB) to Laptop?')).toBeInTheDocument();
    expect(screen.queryByText('Send this large clipboard (9.0 MB) to Laptop?')).toBeNull();
  });
});

async function cardGone() {
  await expect.poll(() => screen.queryByRole('alertdialog', { name: 'Large clipboard' })).toBeNull();
}
