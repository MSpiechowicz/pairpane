import { describe, expect, it, vi } from 'vitest';

import { entry } from '../../../tests/panes';
import { DRAG_MIME, PaneDragDrop } from './dragdrop.svelte';
import type { PaneView } from './view.svelte';

/** A `DataTransfer` stand-in: what the drag set, and what the drop read back. */
function dataTransfer() {
  const data = new Map<string, string>();
  return {
    get types() {
      return [...data.keys()];
    },
    setData(type: string, value: string) {
      data.set(type, value);
    },
    getData(type: string) {
      return data.get(type) ?? '';
    },
    effectAllowed: '',
    dropEffect: '',
  } as unknown as DataTransfer;
}

/** A drag event with the data and the modifiers of the test; `preventDefault` is recorded. */
function dragEvent(type: string, dt: DataTransfer | null, init: { ctrlKey?: boolean; metaKey?: boolean; relatedTarget?: EventTarget | null; currentTarget?: EventTarget | null } = {}) {
  const event = new Event(type, { bubbles: true, cancelable: true }) as DragEvent;
  Object.defineProperty(event, 'dataTransfer', { value: dt });
  Object.defineProperty(event, 'ctrlKey', { value: init.ctrlKey ?? false });
  Object.defineProperty(event, 'metaKey', { value: init.metaKey ?? false });
  if (init.relatedTarget !== undefined) {
    Object.defineProperty(event, 'relatedTarget', { value: init.relatedTarget });
  }
  if (init.currentTarget !== undefined) {
    Object.defineProperty(event, 'currentTarget', { value: init.currentTarget });
  }
  return event;
}

/** A view whose rows are `..`, then the entries named `names` (`dirs` are folders, the rest files); it records the picks and the selection. */
function viewStub(names: string[], dirs: string[] = []) {
  const selected = new Set<string>();
  const view = {
    entryAt: (row: number) => (row <= 0 ? undefined : entry(names[row - 1] ?? 'gone.txt', dirs.includes(names[row - 1] ?? '') ? 'dir' : 'file')),
    isUp: (row: number) => row === 0,
    isSelected: (name: string) => selected.has(name),
    pick: vi.fn(),
    select: (chosen: readonly string[]) => {
      selected.clear();
      chosen.forEach((name) => selected.add(name));
    },
  } as unknown as PaneView;
  return { view, selected };
}

const setup = () => {
  const { view: left } = viewStub(['a.pdf', 'b.txt']);
  const { view: right } = viewStub(['c.md', 'docs'], ['docs']);
  const onDrop = vi.fn();
  const dnd = new PaneDragDrop((pane) => (pane === 'left' ? left : right), onDrop);
  return { left, right, onDrop, dnd };
};

describe('PaneDragDrop', () => {
  it('a drag starts on an entry row and carries the pane; the `..` row starts nothing', () => {
    const { left, dnd } = setup();
    const dt = dataTransfer();

    const up = dragEvent('dragstart', dt);
    dnd.start(up, 'left', left, 0);
    expect(up.defaultPrevented).toBe(true);
    expect(dnd.source).toBeUndefined();

    const start = dragEvent('dragstart', dt);
    dnd.start(start, 'left', left, 1);
    expect(start.defaultPrevented).toBe(false);
    expect(dt.getData(DRAG_MIME)).toBe('left');
    expect(dt.effectAllowed).toBe('copyMove');
    expect(dnd.source).toBe('left');
  });

  it('a drag of an unselected row makes it the selection, as a click would have', () => {
    const { view: left } = viewStub(['a.pdf', 'b.txt']);
    const onDrop = vi.fn();
    const dnd = new PaneDragDrop(() => left, onDrop);

    dnd.start(dragEvent('dragstart', dataTransfer()), 'left', left, 2);

    expect(left.pick).toHaveBeenCalledWith(2, 'cursor');
    expect(left.isSelected('b.txt')).toBe(true);
    expect(left.isSelected('a.pdf')).toBe(false);
  });

  it('a drag of a selected row keeps the whole selection', () => {
    const { view: left } = viewStub(['a.pdf', 'b.txt']);
    const onDrop = vi.fn();
    const dnd = new PaneDragDrop(() => left, onDrop);
    left.select(['a.pdf', 'b.txt']);

    dnd.start(dragEvent('dragstart', dataTransfer()), 'left', left, 1);

    expect(left.pick).not.toHaveBeenCalled();
    expect(left.isSelected('a.pdf')).toBe(true);
    expect(left.isSelected('b.txt')).toBe(true);
  });

  it('the other pane accepts the drag while over its list, with the action the modifiers ask for', () => {
    const { left, right, dnd } = setup();
    const dt = dataTransfer();
    dnd.start(dragEvent('dragstart', dt), 'left', left, 1);

    const over = dragEvent('dragover', dt);
    dnd.enter(over, 'right', right, undefined);
    expect(over.defaultPrevented).toBe(true);
    expect(dt.dropEffect).toBe('move');
    expect(dnd.over).toEqual({ pane: 'right', action: 'move', into: undefined });

    const copy = dragEvent('dragover', dt, { ctrlKey: true });
    dnd.enter(copy, 'right', right, undefined);
    expect(dt.dropEffect).toBe('copy');
    expect(dnd.over).toEqual({ pane: 'right', action: 'copy', into: undefined });
  });

  it('over a folder row the drop goes into that folder; over a file or `..`, into the pane`s own folder', () => {
    const { left, right, dnd } = setup();
    const dt = dataTransfer();
    dnd.start(dragEvent('dragstart', dt), 'left', left, 1);

    dnd.enter(dragEvent('dragover', dt), 'right', right, 2); // the `docs` folder
    expect(dnd.over).toEqual({ pane: 'right', action: 'move', into: 'docs' });

    dnd.enter(dragEvent('dragover', dt), 'right', right, 1); // the `c.md` file
    expect(dnd.over?.into).toBeUndefined();

    dnd.enter(dragEvent('dragover', dt), 'right', right, 0); // `..`
    expect(dnd.over?.into).toBeUndefined();
  });

  it('does not accept its own pane, nor a drag that did not start in a pane', () => {
    const { left, right, dnd } = setup();
    const dt = dataTransfer();
    dnd.start(dragEvent('dragstart', dt), 'left', left, 1);

    const own = dragEvent('dragover', dt);
    dnd.enter(own, 'left', left, 1);
    expect(own.defaultPrevented).toBe(false);
    expect(dnd.over).toBeUndefined();

    const foreign = dragEvent('dragover', dataTransfer());
    dnd.enter(foreign, 'right', right, undefined);
    expect(foreign.defaultPrevented).toBe(false);
    expect(dnd.over).toBeUndefined();
  });

  it('a drop on the other pane runs the copy or move between the two, and ends the drag', () => {
    const { left, right, onDrop, dnd } = setup();
    const dt = dataTransfer();
    dnd.start(dragEvent('dragstart', dt), 'left', left, 1);
    dnd.enter(dragEvent('dragover', dt), 'right', right, undefined);

    const drop = dragEvent('drop', dt);
    dnd.drop(drop, 'right', right, undefined);

    expect(drop.defaultPrevented).toBe(true);
    expect(onDrop).toHaveBeenCalledWith('move', left, right, undefined);
    expect(dnd.source).toBeUndefined();
    expect(dnd.over).toBeUndefined();
  });

  it('a drop on a folder row names that folder as the target', () => {
    const { left, right, onDrop, dnd } = setup();
    const dt = dataTransfer();
    dnd.start(dragEvent('dragstart', dt), 'left', left, 1);

    dnd.drop(dragEvent('drop', dt), 'right', right, 2); // `docs`

    expect(onDrop).toHaveBeenCalledWith('move', left, right, 'docs');
  });

  it('a drop with Ctrl/Cmd copies', () => {
    const { left, right, onDrop, dnd } = setup();
    const dt = dataTransfer();
    dnd.start(dragEvent('dragstart', dt), 'left', left, 1);

    dnd.drop(dragEvent('drop', dt, { metaKey: true }), 'right', right, undefined);

    expect(onDrop).toHaveBeenCalledWith('copy', left, right, undefined);
  });

  it('a drop on its own pane does nothing', () => {
    const { left, onDrop, dnd } = setup();
    const dt = dataTransfer();
    dnd.start(dragEvent('dragstart', dt), 'left', left, 1);

    dnd.drop(dragEvent('drop', dt), 'left', left, 1);

    expect(onDrop).not.toHaveBeenCalled();
  });

  it('leaving the list clears the pane it was over; a dragend ends the drag', () => {
    const { left, right, dnd } = setup();
    const dt = dataTransfer();
    dnd.start(dragEvent('dragstart', dt), 'left', left, 1);
    dnd.enter(dragEvent('dragover', dt), 'right', right, undefined);

    const list = document.createElement('div');
    const inside = document.createElement('div');
    list.append(inside);
    // still inside the list (a child row): the pane stays marked
    dnd.leave(dragEvent('dragleave', dt, { relatedTarget: inside, currentTarget: list }), 'right');
    expect(dnd.over).toEqual({ pane: 'right', action: 'move', into: undefined });
    // out of the list altogether: the mark goes
    dnd.leave(dragEvent('dragleave', dt, { relatedTarget: document.body, currentTarget: list }), 'right');
    expect(dnd.over).toBeUndefined();

    dnd.enter(dragEvent('dragover', dt), 'right', right, undefined);
    dnd.end();
    expect(dnd.source).toBeUndefined();
    expect(dnd.over).toBeUndefined();
  });
});
