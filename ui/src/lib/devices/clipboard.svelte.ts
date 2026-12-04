import type { ClipEvent } from '$lib/ipc/bindings/ClipEvent';
import type { ClipKind } from '$lib/ipc/bindings/ClipKind';
import type { PairedDevice } from '$lib/ipc/bindings/PairedDevice';
import { IpcFailure, type Transport } from '$lib/ipc/transport';

/** Tells the user what happened, in a card (`error` for a failure). */
type Say = (text: string, error: boolean) => void;

/** What the card calls each kind of clipboard. */
const KIND_TEXT: Record<ClipKind, string> = { text: 'text', richText: 'rich text', image: 'picture' };

/** A large clipboard that is kept in step, and that waits for the user to say whether it goes: only what the card shows. */
export type Ask = Extract<ClipEvent, { kind: 'asking' }>;

/** Device names as a sentence: `Laptop`, `Laptop and Phone`, `Laptop, Phone and Tablet`. */
export function joinNames(names: readonly string[]): string {
  if (names.length < 2) {
    return names.join('');
  }

  return `${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}`;
}

/**
 * Sending the clipboard to a paired device, and hearing that a device sent one here. The app reads the clipboard and does
 * the sending (the page never sees its content); this picks the device and says how it went. A shortcut that finds more
 * than one device leaves the choice to `choose` (the palette, with only the devices in it). A clipboard that is kept in step and is
 * too large to go on its own is asked about (`asking`, one question for each): the answer is sent here, never the content.
 */
export class ClipboardSend {
  /** The devices the palette offers: what the last listing found. */
  devices = $state.raw<PairedDevice[]>([]);
  /** The questions that wait for an answer, the oldest first. */
  asking = $state.raw<Ask[]>([]);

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
      const outcome = await this.#ipc.invoke('clip_send', { nodeId: device.nodeId });
      if (outcome.kind === 'files') {
        this.#say(`Sending ${outcome.items} item${outcome.items === 1 ? '' : 's'} to ${device.name}…`, false);
      } else {
        this.#say(`Clipboard sent to ${device.name}.`, false);
      }
    } catch (error) {
      this.#say(IpcFailure.from(error).message, true);
    }
  }

  /** The user's answer to a question: sends the large clipboard or leaves it. The question ends either way. */
  async answer(id: number, send: boolean): Promise<void> {
    const ask = this.asking.find((one) => one.id === id);
    this.#forget(id);

    try {
      const sent = await this.#ipc.invoke('clip_sync_large', { id, send });
      if (send && sent !== null && ask) {
        this.#say(`Clipboard sent to ${joinNames(ask.devices)}.`, false);
      }
    } catch (error) {
      this.#say(IpcFailure.from(error).message, true);
    }
  }

  /** Starts hearing of the clipboards that arrive and of the questions; without the desktop runtime there are none. */
  async subscribe(): Promise<void> {
    try {
      await this.#ipc.invoke('clip_subscribe', { onEvent: (event) => this.#hear(event) });
    } catch {
      // Without the desktop runtime nothing arrives.
    }
  }

  #hear(event: ClipEvent) {
    if (event.kind === 'received') {
      this.#say(`Clipboard received from ${event.device} (${KIND_TEXT[event.content]})`, false);
    } else if (event.kind === 'asking') {
      this.asking = [...this.asking.filter((one) => one.id !== event.id), event];
    } else {
      this.#forget(event.id);
    }
  }

  #forget(id: number) {
    this.asking = this.asking.filter((one) => one.id !== id);
  }
}
