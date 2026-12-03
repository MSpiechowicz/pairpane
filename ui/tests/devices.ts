// Fixtures for the Devices screen: a backend whose `devices_*` commands the test answers and whose channel it drives.
import type { DeviceStatus } from '$lib/ipc/bindings/DeviceStatus';
import type { DevicesEvent } from '$lib/ipc/bindings/DevicesEvent';
import type { DeviceSharing } from '$lib/ipc/bindings/DeviceSharing';
import type { DevicesOverview } from '$lib/ipc/bindings/DevicesOverview';
import type { PairedDevice } from '$lib/ipc/bindings/PairedDevice';
import type { PairingShown } from '$lib/ipc/bindings/PairingShown';
import type { SharedFolder } from '$lib/ipc/bindings/SharedFolder';

import { channelBackend } from './channels';

export const ONE = 'a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6';
export const TWO = '0f9e8d7c6b5a49382716f5e4d3c2b1a0';

export const paired = (nodeId: string, name: string): PairedDevice => ({ nodeId, name, pairedAt: 1_700_000_000_000 });

export const overviewOf = (...devices: PairedDevice[]): DevicesOverview => ({
  own: { nodeId: 'ffeeddccbbaa99887766554433221100', name: 'Desk', keyStorage: 'file' },
  devices,
});

/** What a device may reach: the Inbox only unless said otherwise. */
export const sharingOf = (nodeId: string, access: DeviceSharing['access'] = 'inbox', folders: SharedFolder[] = []): DeviceSharing => ({ nodeId, access, folders });

export const sharedFolder = (name: string, writable = false): SharedFolder => ({ name, path: `/home/me/${name}`, writable });

export const offered = (changes: Partial<PairingShown> = {}): PairingShown => ({
  code: '482913',
  expiresInMs: 90_000,
  target: 'node-target-text',
  qr: { size: 21, path: 'M0 0h1v1h-1z' },
  ...changes,
});

type Answers = Parameters<typeof channelBackend>[1];

/** A backend with these paired devices; `answers` overrides what a command says. `emit` sends an event on the newest channel. */
export function devicesBackend(devices: PairedDevice[] = [], answers: Answers = {}) {
  const online: DeviceStatus = { kind: 'online', name: 'Laptop' };
  // What the app keeps of the clipboard of each device, with its rule: sync needs accept.
  const clip = new Map<string, { accept: boolean; sync: boolean }>();
  const clipOf = (nodeId: string) => clip.get(nodeId) ?? clip.set(nodeId, { accept: true, sync: false }).get(nodeId)!;
  const backend = channelBackend<{ onEvent: (event: DevicesEvent) => void; session: number }, DevicesEvent>('devices_open', {
    devices_open: () => overviewOf(...devices),
    devices_list: () => devices,
    devices_sharing: (args: { nodeId: string }) => sharingOf(args.nodeId),
    devices_clip_accept: (args: { nodeId: string }) => clipOf(args.nodeId).accept,
    devices_clip_accept_set: (args: { nodeId: string; accept: boolean }) => {
      const state = clipOf(args.nodeId);
      state.accept = args.accept;
      state.sync &&= args.accept;
      return null;
    },
    devices_clip_sync: (args: { nodeId: string }) => clipOf(args.nodeId).sync,
    devices_clip_sync_set: (args: { nodeId: string; sync: boolean }) => {
      const state = clipOf(args.nodeId);
      state.sync = args.sync;
      state.accept ||= args.sync;
      return null;
    },
    devices_status: () => online,
    devices_discovered: () => [],
    devices_pair_begin: () => offered(),
    devices_pair_cancel: () => true,
    ...answers,
  });

  return { ...backend, emit: (event: DevicesEvent) => backend.started.at(-1)!.emit(event), count: (name: string) => backend.calls(name as never).length };
}
