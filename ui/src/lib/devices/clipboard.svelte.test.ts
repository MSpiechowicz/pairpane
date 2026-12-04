import { describe, expect, it, vi } from 'vitest';

import type { ClipEvent } from '$lib/ipc/bindings/ClipEvent';

import { devicesBackend, ONE, paired, TWO } from '../../../tests/devices';
import { ClipboardSend } from './clipboard.svelte';

const laptop = paired(ONE, 'Laptop');
const phone = paired(TWO, 'Phone');

/** A store over a backend that has these devices; `say` and `choose` are what it tells the window. */
function world(devices = [laptop], answers: Parameters<typeof devicesBackend>[1] = {}) {
  const backend = devicesBackend(devices, { clip_send: () => ({ kind: 'sent', content: 'text' }), ...answers });
  const say = vi.fn();
  const choose = vi.fn();

  return { backend, say, choose, clipboard: new ClipboardSend(backend.ipc, say, choose) };
}

describe('ClipboardSend', () => {
  it('says that no device is paired, and sends nothing', async () => {
    const { backend, say, choose, clipboard } = world([]);

    await clipboard.shortcut();

    expect(say).toHaveBeenCalledExactlyOnceWith('No device is paired.', true);
    expect(backend.calls('clip_send')).toEqual([]);
    expect(choose).not.toHaveBeenCalled();
  });

  it('sends at once to the only device and says so', async () => {
    const { backend, say, choose, clipboard } = world([laptop]);

    await clipboard.shortcut();

    expect(backend.calls('clip_send')).toEqual([{ nodeId: ONE }]);
    expect(say).toHaveBeenCalledExactlyOnceWith('Clipboard sent to Laptop.', false);
    expect(choose).not.toHaveBeenCalled();
  });

  it('leaves the choice to the window when there are several devices, and sends nothing yet', async () => {
    const { backend, say, choose, clipboard } = world([laptop, phone]);

    await clipboard.shortcut();

    expect(choose).toHaveBeenCalledOnce();
    expect(clipboard.devices).toEqual([laptop, phone]);
    expect(backend.calls('clip_send')).toEqual([]);
    expect(say).not.toHaveBeenCalled();
  });

  it('sends to the device that is chosen', async () => {
    const { backend, say, clipboard } = world([laptop, phone]);

    await clipboard.send(phone);

    expect(backend.calls('clip_send')).toEqual([{ nodeId: TWO }]);
    expect(say).toHaveBeenCalledExactlyOnceWith('Clipboard sent to Phone.', false);
  });

  it('says how many items are on their way when the clipboard held files', async () => {
    const { say, clipboard } = world([laptop], { clip_send: () => ({ kind: 'files', items: 3 }) });

    await clipboard.shortcut();

    expect(say).toHaveBeenCalledExactlyOnceWith('Sending 3 items to Laptop…', false);
  });

  it('says "1 item" for a single file', async () => {
    const { say, clipboard } = world([laptop], { clip_send: () => ({ kind: 'files', items: 1 }) });

    await clipboard.send(laptop);

    expect(say).toHaveBeenCalledExactlyOnceWith('Sending 1 item to Laptop…', false);
  });

  it('shows the message the app gives when the sending fails', async () => {
    const { say, clipboard } = world([laptop], {
      clip_send: () => Promise.reject({ code: 'forbidden', message: "Laptop doesn't accept clipboard from this computer." }),
    });

    await clipboard.shortcut();

    expect(say).toHaveBeenCalledExactlyOnceWith("Laptop doesn't accept clipboard from this computer.", true);
  });

  it('has no device to offer when the app cannot list them', async () => {
    const { say, clipboard } = world([laptop], { devices_list: () => Promise.reject({ code: 'internal', message: 'No.' }) });

    await clipboard.shortcut();

    expect(clipboard.devices).toEqual([]);
    expect(say).toHaveBeenCalledExactlyOnceWith('No device is paired.', true);
  });

  it('tells what kind of clipboard came, and from which device', async () => {
    const { backend, say, clipboard } = world();
    await clipboard.subscribe();
    const hear = (backend.calls('clip_subscribe')[0] as unknown as { onEvent: (event: ClipEvent) => void }).onEvent;

    hear({ kind: 'received', device: 'Laptop', content: 'text' });
    hear({ kind: 'received', device: 'Laptop', content: 'richText' });
    hear({ kind: 'received', device: 'Phone', content: 'image' });

    expect(say.mock.calls).toEqual([
      ['Clipboard received from Laptop (text)', false],
      ['Clipboard received from Laptop (rich text)', false],
      ['Clipboard received from Phone (picture)', false],
    ]);
  });

  it('does not mind that there is no app to subscribe to', async () => {
    const { clipboard } = world([laptop], { clip_subscribe: () => Promise.reject(new Error('no runtime')) });

    await expect(clipboard.subscribe()).resolves.toBeUndefined();
  });

  describe('large clipboards that are kept in step', () => {
    /** A subscribed store; `hear` is what the app sends on the channel. */
    async function asked(answers: Parameters<typeof devicesBackend>[1] = {}) {
      const w = world([laptop], answers);
      await w.clipboard.subscribe();
      const hear = (w.backend.calls('clip_subscribe')[0] as unknown as { onEvent: (event: ClipEvent) => void }).onEvent;

      return { ...w, hear };
    }

    const asking = (id: number, devices = ['Laptop']): ClipEvent => ({ kind: 'asking', id, content: 'image', bytes: 12 * 1024 * 1024, devices });

    it('keeps a question until it ends, one for each id, and says nothing yet', async () => {
      const { clipboard, hear, say } = await asked();

      hear(asking(1));
      hear(asking(2, ['Laptop', 'Phone']));
      hear(asking(1));

      expect(clipboard.asking.map((ask) => ask.id)).toEqual([2, 1]);
      expect(say).not.toHaveBeenCalled();

      hear({ kind: 'askGone', id: 2 });
      hear({ kind: 'askGone', id: 9 });

      expect(clipboard.asking.map((ask) => ask.id)).toEqual([1]);
    });

    it('sends the large clipboard on a yes, says to whom and ends the question', async () => {
      const { backend, clipboard, hear, say } = await asked({ clip_sync_large: () => ({ content: 'image' }) });
      hear(asking(7, ['Laptop', 'Phone']));

      await clipboard.answer(7, true);

      expect(backend.calls('clip_sync_large')).toEqual([{ id: 7, send: true }]);
      expect(say).toHaveBeenCalledExactlyOnceWith('Clipboard sent to Laptop and Phone.', false);
      expect(clipboard.asking).toEqual([]);
    });

    it('sends nothing on a no, says nothing and ends the question', async () => {
      const { backend, clipboard, hear, say } = await asked({ clip_sync_large: () => null });
      hear(asking(7));

      await clipboard.answer(7, false);

      expect(backend.calls('clip_sync_large')).toEqual([{ id: 7, send: false }]);
      expect(say).not.toHaveBeenCalled();
      expect(clipboard.asking).toEqual([]);
    });

    it('shows why the sending failed and ends the question', async () => {
      const { clipboard, hear, say } = await asked({ clip_sync_large: () => Promise.reject({ code: 'forbidden', message: 'The clipboard has changed.' }) });
      hear(asking(7));

      await clipboard.answer(7, true);

      expect(say).toHaveBeenCalledExactlyOnceWith('The clipboard has changed.', true);
      expect(clipboard.asking).toEqual([]);
    });
  });
});
