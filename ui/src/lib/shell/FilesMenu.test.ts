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
  });

  it('leaves the archives to the Archive menu and find and compare to Commands', () => {
    render(FilesMenu, { onChoose: vi.fn() });

    for (const name of ['Pack…', 'Extract…', 'Split file…', 'Combine files…', 'Find files…', 'Compare files…', 'Compare folders', 'Synchronize folders…']) {
      expect(screen.queryByRole('menuitem', { name })).not.toBeInTheDocument();
    }
  });

  it('has the built-in editor, which has no key of its own (F4 may run an external one)', async () => {
    const onChoose = vi.fn();
    render(FilesMenu, { onChoose });
    const item = screen.getByRole('menuitem', { name: 'Edit in built-in editor' });

    await fireEvent.click(item);

    expect(item).not.toHaveAttribute('aria-keyshortcuts');
    expect(onChoose).toHaveBeenCalledWith('editBuiltin');
  });

  it('groups the items by what they do, a line between groups, alphabetical within a group', () => {
    render(FilesMenu, { onChoose: vi.fn() });
    const menu = screen.getByRole('menu', { name: 'Files' });
    const rows = [...menu.children].map((row) =>
      row.getAttribute('role') === 'separator' ? '—' : row.textContent?.replace(/\s+/g, ' ').trim(),
    );

    expect(rows).toEqual([
      'New file Shift+F4',
      'New folder F7',
      '—',
      'Create hard link…',
      'Create symbolic link…',
      '—',
      'Change attributes…',
      'Delete F8',
      'Edit in built-in editor',
      'Multi-rename… Ctrl+M',
      'Open with… Ctrl+Enter',
      'Properties Alt+Enter',
      'Rename F2',
      '—',
      'Create checksum file…',
      'Verify checksum file',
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
    ]);
  });
});
