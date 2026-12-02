import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';

import type { ConnectOutcome } from '$lib/ipc/bindings/ConnectOutcome';
import type { DeviceStatus } from '$lib/ipc/bindings/DeviceStatus';
import { PaneTabs } from '$lib/panes/tabs.svelte';
import { Volumes } from '$lib/panes/volumes.svelte';
import { Remote } from '$lib/remote/remote.svelte';

import { ONE, paired, TWO } from '../../../tests/devices';
import { arrive, deliverRemote, entry, fakeBackend, remoteStart } from '../../../tests/panes';
import DriveMenu from './DriveMenu.svelte';

const THREE = '11223344556677889900aabbccddeeff';

const laptop = paired(ONE, 'Laptop');
const phone = paired(TWO, 'Phone');
const tablet = paired(THREE, 'Tablet');
const CONNECTED: ConnectOutcome = { kind: 'connected', site: 9, label: 'Laptop', home: '/' };

type Answers = Parameters<typeof fakeBackend>[0];

/** A drive menu of the left pane (in `/work`, or on the device 9 with `onDevice`) of an app that has these devices paired and these `statuses`. */
async function menu(devices = [laptop], statuses: Record<string, DeviceStatus | Promise<DeviceStatus>> = {}, answers: Answers = {}, onDevice = false) {
  const backend = fakeBackend({
    devices_list: () => devices,
    devices_status: ({ nodeId }: { nodeId: string }) => statuses[nodeId] ?? { kind: 'online', name: 'x' },
    devices_connect: () => CONNECTED,
    ...answers,
  });
  const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
  await panes.left.view.listing.open('/work');
  arrive(backend.last(), '/work', [entry('a.txt')]);
  if (onDevice) {
    await deliverRemote(backend, panes.left.view.listing, '/', [entry('b.txt')], 9, 'Laptop');
  }

  const say = vi.fn();
  const remote = new Remote(backend.ipc, panes, () => 'left', say);
  const onClose = vi.fn();
  render(DriveMenu, { tabs: panes.left, volumes: new Volumes(backend.ipc), remote, onClose });
  await tick();

  return { backend, panes, say, onClose };
}

const device = (name: string) => screen.getByRole('option', { name: new RegExp(`^${name}`) });

describe('DriveMenu and paired devices', () => {
  it('lists each paired device after the drives with whether it is there', async () => {
    const never = new Promise<DeviceStatus>(() => {});
    await menu([laptop, phone, tablet, paired('c0ffee', 'Stale')], {
      [ONE]: { kind: 'online', name: 'Laptop' },
      [TWO]: { kind: 'offline' },
      [THREE]: { kind: 'refused' },
      c0ffee: never,
    });

    await waitFor(() => expect(device('Laptop')).toHaveTextContent('Online'));
    expect(device('Phone')).toHaveTextContent('Offline');
    expect(device('Tablet')).toHaveTextContent('Not paired there');
    expect(device('Stale')).toHaveTextContent('Checking…');
    expect(screen.getByText('Paired devices')).toBeInTheDocument();
  });

  it('dims a device that is not online, and keeps it selectable', async () => {
    await menu([laptop, phone], { [TWO]: { kind: 'offline' } });
    await waitFor(() => expect(device('Phone')).toHaveTextContent('Offline'));

    expect(within(device('Phone')).getByText('Phone')).toHaveClass('dim');
    expect(within(device('Laptop')).getByText('Laptop')).not.toHaveClass('dim');
  });

  it('shows no section when no device is paired', async () => {
    const { backend } = await menu([]);

    expect(screen.queryByText('Paired devices')).toBeNull();
    expect(backend.invoke.mock.calls.filter(([name]) => name === 'devices_status')).toEqual([]);
  });

  it('shows no section when the devices cannot be listed', async () => {
    await menu([], {}, { devices_list: () => Promise.reject({ code: 'internal', message: 'no link' }) });

    expect(screen.queryByText('Paired devices')).toBeNull();
  });

  it('opens the chosen device in the pane at its root, and closes the menu', async () => {
    const { backend, panes, onClose } = await menu([laptop, phone]);
    await waitFor(() => expect(device('Laptop')).toHaveTextContent('Online'));

    await fireEvent.click(device('Laptop'));

    expect(backend.invoke).toHaveBeenCalledWith('devices_connect', { nodeId: ONE });
    expect(onClose).toHaveBeenCalledWith(true);
    await waitFor(() => expect(backend.last().args).toMatchObject({ pane: 'left', site: 9, dir: '/' }));
    backend.last().emit(remoteStart(9, 'Laptop', '/', 0));
    expect(panes.left.view.listing.remote).toMatchObject({ site: 9, label: 'Laptop' });
  });

  it('opens a device that is offline too', async () => {
    const { backend } = await menu([phone], { [TWO]: { kind: 'offline' } });
    await waitFor(() => expect(device('Phone')).toHaveTextContent('Offline'));

    await fireEvent.keyDown(screen.getByRole('listbox', { name: 'Drives' }), { key: 'End' });
    await fireEvent.keyDown(screen.getByRole('listbox', { name: 'Drives' }), { key: 'Enter' });

    expect(backend.invoke).toHaveBeenCalledWith('devices_connect', { nodeId: TWO });
  });

  it('tells why the device could not be opened and leaves the pane where it was', async () => {
    const { panes, say } = await menu([laptop], {}, { devices_connect: () => Promise.reject({ code: 'forbidden', message: 'Laptop is not reachable.' }) });
    await waitFor(() => expect(device('Laptop')).toHaveTextContent('Online'));

    await fireEvent.click(device('Laptop'));

    await waitFor(() => expect(say).toHaveBeenCalledWith('Laptop is not reachable.', true));
    expect(panes.left.view.listing.remote).toBeUndefined();
  });

  it('still offers to disconnect from a device the pane is on', async () => {
    const { backend, panes } = await menu([laptop], {}, {}, true);

    await fireEvent.click(screen.getByRole('button', { name: 'Disconnect from Laptop' }));
    await tick();

    expect(backend.invoke).toHaveBeenCalledWith('remote_disconnect', { site: 9 });
    expect(panes.left.tabs[0].remote).toBeUndefined();
  });
});
