<script lang="ts">
  import { keysFor } from '$lib/palette/commands';

  import type { FilesChoice } from './menu';

  type Item = { action: FilesChoice; label: string };

  /**
   * The menu's items in groups, a line between groups: make, change what is chosen, archives and pieces, checksums,
   * then find and compare. A key shown next to an item (the keymap's) does the same without the menu.
   */
  const GROUPS: readonly (readonly Item[])[] = [
    [
      { action: 'newFolder', label: 'New folder' },
      { action: 'newFile', label: 'New file' },
      { action: 'symlink', label: 'Create symbolic link…' },
      { action: 'hardlink', label: 'Create hard link…' },
    ],
    [
      { action: 'openWith', label: 'Open with…' },
      { action: 'renameInline', label: 'Rename' },
      { action: 'multiRename', label: 'Multi-rename…' },
      { action: 'editBuiltin', label: 'Edit in built-in editor' },
      { action: 'attributes', label: 'Change attributes…' },
      { action: 'properties', label: 'Properties' },
      { action: 'trash', label: 'Delete' },
    ],
    [
      { action: 'pack', label: 'Pack…' },
      { action: 'extract', label: 'Extract…' },
      { action: 'split', label: 'Split file…' },
      { action: 'combine', label: 'Combine files…' },
    ],
    [
      { action: 'checksum', label: 'Create checksum file…' },
      { action: 'verifyChecksum', label: 'Verify checksum file' },
    ],
    [
      { action: 'find', label: 'Find files…' },
      { action: 'compareFiles', label: 'Compare files…' },
      { action: 'compare', label: 'Compare folders' },
      { action: 'synchronize', label: 'Synchronize folders…' },
    ],
  ];

  let { onChoose }: { onChoose: (action: FilesChoice) => void } = $props();
</script>

<div class="popup" role="menu" aria-label="Files">
  {#each GROUPS as items, group (group)}
    {#if group > 0}
      <div class="group-line" role="separator"></div>
    {/if}
    {#each items as { action, label } (action)}
      {@const keys = keysFor(action)}
      <button
        class="popup-item"
        type="button"
        role="menuitem"
        aria-keyshortcuts={keys}
        onclick={() => onChoose(action)}
      >
        <span>{label}</span>
        {#if keys}
          <kbd aria-hidden="true">{keys}</kbd>
        {/if}
      </button>
    {/each}
  {/each}
</div>

<style>
  .group-line {
    height: 1px;
    margin: 4px 6px;
    background: var(--line);
  }
</style>
