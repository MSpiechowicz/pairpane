import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { DeviceSharing } from '$lib/ipc/bindings/DeviceSharing';

import { devicesBackend, ONE, paired, sharedFolder, sharingOf } from '../../../tests/devices';
import DevicesDialog from './DevicesDialog.svelte';
import SharingPanel from './SharingPanel.svelte';

const laptop = paired(ONE, 'Laptop');
const docs = sharedFolder('Docs');
const photos = sharedFolder('Photos', true);

async function open(start: DeviceSharing = sharingOf(ONE), answers: Parameters<typeof devicesBackend>[1] = {}) {
  const backend = devicesBackend([laptop], { devices_sharing: () => start, ...answers });
  const onClose = vi.fn();
  render(SharingPanel, { ipc: backend.ipc, device: laptop, onClose });
  await screen.findByRole('group', { name: /can see on this computer/ });

  return { backend, onClose };
}

const choice = (name: string) => screen.getByRole('radio', { name });
const changes = (backend: Awaited<ReturnType<typeof open>>['backend']) => backend.calls('devices_sharing_change');

beforeEach(() => vi.useFakeTimers({ shouldAdvanceTime: true }));
afterEach(() => vi.useRealTimers());

describe('SharingPanel', () => {
  it('offers the three choices with what each means, Inbox only chosen by default', async () => {
    await open();

    expect(choice('Inbox only')).toBeChecked();
    expect(choice('Inbox only')).toHaveAccessibleDescription('Sees only the Inbox folder.');
    expect(choice('Selected folders')).not.toBeChecked();
    expect(choice('Full access')).toHaveAccessibleDescription('Sees and changes everything in your home folder and on the whole disk.');
    expect(screen.getByText(/Links inside shared folders are never followed\./)).toBeInTheDocument();
    expect(screen.getByText(/the device can add, change and delete files there/)).toBeInTheDocument();
    expect(screen.queryByText(/can only read/)).toBeNull();
    expect(screen.queryByRole('button', { name: 'Add folder…' })).toBeNull();
  });

  it('sends the access that is chosen and shows the answer', async () => {
    const { backend } = await open(sharingOf(ONE), { devices_sharing_change: () => sharingOf(ONE, 'folders') });

    await fireEvent.click(choice('Selected folders'));

    await waitFor(() => expect(choice('Selected folders')).toBeChecked());
    expect(changes(backend)).toEqual([{ nodeId: ONE, change: { kind: 'access', access: 'folders' } }]);
    expect(screen.getByRole('button', { name: 'Add folder…' })).toBeInTheDocument();
  });

  it('keeps the old choice and says so when full access is refused', async () => {
    await open(sharingOf(ONE), { devices_sharing_change: () => Promise.reject({ code: 'forbidden', message: 'Full access was not confirmed.' }) });

    await fireEvent.click(choice('Full access'));

    expect(await screen.findByRole('alert')).toHaveTextContent('Full access was not confirmed.');
    await waitFor(() => expect(choice('Inbox only')).toBeChecked());
    expect(choice('Full access')).not.toBeChecked();
  });

  it('shows a declined writing question as a failure and keeps the folder as it was', async () => {
    const { backend } = await open(sharingOf(ONE, 'folders', [docs]), {
      devices_sharing_change: () => Promise.reject({ code: 'forbidden', message: 'Writing was not allowed.' }),
      devices_share_add: () => Promise.reject({ code: 'forbidden', message: 'Writing was not allowed.' }),
    });

    await fireEvent.click(screen.getByRole('button', { name: 'Change Docs to read & write' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('Writing was not allowed.');
    expect(screen.getByRole('button', { name: 'Change Docs to read & write' })).toHaveTextContent('Read-only');

    await fireEvent.click(screen.getByRole('checkbox', { name: 'Allow writing in it' }));
    await fireEvent.click(screen.getByRole('button', { name: 'Add folder…' }));
    await waitFor(() => expect(backend.calls('devices_share_add')).toHaveLength(1));
    expect(await screen.findByRole('alert')).toHaveTextContent('Writing was not allowed.');
    expect(screen.getByRole('list', { name: 'Shared folders' })).toHaveTextContent('Docs');
  });

  it('lists the shared folders with their names, paths and whether the device may write', async () => {
    await open(sharingOf(ONE, 'folders', [docs, photos]));

    const list = screen.getByRole('list', { name: 'Shared folders' });
    const [first, second] = within(list).getAllByRole('listitem');
    expect(first).toHaveTextContent('Docs');
    expect(first).toHaveTextContent('/home/me/Docs');
    expect(within(first).getByRole('button', { name: 'Change Docs to read & write' })).toHaveTextContent('Read-only');
    expect(within(second).getByRole('button', { name: 'Change Photos to read-only' })).toHaveTextContent('Read & write');
  });

  it('says that no folder is shared yet', async () => {
    await open(sharingOf(ONE, 'folders'));

    expect(screen.getByText('No folder is shared yet.')).toBeInTheDocument();
  });

  it('changes whether the device may write, and takes a folder away', async () => {
    const { backend } = await open(sharingOf(ONE, 'folders', [docs, photos]), {
      devices_sharing_change: ({ change }: { change: { kind: string } }) =>
        change.kind === 'writable' ? sharingOf(ONE, 'folders', [sharedFolder('Docs', true), photos]) : sharingOf(ONE, 'folders', [sharedFolder('Docs', true)]),
    });

    await fireEvent.click(screen.getByRole('button', { name: 'Change Docs to read & write' }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Change Docs to read-only' })).toBeInTheDocument());
    await fireEvent.click(screen.getByRole('button', { name: 'Remove Photos' }));

    await waitFor(() => expect(screen.queryByText('Photos')).toBeNull());
    expect(changes(backend)).toEqual([
      { nodeId: ONE, change: { kind: 'writable', name: 'Docs', writable: true } },
      { nodeId: ONE, change: { kind: 'remove', name: 'Photos' } },
    ]);
  });

  it('asks the app for a folder, with the writing choice, and shows the folder it added', async () => {
    const { backend } = await open(sharingOf(ONE, 'folders'), { devices_share_add: () => sharingOf(ONE, 'folders', [docs]) });

    await fireEvent.click(screen.getByRole('checkbox', { name: 'Allow writing in it' }));
    await fireEvent.click(screen.getByRole('button', { name: 'Add folder…' }));

    expect(await screen.findByRole('list', { name: 'Shared folders' })).toHaveTextContent('Docs');
    expect(backend.calls('devices_share_add')).toEqual([{ nodeId: ONE, writable: true }]);
  });

  it('changes nothing when the folder picker is cancelled', async () => {
    const { backend } = await open(sharingOf(ONE, 'folders', [docs]), { devices_share_add: () => null });

    await fireEvent.click(screen.getByRole('button', { name: 'Add folder…' }));

    await waitFor(() => expect(backend.calls('devices_share_add')).toHaveLength(1));
    expect(screen.getByRole('list', { name: 'Shared folders' })).toHaveTextContent('Docs');
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('says why it could not be opened, and Try again reads it again', async () => {
    let fail = true;
    const backend = devicesBackend([laptop], {
      devices_sharing: () => (fail ? Promise.reject({ code: 'internal', message: 'The device link is not running.' }) : sharingOf(ONE)),
    });
    render(SharingPanel, { ipc: backend.ipc, device: laptop, onClose: vi.fn() });
    expect(await screen.findByRole('alert')).toHaveTextContent('The device link is not running.');

    fail = false;
    await fireEvent.click(screen.getByRole('button', { name: 'Try again' }));

    expect(await screen.findByRole('radio', { name: 'Inbox only' })).toBeChecked();
  });

  it('opens with Close focused, and Escape and Close leave', async () => {
    const { onClose } = await open();
    expect(screen.getByRole('button', { name: 'Close' })).toHaveFocus();

    await fireEvent.keyDown(document.activeElement as HTMLElement, { key: 'Escape' });
    await fireEvent.click(screen.getByRole('button', { name: 'Close' }));

    expect(onClose).toHaveBeenCalledTimes(2);
  });
});

describe('the Sharing button of a device', () => {
  it('opens the panel of that device from the Devices dialog, and closing it leaves the dialog open', async () => {
    const backend = devicesBackend([laptop, paired('0f9e8d7c6b5a49382716f5e4d3c2b1a0', 'Phone')]);
    render(DevicesDialog, { ipc: backend.ipc, onClose: vi.fn() });
    await screen.findByRole('group', { name: 'This device' });

    await fireEvent.click(screen.getByRole('button', { name: 'Sharing with Phone' }));

    expect(await screen.findByRole('dialog', { name: 'Sharing with Phone' })).toBeInTheDocument();
    expect(backend.calls('devices_sharing')).toEqual([{ nodeId: '0f9e8d7c6b5a49382716f5e4d3c2b1a0' }]);

    await fireEvent.click(within(screen.getByRole('dialog', { name: 'Sharing with Phone' })).getByRole('button', { name: 'Close' }));

    expect(screen.queryByRole('dialog', { name: 'Sharing with Phone' })).toBeNull();
    expect(screen.getByRole('dialog', { name: 'Devices' })).toBeInTheDocument();
  });

  it('lets the clipboard of the device in by default, and saves the box when it is changed', async () => {
    const { backend } = await open();
    const box = screen.getByRole('checkbox', { name: 'Accept clipboard from Laptop' });
    expect(box).toBeChecked();

    await fireEvent.click(box);

    await waitFor(() => expect(backend.calls('devices_clip_accept_set')).toEqual([{ nodeId: ONE, accept: false }]));
    expect(box).not.toBeChecked();
  });

  it('shows a clipboard that is refused as the box was, with the reason', async () => {
    await open(sharingOf(ONE), { devices_clip_accept: () => false, devices_clip_accept_set: () => Promise.reject({ code: 'io', message: 'The clipboard setting could not be saved.' }) });
    const box = screen.getByRole('checkbox', { name: 'Accept clipboard from Laptop' });
    expect(box).not.toBeChecked();

    await fireEvent.click(box);

    expect(await screen.findByRole('alert')).toHaveTextContent('The clipboard setting could not be saved.');
    await waitFor(() => expect(box).not.toBeChecked());
  });

  it('offers to keep the clipboards in step, off by default, with what it means', async () => {
    await open();
    const box = screen.getByRole('checkbox', { name: 'Keep clipboard in step with Laptop' });

    expect(box).not.toBeChecked();
    expect(box).toBeEnabled();
    expect(box).toHaveAccessibleDescription(
      'Both computers must turn this on. Items marked as passwords are never sent. Larger items are asked about first.',
    );
  });

  it('saves keeping in step and shows it', async () => {
    const { backend } = await open();
    const box = screen.getByRole('checkbox', { name: 'Keep clipboard in step with Laptop' });

    await fireEvent.click(box);

    await waitFor(() => expect(backend.calls('devices_clip_sync_set')).toEqual([{ nodeId: ONE, sync: true }]));
    await waitFor(() => expect(box).toBeChecked());
    expect(screen.getByRole('checkbox', { name: 'Accept clipboard from Laptop' })).toBeChecked();
  });

  it('cannot keep in step while the clipboard is not accepted, and turning acceptance off ends it', async () => {
    await open();
    const accept = screen.getByRole('checkbox', { name: 'Accept clipboard from Laptop' });
    const sync = screen.getByRole('checkbox', { name: 'Keep clipboard in step with Laptop' });
    await fireEvent.click(sync);
    await waitFor(() => expect(sync).toBeChecked());
    await waitFor(() => expect(accept).toBeEnabled());

    await fireEvent.click(accept);

    await waitFor(() => expect(accept).not.toBeChecked());
    expect(sync).not.toBeChecked();
    expect(sync).toBeDisabled();
  });

  it('shows keeping in step as it was, with the reason, when it is refused', async () => {
    await open(sharingOf(ONE), { devices_clip_sync_set: () => Promise.reject({ code: 'io', message: 'The clipboard setting could not be saved.' }) });
    const box = screen.getByRole('checkbox', { name: 'Keep clipboard in step with Laptop' });

    await fireEvent.click(box);

    expect(await screen.findByRole('alert')).toHaveTextContent('The clipboard setting could not be saved.');
    await waitFor(() => expect(box).not.toBeChecked());
  });

  it('starts with keeping in step on when the app says it is on', async () => {
    await open(sharingOf(ONE), { devices_clip_sync: () => true });

    expect(screen.getByRole('checkbox', { name: 'Keep clipboard in step with Laptop' })).toBeChecked();
  });
});
