import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';

import type { InboxSetting as Setting } from '$lib/ipc/bindings/InboxSetting';

import { devicesBackend } from '../../../tests/devices';
import InboxSetting from './InboxSetting.svelte';

const standard: Setting = { path: '/home/me/Downloads/Pairpane', chosen: false };
const chosen: Setting = { path: '/mnt/data/Received', chosen: true };

async function open(start: Setting, answers: Parameters<typeof devicesBackend>[1] = {}) {
  const backend = devicesBackend([], { devices_inbox: () => start, ...answers });
  render(InboxSetting, { ipc: backend.ipc });
  await screen.findByText(start.path ?? 'Not set');

  return backend;
}

const folder = () => screen.getByLabelText('Inbox folder');
const change = () => screen.getByRole('button', { name: 'Change…' });
const reset = () => screen.getByRole('button', { name: 'Reset to default' });

describe('InboxSetting', () => {
  it('says what the folder is for and shows where it is', async () => {
    await open(standard);

    expect(screen.getByText('Files that paired devices send to this computer land here. Every paired device can see what is in this folder.')).toBeInTheDocument();
    expect(folder()).toHaveTextContent('/home/me/Downloads/Pairpane');
  });

  it('says when no folder is set', async () => {
    await open({ path: null, chosen: false });

    expect(folder()).toHaveTextContent('Not set');
  });

  it('shows the folder that Change picks, and asks the app for it without a path', async () => {
    const backend = await open(standard, { devices_inbox_choose: () => chosen });

    await fireEvent.click(change());

    await waitFor(() => expect(folder()).toHaveTextContent('/mnt/data/Received'));
    expect(backend.calls('devices_inbox_choose')).toEqual([undefined]);
  });

  it('keeps the folder when the picker is cancelled', async () => {
    const backend = await open(chosen, { devices_inbox_choose: () => null });

    await fireEvent.click(change());

    await waitFor(() => expect(backend.calls('devices_inbox_choose')).toHaveLength(1));
    expect(folder()).toHaveTextContent('/mnt/data/Received');
    expect(reset()).toBeEnabled();
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('can be reset only when the folder was chosen, and shows the default after it', async () => {
    const backend = await open(chosen, { devices_inbox_reset: () => standard });
    expect(reset()).toBeEnabled();

    await fireEvent.click(reset());

    await waitFor(() => expect(folder()).toHaveTextContent('/home/me/Downloads/Pairpane'));
    expect(backend.calls('devices_inbox_reset')).toHaveLength(1);
    expect(reset()).toBeDisabled();
  });

  it('has Reset off for the default folder', async () => {
    await open(standard);

    expect(reset()).toBeDisabled();
  });

  it('shows why a change failed and keeps the folder', async () => {
    await open(chosen, { devices_inbox_choose: () => Promise.reject({ code: 'invalidInput', message: 'That folder cannot be the Inbox.' }) });

    await fireEvent.click(change());

    expect(await screen.findByRole('alert')).toHaveTextContent('That folder cannot be the Inbox.');
    expect(folder()).toHaveTextContent('/mnt/data/Received');
    expect(change()).toBeEnabled();
  });

  it('shows why the folder could not be read', async () => {
    const backend = devicesBackend([], { devices_inbox: () => Promise.reject({ code: 'internal', message: 'The device link is not running.' }) });
    render(InboxSetting, { ipc: backend.ipc });

    expect(await screen.findByRole('alert')).toHaveTextContent('The device link is not running.');
    expect(folder()).toHaveTextContent('Unknown');
    expect(folder()).not.toHaveTextContent('Reading…');
    expect(reset()).toBeDisabled();
  });
});
