import type { DeviceSharing } from '$lib/ipc/bindings/DeviceSharing';
import type { ShareAccess } from '$lib/ipc/bindings/ShareAccess';
import type { SharingChange } from '$lib/ipc/bindings/SharingChange';
import { IpcFailure, type Transport } from '$lib/ipc/transport';

/**
 * What one paired device may reach on this computer: how much it may browse and the folders shared with it. The app keeps
 * and enforces it; this holds what the app last said and sends the changes one at a time. A folder is picked in a native
 * dialog by the app (the page never sends a path), and granting full access is confirmed there too: a refusal comes back
 * as an error and the state stays as it was. Whether the device may send its clipboard here, and whether the two clipboards
 * are kept in step, are kept by the app the same way (turning the second on turns the first on, turning the first off turns
 * the second off: after a change both are read again).
 */
export class Sharing {
  /** What the app said last; none until it has answered. */
  current = $state.raw<DeviceSharing>();
  /** Why it could not be read. */
  error = $state<string>();
  /** Whether a clipboard that the device sends is put on this computer's; none until the app has answered. */
  clipAccept = $state<boolean>();
  /** Whether this computer's clipboard and the device's are kept in step; none until the app has answered. */
  clipSync = $state<boolean>();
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
      const [sharing, clip] = await Promise.all([this.#ipc.invoke('devices_sharing', { nodeId: this.#nodeId }), this.#readClip()]);
      if (this.#open) {
        this.current = sharing;
        this.#showClip(clip);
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

  /** Lets the device's clipboard in or keeps it out (out also ends the keeping in step); a refusal leaves both as they were. */
  setClipAccept(accept: boolean): Promise<void> {
    return this.#run(async () => {
      await this.#ipc.invoke('devices_clip_accept_set', { nodeId: this.#nodeId, accept });
      await this.#reloadClip();
    });
  }

  /** Starts or stops keeping the clipboards in step (starting also lets the device's clipboard in); a refusal leaves both as they were. */
  setClipSync(sync: boolean): Promise<void> {
    return this.#run(async () => {
      await this.#ipc.invoke('devices_clip_sync_set', { nodeId: this.#nodeId, sync });
      await this.#reloadClip();
    });
  }

  /** What the app says of the clipboard now: the two settings depend on each other, so they are read together. */
  async #readClip(): Promise<{ accept: boolean; sync: boolean }> {
    const [accept, sync] = await Promise.all([
      this.#ipc.invoke('devices_clip_accept', { nodeId: this.#nodeId }),
      this.#ipc.invoke('devices_clip_sync', { nodeId: this.#nodeId }),
    ]);

    return { accept, sync };
  }

  async #reloadClip(): Promise<void> {
    const clip = await this.#readClip();
    if (this.#open) {
      this.#showClip(clip);
    }
  }

  #showClip(clip: { accept: boolean; sync: boolean }) {
    this.clipAccept = clip.accept;
    this.clipSync = clip.sync;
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
