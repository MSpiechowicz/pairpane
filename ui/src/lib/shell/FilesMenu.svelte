<script lang="ts">
  import { keysFor } from '$lib/palette/commands';

  import type { FilesChoice } from './menu';

  type Item = { action: FilesChoice; label: string };

  /**
   * The menu's items in groups by what they do to the chosen item — make a new one, link to it, change it, check it —
   * a line between groups, alphabetical within a group. (Archives and pieces are in the Archive menu; find and
   * compare in Commands.) A key shown next to an item (the keymap's) does the same without the menu.
   */
  const GROUPS: readonly (readonly Item[])[] = [
    [
      { action: 'newFile', label: 'New file' },
      { action: 'newFolder', label: 'New folder' },
    ],
    [
      { action: 'hardlink', label: 'Create hard link…' },
      { action: 'symlink', label: 'Create symbolic link…' },
    ],
    [
      { action: 'attributes', label: 'Change attributes…' },
      { action: 'trash', label: 'Delete' },
      { action: 'editBuiltin', label: 'Edit in built-in editor' },
      { action: 'multiRename', label: 'Multi-rename…' },
      { action: 'openWith', label: 'Open with…' },
      { action: 'properties', label: 'Properties' },
      { action: 'renameInline', label: 'Rename' },
    ],
    [
      { action: 'checksum', label: 'Create checksum file…' },
      { action: 'verifyChecksum', label: 'Verify checksum file' },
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
