import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';

import CommandMenu from './CommandMenu.svelte';
import { ARCHIVE_ITEMS, COMMANDS_ITEMS, MARK_ITEMS, NET_ITEMS } from './topMenus';

const LISTS = [
  { label: 'Archive', items: ARCHIVE_ITEMS },
  { label: 'Mark', items: MARK_ITEMS },
  { label: 'Commands', items: COMMANDS_ITEMS },
  { label: 'Net', items: NET_ITEMS },
];

describe('CommandMenu', () => {
  it.each(LISTS)('the $label menu lists its items', ({ label, items }) => {
    render(CommandMenu, { label, items, onChoose: vi.fn() });

    expect(screen.getByRole('menu', { name: label })).toBeInTheDocument();
    expect(screen.getAllByRole('menuitem').map((item) => item.querySelector('span')?.textContent)).toEqual(items.map((item) => item.label));
  });

  it('shows the keys of the keymap and the pane’s fixed ones next to the items', () => {
    render(CommandMenu, { label: 'Mark', items: MARK_ITEMS, onChoose: vi.fn() });
    expect(screen.getByRole('menuitem', { name: /^Select all/ })).toHaveAttribute('aria-keyshortcuts', 'Ctrl+A');
    expect(screen.getByRole('menuitem', { name: /^Invert selection/ })).toHaveAttribute('aria-keyshortcuts', '*');
    expect(screen.getByRole('menuitem', { name: /^Unselect by pattern/ })).toHaveAttribute('aria-keyshortcuts', '-');
  });

  it('shows the key “+” but does not announce it, since “+” separates the keys of the attribute', () => {
    render(CommandMenu, { label: 'Mark', items: MARK_ITEMS, onChoose: vi.fn() });
    const item = screen.getByRole('menuitem', { name: /^Select by pattern/ });

    expect(item).not.toHaveAttribute('aria-keyshortcuts');
    expect(item.querySelector('kbd')).toHaveTextContent('+');
  });

  it('takes the other keys from the keymap', () => {
    render(CommandMenu, { label: 'Commands', items: COMMANDS_ITEMS, onChoose: vi.fn() });

    expect(screen.getByRole('menuitem', { name: /^Find files…/ })).toHaveAttribute('aria-keyshortcuts', 'Alt+F7');
    expect(screen.getByRole('menuitem', { name: /^Flat view/ })).toHaveAttribute('aria-keyshortcuts', 'Ctrl+B');
    expect(screen.getByRole('menuitem', { name: /^Calculate folder sizes/ })).not.toHaveAttribute('aria-keyshortcuts');
    expect(screen.getByRole('menuitem', { name: /^Compare files…/ })).toHaveAttribute('aria-keyshortcuts', 'Shift+F2');
    expect(screen.getByRole('menuitem', { name: /^Compare folders/ })).not.toHaveAttribute('aria-keyshortcuts');

    render(CommandMenu, { label: 'Archive', items: ARCHIVE_ITEMS, onChoose: vi.fn() });
    expect(screen.getByRole('menuitem', { name: /^Pack…/ })).toHaveAttribute('aria-keyshortcuts', 'Alt+F5');
    expect(screen.getByRole('menuitem', { name: /^Extract…/ })).toHaveAttribute('aria-keyshortcuts', 'Alt+F9');

    render(CommandMenu, { label: 'Net', items: NET_ITEMS, onChoose: vi.fn() });
    expect(screen.getByRole('menuitem', { name: /^Send clipboard to a device…/ })).toHaveAttribute('aria-keyshortcuts', 'Ctrl+Shift+Y');
  });

  it.each(LISTS)('clicking every item of the $label menu reports its id, in order', async ({ label, items }) => {
    const onChoose = vi.fn();
    render(CommandMenu, { label, items, onChoose });

    for (const item of screen.getAllByRole('menuitem')) {
      await fireEvent.click(item);
    }

    expect(onChoose.mock.calls.map(([id]) => id)).toEqual(items.map((item) => item.id));
  });
});
