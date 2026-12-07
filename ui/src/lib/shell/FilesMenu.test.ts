import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';

import FilesMenu from './FilesMenu.svelte';

describe('FilesMenu', () => {
  it('lists the actions, each with the key that does the same', () => {
    render(FilesMenu, { onChoose: vi.fn() });

    expect(screen.getByRole('menu', { name: 'Files' })).toBeInTheDocument();
    expect(screen.getByRole('menuitem', { name: 'New folder' })).toHaveAttribute('aria-keyshortcuts', 'F7');
    expect(screen.getByRole('menuitem', { name: 'New file' })).toHaveAttribute('aria-keyshortcuts', 'Shift+F4');
    expect(screen.getByRole('menuitem', { name: 'Rename' })).toHaveAttribute('aria-keyshortcuts', 'F2');
    expect(screen.getByRole('menuitem', { name: 'Multi-rename…' })).toHaveAttribute('aria-keyshortcuts', 'Ctrl+M');
    expect(screen.getByRole('menuitem', { name: 'Delete' })).toHaveAttribute('aria-keyshortcuts', 'F8');
    expect(screen.getByRole('menuitem', { name: 'Create symbolic link…' })).not.toHaveAttribute('aria-keyshortcuts');
    expect(screen.getByRole('menuitem', { name: 'Create hard link…' })).toBeEnabled();
    expect(screen.getByRole('menuitem', { name: 'Properties' })).toHaveAttribute('aria-keyshortcuts', 'Alt+Enter');
    expect(screen.getByRole('menuitem', { name: 'Change attributes…' })).not.toHaveAttribute('aria-keyshortcuts');
    expect(screen.getByRole('menuitem', { name: 'Find files…' })).toHaveAttribute('aria-keyshortcuts', 'Alt+F7');
    expect(screen.getByRole('menuitem', { name: 'Compare folders' })).not.toHaveAttribute('aria-keyshortcuts');
    expect(screen.getByRole('menuitem', { name: 'Synchronize folders…' })).not.toHaveAttribute('aria-keyshortcuts');
    expect(screen.getByRole('menuitem', { name: 'Pack…' })).toHaveAttribute('aria-keyshortcuts', 'Alt+F5');
    expect(screen.getByRole('menuitem', { name: 'Extract…' })).toHaveAttribute('aria-keyshortcuts', 'Alt+F9');
  });

  it('has the built-in editor, which has no key of its own (F4 may run an external one)', async () => {
    const onChoose = vi.fn();
    render(FilesMenu, { onChoose });
    const item = screen.getByRole('menuitem', { name: 'Edit in built-in editor' });

    await fireEvent.click(item);

    expect(item).not.toHaveAttribute('aria-keyshortcuts');
    expect(onChoose).toHaveBeenCalledWith('editBuiltin');
  });

  it('groups the items, a line between groups, in the order of the work', () => {
    render(FilesMenu, { onChoose: vi.fn() });
    const menu = screen.getByRole('menu', { name: 'Files' });
    const rows = [...menu.children].map((row) =>
      row.getAttribute('role') === 'separator' ? '—' : row.textContent?.replace(/\s+/g, ' ').trim(),
    );

    expect(rows).toEqual([
      'New folder F7',
      'New file Shift+F4',
      'Create symbolic link…',
      'Create hard link…',
      '—',
      'Open with… Ctrl+Enter',
      'Rename F2',
      'Multi-rename… Ctrl+M',
      'Edit in built-in editor',
      'Change attributes…',
      'Properties Alt+Enter',
      'Delete F8',
      '—',
      'Pack… Alt+F5',
      'Extract… Alt+F9',
      'Split file…',
      'Combine files…',
      '—',
      'Create checksum file…',
      'Verify checksum file',
      '—',
      'Find files… Alt+F7',
      'Compare files… Shift+F2',
      'Compare folders',
      'Synchronize folders…',
    ]);
  });

  it('reports the action of the item that was clicked', async () => {
    const onChoose = vi.fn();
    render(FilesMenu, { onChoose });

    const names = [
      'New folder',
      'New file',
      'Rename',
      'Multi-rename…',
      'Delete',
      'Create symbolic link…',
      'Create hard link…',
      'Properties',
      'Change attributes…',
      'Create checksum file…',
      'Verify checksum file',
      'Split file…',
      'Combine files…',
      'Find files…',
      'Compare folders',
      'Synchronize folders…',
      'Pack…',
      'Extract…',
    ];
    for (const name of names) {
      await fireEvent.click(screen.getByRole('menuitem', { name }));
    }

    expect(onChoose.mock.calls.map(([action]) => action)).toEqual([
      'newFolder',
      'newFile',
      'renameInline',
      'multiRename',
      'trash',
      'symlink',
      'hardlink',
      'properties',
      'attributes',
      'checksum',
      'verifyChecksum',
      'split',
      'combine',
      'find',
      'compare',
      'synchronize',
      'pack',
      'extract',
    ]);
  });
});
