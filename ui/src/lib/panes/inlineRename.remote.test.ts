import { describe, expect, it, vi } from 'vitest';

import { IpcFailure } from '$lib/ipc/transport';

import { deliver, deliverRemote, entry, fakeBackend } from '../../../tests/panes';
import { InlineRename } from './inlineRename.svelte';
import { PaneView } from './view.svelte';

/** A pane that lists `/srv` (a.txt) on a server (site 4), and a field that renames in it, with what it tells. */
async function world(answers: Parameters<typeof fakeBackend>[0] = {}) {
  const backend = fakeBackend(answers);
  const view = new PaneView(backend.ipc, 'left');
  await deliverRemote(backend, view.listing, '/srv', [entry('a.txt')], 4);
  view.setCursor(1);

  const [notify, changed] = [vi.fn(), vi.fn()];
  const rename = new InlineRename(backend.ipc, notify, changed);
  const sent = (command: string) => backend.invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);

  return { backend, view, rename, notify, changed, sent };
}

describe('renaming in place in a folder on a server', () => {
  it('opens on the item under the cursor, in the folder of the server', async () => {
    const { view, rename } = await world();

    rename.begin(view, 0);

    expect(rename.current).toMatchObject({ path: '/srv', name: 'a.txt', dir: false, site: 4 });
    expect(rename.value).toBe('a.txt');
  });

  it('Enter asks the server (not this computer), tells that the folder changed, and points the cursor at the new name', async () => {
    const { view, rename, changed, sent } = await world({ ops_remote_rename: () => null });
    rename.begin(view, 0);
    rename.value = 'b.txt';

    await rename.commit();

    expect(sent('ops_remote_rename')).toEqual([{ site: 4, dir: '/srv', from: 'a.txt', to: 'b.txt' }]);
    expect(sent('ops_rename')).toEqual([]);
    expect(changed).toHaveBeenCalledExactlyOnceWith({ site: 4, dir: '/srv' });
    expect(rename.current).toBeUndefined();
  });

  it('a refusal says why and leaves the field open, and the folder is listed again, as the rename may have been done', async () => {
    const { view, rename, notify, changed } = await world({
      ops_remote_rename: () => {
        throw new IpcFailure({ code: 'io', message: 'An item with that name already exists.' });
      },
    });
    rename.begin(view, 0);
    rename.value = 'b.txt';

    await rename.commit();

    expect(notify).toHaveBeenCalledWith('An item with that name already exists.');
    expect(changed).toHaveBeenCalledExactlyOnceWith({ site: 4, dir: '/srv' });
    expect(view.entryAt(view.cursor)?.name).toBe('a.txt');
    expect(rename.current).toBeDefined();
    expect(rename.busy).toBe(false);
  });

  it('a folder on this computer is renamed as before, with no word to the server', async () => {
    const backend = fakeBackend({ ops_rename: () => null });
    const view = new PaneView(backend.ipc, 'left');
    await deliver(backend, () => view.listing.open('/work'), '/work', [entry('a.txt')]);
    view.setCursor(1);
    const changed = vi.fn();
    const rename = new InlineRename(backend.ipc, vi.fn(), changed);

    rename.begin(view, 0);
    rename.value = 'b.txt';
    await rename.commit();

    expect(backend.invoke.mock.calls.filter(([name]) => name === 'ops_rename').map(([, args]) => args)).toEqual([
      { path: '/work', from: 'a.txt', to: 'b.txt' },
    ]);
    expect(changed).not.toHaveBeenCalled();
  });
});
