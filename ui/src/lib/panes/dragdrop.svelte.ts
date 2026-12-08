import type { PaneId } from '$lib/ipc/bindings/PaneId';

import type { PaneView } from './view.svelte';

/** What a drop does: Ctrl or Cmd while dragging copies, a plain drag moves (as F5 and F6 do between the panes). */
export type DropAction = 'copy' | 'move';

/** The type of the data a drag between the panes carries: the pane it started in. */
export const DRAG_MIME = 'application/x-pairpane-pane';

/**
 * A drag of entries from one pane onto the other: started on a row of the source pane's list, accepted while the
 * pointer is over the other pane's list (`over`, so that pane can show it accepts the drop, which action the
 * modifiers ask for and which folder row it is over), and run on the drop as the copy or move between the two.
 * A drop on a folder row goes into that folder; anywhere else in the list, into the pane's own folder. A drag
 * over its own pane is not accepted, and neither is anything that did not start in a pane's row.
 */
export class PaneDragDrop {
  /** The pane the drag started in; `undefined` while no drag is on. */
  source = $state<PaneId | undefined>();
  /** The pane the pointer is over, the action its modifiers ask for, and the folder row it is over, if any. */
  over = $state<{ pane: PaneId; action: DropAction; into: string | undefined } | undefined>();

  readonly #viewOf: (pane: PaneId) => PaneView;
  readonly #onDrop: (action: DropAction, source: PaneView, target: PaneView, into: string | undefined) => void;

  constructor(
    viewOf: (pane: PaneId) => PaneView,
    onDrop: (action: DropAction, source: PaneView, target: PaneView, into: string | undefined) => void,
  ) {
    this.#viewOf = viewOf;
    this.#onDrop = onDrop;
  }

  /** What the drop does: Ctrl or Cmd copies, a plain drag moves. */
  static actionOf(event: DragEvent): DropAction {
    return event.ctrlKey || event.metaKey ? 'copy' : 'move';
  }

  /** The folder a drop on `row` goes into: the row's entry when it is a folder (`..` and files are no target), else `undefined` — the pane's own folder. */
  static folderAt(view: PaneView, row: number | undefined): string | undefined {
    if (row === undefined) {
      return undefined;
    }

    const entry = view.entryAt(row);
    return entry?.kind === 'dir' ? entry.name : undefined;
  }

  /**
   * `dragstart` on the row `row` of `pane`'s list: the drag carries the pane. When the row's entry was not among
   * the selected ones, it becomes the selection alone (a drag of an unselected row acts on that row, as a click
   * would); otherwise the drag carries the whole selection.
   */
  start(event: DragEvent, pane: PaneId, view: PaneView, row: number) {
    const entry = view.entryAt(row);
    if (entry === undefined || view.isUp(row) || event.dataTransfer === null) {
      event.preventDefault();
      return;
    }

    if (!view.isSelected(entry.name)) {
      view.pick(row, 'cursor');
      view.select([entry.name]);
    }

    event.dataTransfer.setData(DRAG_MIME, pane);
    event.dataTransfer.effectAllowed = 'copyMove';
    this.source = pane;
  }

  /**
   * `dragover` on `pane`'s list (row `row` under the pointer): a drag from the other pane is accepted, with the
   * action the modifiers ask for as the drop effect (so the cursor says what would happen).
   */
  enter(event: DragEvent, pane: PaneId, view: PaneView, row: number | undefined) {
    if (this.source === undefined || this.source === pane || event.dataTransfer === null || !event.dataTransfer.types.includes(DRAG_MIME)) {
      return;
    }

    event.preventDefault();
    const action = PaneDragDrop.actionOf(event);
    event.dataTransfer.dropEffect = action;
    this.over = { pane, action, into: PaneDragDrop.folderAt(view, row) };
  }

  /** `dragleave` of `pane`'s list: the pointer left the list altogether, not just moved to another row. */
  leave(event: DragEvent, pane: PaneId) {
    const to = event.relatedTarget;
    if (this.over?.pane === pane && !(to instanceof Node && event.currentTarget instanceof Node && event.currentTarget.contains(to))) {
      this.over = undefined;
    }
  }

  /** `drop` on `pane`'s list (row `row` under the pointer): runs the copy or move from the drag's pane into this one — into `row`'s folder when it is one — and ends the drag. */
  drop(event: DragEvent, pane: PaneId, view: PaneView, row: number | undefined) {
    const source = this.source;
    const into = PaneDragDrop.folderAt(view, row);
    this.end();

    if (source === undefined || source === pane || event.dataTransfer === null) {
      return;
    }

    event.preventDefault();
    this.#onDrop(PaneDragDrop.actionOf(event), this.#viewOf(source), this.#viewOf(pane), into);
  }

  /** `dragend` on the source's list: the drag is over, however it ended (a drop ended it already). */
  end() {
    this.source = undefined;
    this.over = undefined;
  }
}
