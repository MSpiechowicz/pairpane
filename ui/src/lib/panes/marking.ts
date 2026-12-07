import type { CommandId } from '$lib/palette/commands';

import type { PaneView } from './view.svelte';

/** The commands of the Mark menu and the Σ Sizes button that act on the active pane's selection and sizes. */
export type PaneCommand = Extract<
  CommandId,
  'selectAll' | 'unselectAll' | 'invertSelection' | 'selectPattern' | 'unselectPattern' | 'measureFolders'
>;

const PANE_COMMANDS: ReadonlySet<string> = new Set<PaneCommand>([
  'selectAll',
  'unselectAll',
  'invertSelection',
  'selectPattern',
  'unselectPattern',
  'measureFolders',
]);

/** Whether `id` is one of the {@link PaneCommand}s. */
export function isPaneCommand(id: string): id is PaneCommand {
  return PANE_COMMANDS.has(id);
}

/** Queues every folder the pane shows, in display order. A pane with no folder on disk (a server's, an archive's) measures nothing. */
export function measureFolders(view: PaneView) {
  for (let row = 0; row < view.count; row += 1) {
    const entry = view.entryAt(row);
    if (entry?.kind === 'dir') {
      view.sizes.measure(entry.name);
    }
  }
}

/** Runs `id` on `view`, as its key does (the keys are the pane's own, so they are not actions of the keymap). */
export function runPaneCommand(id: PaneCommand, view: PaneView) {
  switch (id) {
    case 'selectAll':
      view.selectAll();
      break;
    case 'unselectAll':
      // Not `deselect`: this also drops the entries the quick filter hides.
      view.select([]);
      break;
    case 'invertSelection':
      view.invert();
      break;
    case 'selectPattern':
      view.beginMask('select');
      break;
    case 'unselectPattern':
      view.beginMask('deselect');
      break;
    case 'measureFolders':
      measureFolders(view);
      break;
  }
}
