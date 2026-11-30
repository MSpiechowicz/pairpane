import { describe, expect, it } from 'vitest';

import { PaneTabs } from '$lib/panes/tabs.svelte';

import { deliverRemote, entry, fakeBackend } from '../../../tests/panes';
import { fileTarget, Viewer } from './viewer.svelte';

const OPENED = { session: 4, name: 'a.txt', size: 1536, modified: 1_700_000_000, kind: { kind: 'text' }, encoding: 'UTF-8' };

/** The left pane lists `/srv` (docs, a.txt) on the server 7, the right one `/work` (b.txt) on this computer. */
async function world(answers: Parameters<typeof fakeBackend>[0] = { remote_view_open: () => OPENED as never }) {
  const backend = fakeBackend(answers);
  const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
  await deliverRemote(backend, panes.left.view.listing, '/srv', [entry('docs', 'dir'), entry('a.txt')], 7);
  panes.left.view.setCursor(2);
  const viewer = new Viewer(backend.ipc, panes, () => 'left');
  const sent = (name: string) => backend.invoke.mock.calls.filter(([command]) => command === name).map(([, args]) => args);

  return { backend, panes, viewer, sent };
}

describe('the file under the cursor of a pane on a server', () => {
  it('is a target in the folder on the server, with the server it is on', async () => {
    const { panes, viewer } = await world();

    expect(fileTarget(panes.left.view, entry('a.txt'))).toEqual({ path: '/srv', name: 'a.txt', site: 7 });
    expect(viewer.editable).toEqual({ path: '/srv', name: 'a.txt', site: 7 });
  });

  it('is edited, but not followed by the quick view; a folder is no file for either', async () => {
    const { panes, viewer } = await world();

    expect(viewer.under).toBeUndefined();
    panes.left.view.setCursor(1);

    expect(viewer.editable).toBe('folder');
    expect(viewer.under).toBeUndefined();
  });

  it('is shown by F3 from the server: a viewer session by server, folder and name, no local read', async () => {
    const { viewer, sent } = await world();

    viewer.open();

    expect(viewer.overlay?.site).toBe(7);
    expect(sent('remote_view_open')).toEqual([{ site: 7, dir: '/srv', name: 'a.txt' }]);
    expect(sent('view_open')).toEqual([]);
    expect(sent('archive_view_open')).toEqual([]);
  });

  it('shows what the server says of the file, and ends the session when closed', async () => {
    const { viewer, sent } = await world();

    viewer.open();
    await expect.poll(() => viewer.overlay?.status).toBe('ready');

    expect(viewer.overlay).toMatchObject({ id: 4, size: 1536, kind: 'text' });
    expect(viewer.overlay?.opened).toMatchObject({ name: 'a.txt', modified: 1_700_000_000 });
    viewer.close();

    expect(sent('view_close')).toEqual([{ session: 4 }]);
  });

  it('is told in the viewer when the server refuses it', async () => {
    const refuse = () => Promise.reject({ code: 'invalid', message: 'This file is too big to view from the server — copy it here first (F5)' });
    const { viewer } = await world({ remote_view_open: refuse });

    viewer.open();
    await expect.poll(() => viewer.overlay?.status).toBe('failed');

    expect(viewer.overlay?.error).toBe('This file is too big to view from the server — copy it here first (F5)');
  });

  it('is shown with the word on why when the editor sends it (too large to edit)', async () => {
    const { viewer, sent } = await world();

    viewer.openAt({ path: '/srv', name: 'a.txt', site: 7 }, 'too large to edit');

    expect(viewer.overlay?.notice).toBe('too large to edit');
    expect(sent('remote_view_open')).toHaveLength(1);
  });

  it('nothing is opened on `..` or a folder', async () => {
    const { panes, viewer, sent } = await world();

    panes.left.view.setCursor(1);
    viewer.open();
    panes.left.view.setCursor(0);
    viewer.open();

    expect(viewer.overlay).toBeUndefined();
    expect(sent('remote_view_open')).toEqual([]);
  });
});
