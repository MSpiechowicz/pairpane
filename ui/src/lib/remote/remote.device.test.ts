import { describe, expect, it, vi } from 'vitest';

import type { ConnectOutcome } from '$lib/ipc/bindings/ConnectOutcome';
import { PaneTabs } from '$lib/panes/tabs.svelte';

import { arrive, entry, fakeBackend } from '../../../tests/panes';
import { Remote } from './remote.svelte';

const NODE = 'a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6';
const CONNECTED: ConnectOutcome = { kind: 'connected', site: 7, label: 'Laptop', home: '/' };

/** Two panes (the right one active, in `/work`) and a controller whose `devices_connect` answers as `connect` says. */
async function world(connect: () => unknown) {
  const backend = fakeBackend({ devices_connect: connect as never });
  const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
  await panes.right.view.listing.open('/work');
  arrive(backend.last(), '/work', [entry('a.txt')]);
  const say = vi.fn();

  return { backend, panes, say, remote: new Remote(backend.ipc, panes, () => 'right', say) };
}

const connects = (backend: Awaited<ReturnType<typeof world>>['backend']) =>
  backend.invoke.mock.calls.filter(([name]) => name === 'devices_connect').map(([, args]) => args);

describe('Remote.connectDevice', () => {
  it('opens the device in the active pane at the root it answers with', async () => {
    const { backend, remote, say } = await world(() => CONNECTED);

    await remote.connectDevice(NODE);

    expect(connects(backend)).toEqual([{ nodeId: NODE }]);
    expect(backend.last().args).toMatchObject({ pane: 'right', site: 7, dir: '/', child: null });
    expect(remote.busy).toBe(false);
    expect(say).not.toHaveBeenCalled();
  });

  it('says what the app answered when it refuses, and opens nothing', async () => {
    const { backend, panes, remote, say } = await world(() => Promise.reject({ code: 'forbidden', message: 'Laptop is not reachable.' }));
    const opened = backend.opens.length;

    await remote.connectDevice(NODE);

    expect(say).toHaveBeenCalledWith('Laptop is not reachable.', true);
    expect(backend.opens).toHaveLength(opened);
    expect(panes.right.view.listing.remote).toBeUndefined();
    expect(remote.busy).toBe(false);
  });

  it('does not start a second connection while one is being made', async () => {
    let finish: (outcome: ConnectOutcome) => void = () => {};
    const { backend, remote } = await world(() => new Promise((resolve) => (finish = resolve)));

    const first = remote.connectDevice(NODE);
    await remote.connectDevice(NODE);
    finish(CONNECTED);
    await first;

    expect(connects(backend)).toHaveLength(1);
  });

  it('closes a connection that came through after the dialogs were closed, when no pane shows it', async () => {
    let finish: (outcome: ConnectOutcome) => void = () => {};
    const { backend, remote } = await world(() => new Promise((resolve) => (finish = resolve)));

    const pending = remote.connectDevice(NODE);
    remote.close();
    finish(CONNECTED);
    await pending;

    expect(backend.invoke).toHaveBeenCalledWith('remote_disconnect', { site: 7 });
  });
});
