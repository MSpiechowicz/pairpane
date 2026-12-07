import { describe, expect, it } from 'vitest';

import { deliver, entry, fakeBackend } from '../../../tests/panes';
import { isPaneCommand, measureFolders, runPaneCommand } from './marking';
import { PaneView } from './view.svelte';

const sample = () => [entry('zeta', 'dir'), entry('alpha', 'dir'), entry('a.txt', 'file'), entry('b.md', 'file')];

/** A pane showing `/work` (rows: `..`, zeta, alpha, a.txt, b.md). */
async function shown(entries = sample()) {
  const backend = fakeBackend();
  const view = new PaneView(backend.ipc, 'left');
  await deliver(backend, () => view.listing.open('/work'), '/work', entries);
  return { backend, view };
}

const selected = (view: PaneView) => ['alpha', 'zeta', 'a.txt', 'b.md'].filter((name) => view.isSelected(name));

describe('measureFolders', () => {
  it('queues only the folders, one job at a time, in display order, and never `..`', async () => {
    const { backend, view } = await shown();

    measureFolders(view);

    expect(backend.sizes.map(({ args }) => args)).toMatchObject([{ pane: 'left', path: '/work', name: 'zeta' }]);

    backend.sizes[0]!.emit({ kind: 'done', bytes: 5 });
    expect(backend.sizes.map(({ args }) => args.name)).toEqual(['zeta', 'alpha']);
  });

  it('asks nothing of a pane that is not on a folder of the disk', async () => {
    const backend = fakeBackend();
    const view = new PaneView(backend.ipc, 'left');

    measureFolders(view);

    expect(backend.sizes).toEqual([]);
  });
});

describe('runPaneCommand', () => {
  it('selects every visible entry, folders included, and clears them all again', async () => {
    const { view } = await shown();

    runPaneCommand('selectAll', view);
    expect(selected(view)).toEqual(['alpha', 'zeta', 'a.txt', 'b.md']);

    runPaneCommand('unselectAll', view);
    expect(selected(view)).toEqual([]);
  });

  it('unselects the entries the quick filter hides as well', async () => {
    const { view } = await shown();
    runPaneCommand('selectAll', view);
    view.setFilter('a.');

    runPaneCommand('unselectAll', view);
    view.setFilter('');

    expect(selected(view)).toEqual([]);
  });

  it('inverts the files only', async () => {
    const { view } = await shown();
    view.select(['a.txt', 'alpha']);

    runPaneCommand('invertSelection', view);

    expect(selected(view)).toEqual(['alpha', 'b.md']);
  });

  it('opens the mask prompt to select or to unselect', async () => {
    const { view } = await shown();

    runPaneCommand('selectPattern', view);
    expect(view.maskMode).toBe('select');
    expect(view.maskText).toBe('*');

    runPaneCommand('unselectPattern', view);
    expect(view.maskMode).toBe('deselect');
  });

  it('measures the folders', async () => {
    const { backend, view } = await shown();

    runPaneCommand('measureFolders', view);

    expect(backend.sizes).toHaveLength(1);
  });
});

describe('isPaneCommand', () => {
  it('knows the six commands of the pane and no other', () => {
    expect(['selectAll', 'unselectAll', 'invertSelection', 'selectPattern', 'unselectPattern', 'measureFolders'].every(isPaneCommand)).toBe(true);
    expect(isPaneCommand('copy')).toBe(false);
  });
});
