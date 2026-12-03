import { describe, expect, it } from 'vitest';

import type { DeviceSharing } from '$lib/ipc/bindings/DeviceSharing';

import { devicesBackend, ONE, paired, sharedFolder, sharingOf } from '../../../tests/devices';
import { Sharing } from './sharing.svelte';

const docs = sharedFolder('Docs');

/** A device that shares `start`, and the controller of its sharing. */
function world(start: DeviceSharing = sharingOf(ONE), answers: Parameters<typeof devicesBackend>[1] = {}) {
  const backend = devicesBackend([paired(ONE, 'Laptop')], { devices_sharing: () => start, ...answers });

  return { backend, sharing: new Sharing(backend.ipc, ONE) };
}

describe('Sharing', () => {
  it('reads what the device may reach', async () => {
    const { sharing } = world(sharingOf(ONE, 'folders', [docs]));

    await sharing.load();

    expect(sharing.current).toEqual(sharingOf(ONE, 'folders', [docs]));
    expect(sharing.error).toBeUndefined();
  });

  it('says why it could not be read, and reads again', async () => {
    let fail = true;
    const { sharing } = world(sharingOf(ONE), {
      devices_sharing: () => (fail ? Promise.reject({ code: 'internal', message: 'The device link is not running.' }) : sharingOf(ONE)),
    });
    await sharing.load();
    expect(sharing.error).toBe('The device link is not running.');

    fail = false;
    await sharing.load();

    expect(sharing.error).toBeUndefined();
    expect(sharing.current?.access).toBe('inbox');
  });

  it('sends each change for the device and takes what the app answers', async () => {
    const { backend, sharing } = world();
    const answers = [sharingOf(ONE, 'folders'), sharingOf(ONE, 'folders', [docs]), sharingOf(ONE, 'folders', [sharedFolder('Docs', true)]), sharingOf(ONE, 'folders')];
    backend.invoke.mockImplementation(async (name: string) => (name === 'devices_sharing_change' ? (answers.shift() ?? null) : null));

    await sharing.setAccess('folders');
    expect(sharing.current?.access).toBe('folders');
    await sharing.setWritable('Docs', true);
    expect(sharing.current?.folders).toEqual([docs]);
    await sharing.remove('Docs');

    expect(backend.calls('devices_sharing_change')).toEqual([
      { nodeId: ONE, change: { kind: 'access', access: 'folders' } },
      { nodeId: ONE, change: { kind: 'writable', name: 'Docs', writable: true } },
      { nodeId: ONE, change: { kind: 'remove', name: 'Docs' } },
    ]);
    expect(sharing.current).toEqual(sharingOf(ONE, 'folders', [sharedFolder('Docs', true)]));
  });

  it('asks the app to pick a folder, never sending a path, and takes the list it answers', async () => {
    const { backend, sharing } = world(sharingOf(ONE, 'folders'), { devices_share_add: () => sharingOf(ONE, 'folders', [docs]) });
    await sharing.load();

    await sharing.addFolder(true);

    expect(backend.calls('devices_share_add')).toEqual([{ nodeId: ONE, writable: true }]);
    expect(sharing.current?.folders).toEqual([docs]);
  });

  it('changes nothing when the user picks no folder', async () => {
    const { sharing } = world(sharingOf(ONE, 'folders', [docs]), { devices_share_add: () => null });
    await sharing.load();

    await sharing.addFolder(false);

    expect(sharing.current?.folders).toEqual([docs]);
    expect(sharing.failure).toBeUndefined();
    expect(sharing.busy).toBe(false);
  });

  it('keeps what it had and says why when a change is refused', async () => {
    const { sharing } = world(sharingOf(ONE), { devices_sharing_change: () => Promise.reject({ code: 'forbidden', message: 'Full access was not confirmed.' }) });
    await sharing.load();

    await sharing.setAccess('full');

    expect(sharing.current?.access).toBe('inbox');
    expect(sharing.failure).toBe('Full access was not confirmed.');
    expect(sharing.busy).toBe(false);
  });

  it('starts no change while one is on its way', async () => {
    let finish: (sharing: DeviceSharing) => void = () => {};
    const { backend, sharing } = world(sharingOf(ONE), { devices_sharing_change: () => new Promise((resolve) => (finish = resolve)) });
    await sharing.load();

    const first = sharing.setAccess('folders');
    await sharing.remove('Docs');
    expect(sharing.busy).toBe(true);
    finish(sharingOf(ONE, 'folders'));
    await first;

    expect(backend.calls('devices_sharing_change')).toHaveLength(1);
    expect(sharing.busy).toBe(false);
  });

  it('hears nothing once it is closed', async () => {
    let finish: (sharing: DeviceSharing) => void = () => {};
    const { sharing } = world(sharingOf(ONE), { devices_sharing_change: () => new Promise((resolve) => (finish = resolve)) });
    await sharing.load();

    const pending = sharing.setAccess('folders');
    sharing.close();
    finish(sharingOf(ONE, 'folders'));
    await pending;

    expect(sharing.current?.access).toBe('inbox');
  });

  it('reads whether the device may send its clipboard here, and whether the clipboards are kept in step', async () => {
    const { backend, sharing } = world(sharingOf(ONE), { devices_clip_accept: () => false, devices_clip_sync: () => false });

    await sharing.load();

    expect(backend.calls('devices_clip_accept')).toEqual([{ nodeId: ONE }]);
    expect(backend.calls('devices_clip_sync')).toEqual([{ nodeId: ONE }]);
    expect(sharing.clipAccept).toBe(false);
    expect(sharing.clipSync).toBe(false);
  });

  it('sends whether the clipboard is accepted and shows what the app says once it has taken it', async () => {
    const { backend, sharing } = world();
    await sharing.load();
    expect(sharing.clipAccept).toBe(true);

    await sharing.setClipAccept(false);

    expect(backend.calls('devices_clip_accept_set')).toEqual([{ nodeId: ONE, accept: false }]);
    expect(sharing.clipAccept).toBe(false);
    expect(sharing.failure).toBeUndefined();
  });

  it('keeps the clipboard as it was and says why when the change is refused', async () => {
    const { sharing } = world(sharingOf(ONE), {
      devices_clip_accept_set: () => Promise.reject({ code: 'io', message: 'The clipboard setting could not be saved.' }),
    });
    await sharing.load();

    await sharing.setClipAccept(false);

    expect(sharing.clipAccept).toBe(true);
    expect(sharing.failure).toBe('The clipboard setting could not be saved.');
    expect(sharing.busy).toBe(false);
  });

  it('sends whether the clipboards are kept in step, and reads both settings again because starting also accepts', async () => {
    const { backend, sharing } = world();
    await sharing.load();
    await sharing.setClipAccept(false);
    expect([sharing.clipAccept, sharing.clipSync]).toEqual([false, false]);

    await sharing.setClipSync(true);

    expect(backend.calls('devices_clip_sync_set')).toEqual([{ nodeId: ONE, sync: true }]);
    expect([sharing.clipAccept, sharing.clipSync]).toEqual([true, true]);
  });

  it('turns the keeping in step off with the acceptance', async () => {
    const { sharing } = world();
    await sharing.load();
    await sharing.setClipSync(true);
    expect([sharing.clipAccept, sharing.clipSync]).toEqual([true, true]);

    await sharing.setClipAccept(false);

    expect([sharing.clipAccept, sharing.clipSync]).toEqual([false, false]);
  });

  it('keeps the clipboards as they were and says why when keeping them in step is refused', async () => {
    const { backend, sharing } = world(sharingOf(ONE), {
      devices_clip_sync_set: () => Promise.reject({ code: 'io', message: 'The clipboard setting could not be saved.' }),
    });
    await sharing.load();

    await sharing.setClipSync(true);

    expect(sharing.clipSync).toBe(false);
    expect(sharing.failure).toBe('The clipboard setting could not be saved.');
    expect(sharing.busy).toBe(false);
    expect(backend.calls('devices_clip_sync')).toHaveLength(1);
  });
});
