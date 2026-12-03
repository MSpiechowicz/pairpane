import { describe, expect, it, vi } from 'vitest';

import type { ClipEvent } from '$lib/ipc/bindings/ClipEvent';

import { devicesBackend, ONE, paired, TWO } from '../../../tests/devices';
import { ClipboardSend } from './clipboard.svelte';

const laptop = paired(ONE, 'Laptop');
const phone = paired(TWO, 'Phone');

/** A store over a backend that has these devices; `say` and `choose` are what it tells the window. */
function world(devices = [laptop], answers: Parameters<typeof devicesBackend>[1] = {}) {
  const backend = devicesBackend(devices, { clip_send: () => ({ content: 'text' }), ...answers });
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
});
