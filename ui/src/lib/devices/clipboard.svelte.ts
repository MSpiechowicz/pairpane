import type { ClipKind } from '$lib/ipc/bindings/ClipKind';
import type { PairedDevice } from '$lib/ipc/bindings/PairedDevice';
import { IpcFailure, type Transport } from '$lib/ipc/transport';

/** Tells the user what happened, in a card (`error` for a failure). */
type Say = (text: string, error: boolean) => void;

/** What the card calls each kind of clipboard. */
const KIND_TEXT: Record<ClipKind, string> = { text: 'text', richText: 'rich text', image: 'picture' };

/**
 * Sending the clipboard to a paired device, and hearing that a device sent one here. The app reads the clipboard and does
 * the sending (the page never sees its content); this picks the device and says how it went. A shortcut that finds more
 * than one device leaves the choice to `choose` (the palette, with only the devices in it).
 */
export class ClipboardSend {
  /** The devices the palette offers: what the last listing found. */
  devices = $state.raw<PairedDevice[]>([]);

  readonly #ipc: Transport;
  readonly #say: Say;
  readonly #choose: () => void;

  constructor(ipc: Transport, say: Say, choose: () => void) {
    this.#ipc = ipc;
    this.#say = say;
    this.#choose = choose;
  }

  /** Lists the paired devices (none while the device link does not run: it is never started for this). */
  async load(): Promise<PairedDevice[]> {
    try {
      const listed = await this.#ipc.invoke('devices_list', undefined);
      // An app that answers nothing has no device to offer.
      this.devices = Array.isArray(listed) ? listed : [];
    } catch {
      this.devices = [];
    }

    return this.devices;
  }

  /** The shortcut: sends at once to the only device, asks which when there are several. */
  async shortcut(): Promise<void> {
    const devices = await this.load();

    if (devices.length === 0) {
      this.#say('No device is paired.', true);
    } else if (devices.length === 1) {
      await this.send(devices[0]);
    } else {
      this.#choose();
    }
  }

  async send(device: PairedDevice): Promise<void> {
    try {
      await this.#ipc.invoke('clip_send', { nodeId: device.nodeId });
      this.#say(`Clipboard sent to ${device.name}.`, false);
    } catch (error) {
      this.#say(IpcFailure.from(error).message, true);
    }
  }

  /** Starts hearing of the clipboards that arrive; without the desktop runtime there are none. */
  async subscribe(): Promise<void> {
    try {
      await this.#ipc.invoke('clip_subscribe', {
        onEvent: (event) => this.#say(`Clipboard received from ${event.device} (${KIND_TEXT[event.content]})`, false),
      });
    } catch {
      // Without the desktop runtime nothing arrives.
    }
  }
}
