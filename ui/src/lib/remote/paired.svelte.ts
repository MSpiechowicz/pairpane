import type { DeviceStatus } from '$lib/ipc/bindings/DeviceStatus';
import type { PairedDevice } from '$lib/ipc/bindings/PairedDevice';
import type { Transport } from '$lib/ipc/transport';

/** What the drive menu knows of a device's reachability: the answer, or none yet. */
export type DeviceState = DeviceStatus | 'checking';

/** What a row of the drive menu says of the device's state. */
export function stateText(state: DeviceState): string {
  if (state === 'checking') {
    return 'Checking…';
  }

  switch (state.kind) {
    case 'online':
      return 'Online';
    case 'offline':
      return 'Offline';
    case 'refused':
      return 'Not paired there';
  }
}

/**
 * The paired devices the drive menu offers besides the drives, each with whether it can be reached. The app lists them
 * (none while the device link is not running) and answers for each one on its own, so a slow device does not hold the others.
 */
export class PairedDevices {
  devices = $state.raw<PairedDevice[]>([]);
  /** A device that has no answer yet is being checked. */
  statuses = $state.raw<Record<string, DeviceState>>({});

  readonly #ipc: Transport;
  /** Counts the loads: what a load that another has overtaken learns is dropped. */
  #loads = 0;

  constructor(ipc: Transport) {
    this.#ipc = ipc;
  }

  stateOf(nodeId: string): DeviceState {
    return this.statuses[nodeId] ?? 'checking';
  }

  /** Lists the devices, then asks for the state of each. */
  async load() {
    const load = ++this.#loads;
    let devices: PairedDevice[];

    try {
      const listed = await this.#ipc.invoke('devices_list', undefined);
      // An app that answers nothing has no device to offer.
      devices = Array.isArray(listed) ? listed : [];
    } catch {
      devices = [];
    }

    if (load !== this.#loads) {
      return;
    }

    this.devices = devices;
    this.statuses = {};
    await Promise.all(devices.map((device) => this.#check(load, device.nodeId)));
  }

  async #check(load: number, nodeId: string) {
    let state: DeviceState;

    try {
      state = await this.#ipc.invoke('devices_status', { nodeId });
    } catch {
      state = { kind: 'offline' };
    }

    if (load === this.#loads) {
      this.statuses = { ...this.statuses, [nodeId]: state };
    }
  }
}
