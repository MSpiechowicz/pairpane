import type { DeviceSharing } from '$lib/ipc/bindings/DeviceSharing';
import type { ShareAccess } from '$lib/ipc/bindings/ShareAccess';
import type { SharingChange } from '$lib/ipc/bindings/SharingChange';
import { IpcFailure, type Transport } from '$lib/ipc/transport';

/**
 * What one paired device may reach on this computer: how much it may browse and the folders shared with it. The app keeps
 * and enforces it; this holds what the app last said and sends the changes one at a time. A folder is picked in a native
 * dialog by the app (the page never sends a path), and granting full access is confirmed there too: a refusal comes back
 * as an error and the state stays as it was. Whether the device may send its clipboard here is kept by the app the same way.
 */
export class Sharing {
  /** What the app said last; none until it has answered. */
  current = $state.raw<DeviceSharing>();
  /** Why it could not be read. */
  error = $state<string>();
  /** Whether a clipboard that the device sends is put on this computer's; none until the app has answered. */
  clipAccept = $state<boolean>();
  /** A change is on its way (or the folder is being picked): no other starts. */
  busy = $state(false);
  /** Why the last change was refused. */
  failure = $state<string>();

  readonly #ipc: Transport;
  readonly #nodeId: string;
  #open = true;

  constructor(ipc: Transport, nodeId: string) {
    this.#ipc = ipc;
    this.#nodeId = nodeId;
  }

  async load(): Promise<void> {
    this.error = undefined;

    try {
      const [sharing, clipAccept] = await Promise.all([
        this.#ipc.invoke('devices_sharing', { nodeId: this.#nodeId }),
        this.#ipc.invoke('devices_clip_accept', { nodeId: this.#nodeId }),
      ]);
      if (this.#open) {
        this.current = sharing;
        this.clipAccept = clipAccept;
      }
    } catch (error) {
      if (this.#open) {
        this.error = IpcFailure.from(error).message;
      }
    }
  }

  /** The panel is gone: what is still on its way is not heard. */
  close(): void {
    this.#open = false;
  }

  setAccess(access: ShareAccess): Promise<void> {
    return this.#change({ kind: 'access', access });
  }

  remove(name: string): Promise<void> {
    return this.#change({ kind: 'remove', name });
  }

  setWritable(name: string, writable: boolean): Promise<void> {
    return this.#change({ kind: 'writable', name, writable });
  }

  /** The app asks for a folder; nothing changes when the user gives none. */
  addFolder(writable: boolean): Promise<void> {
    return this.#run(async () => this.#show(await this.#ipc.invoke('devices_share_add', { nodeId: this.#nodeId, writable })));
  }

  /** Lets the device's clipboard in or keeps it out; the state is what the app says it is after a failure. */
  setClipAccept(accept: boolean): Promise<void> {
    return this.#run(async () => {
      await this.#ipc.invoke('devices_clip_accept_set', { nodeId: this.#nodeId, accept });
      if (this.#open) {
        this.clipAccept = accept;
      }
    });
  }

  #change(change: SharingChange): Promise<void> {
    return this.#run(async () => this.#show(await this.#ipc.invoke('devices_sharing_change', { nodeId: this.#nodeId, change })));
  }

  #show(sharing: DeviceSharing | null) {
    if (this.#open && sharing !== null) {
      this.current = sharing;
    }
  }

  async #run(work: () => Promise<void>): Promise<void> {
    if (this.busy) {
      return;
    }

    this.busy = true;
    this.failure = undefined;

    try {
      await work();
    } catch (error) {
      if (this.#open) {
        this.failure = IpcFailure.from(error).message;
      }
    } finally {
      if (this.#open) {
        this.busy = false;
      }
    }
  }
}
