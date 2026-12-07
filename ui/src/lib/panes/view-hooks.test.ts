import { describe, expect, it, vi } from 'vitest';

import { deliver, entry, fakeBackend } from '../../../tests/panes';
import { NO_PROGRAM_NOTICE } from './openFile';
import { PaneView } from './view.svelte';

describe('PaneView hooks', () => {
  it('onListed hears every folder that starts listing, a reload of the shown one included', async () => {
    const backend = fakeBackend();
    const onListed = vi.fn();
    const view = new PaneView(backend.ipc, 'left', { onListed });

    await deliver(backend, () => view.listing.open('/a'), '/a', []);
    await deliver(backend, () => view.listing.reload(), '/a', []);
    await deliver(backend, () => view.listing.open('/b'), '/b', []);

    expect(onListed.mock.calls).toEqual([['/a'], ['/a'], ['/b']]);
  });

  it('onOpen hears every open, a reload included, before its events', async () => {
    const backend = fakeBackend();
    const onOpen = vi.fn();
    const view = new PaneView(backend.ipc, 'left', { onOpen });

    await view.listing.open('/a');
    await view.listing.reload();

    expect(onOpen).toHaveBeenCalledTimes(2);
  });

  it('restoreSort sets the column and direction as given; restoring the same sort does not flip it', async () => {
    const backend = fakeBackend();
    const view = new PaneView(backend.ipc, 'left');
    await deliver(backend, () => view.listing.open('/a'), '/a', []);

    view.restoreSort('size', true);
    expect([view.column, view.desc]).toEqual(['size', true]);

    view.restoreSort('size', true); // restoring is not toggling
    expect([view.column, view.desc]).toEqual(['size', true]);

    view.restoreSort('name', false);
    expect([view.column, view.desc]).toEqual(['name', false]);
  });

  describe('Enter on a file no rule names', () => {
    const enter = async (hooks: ConstructorParameters<typeof PaneView>[2]) => {
      const backend = fakeBackend({ file_open: () => 'noProgram' });
      const view = new PaneView(backend.ipc, 'left', hooks);
      await deliver(backend, () => view.listing.open('/a'), '/a', [entry('x.dat')]);
      await view.open(view.up ? 1 : 0);
    };

    it('goes to the Open with… hook with the folder and the file', async () => {
      const openWith = vi.fn();
      const say = vi.fn();

      await enter({ openWith, say });

      expect(openWith).toHaveBeenCalledWith('/a', expect.objectContaining({ name: 'x.dat' }));
      expect(say).not.toHaveBeenCalled();
    });

    it('says no program is set when there is no dialog to open', async () => {
      const say = vi.fn();

      await enter({ say });

      expect(say).toHaveBeenCalledWith(NO_PROGRAM_NOTICE, false);
    });
  });
});
