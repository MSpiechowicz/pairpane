<script lang="ts">
  import { keysFor } from '$lib/palette/commands';

  import type { MenuCommand, MenuItem } from './topMenus';

  let {
    label,
    items,
    onChoose,
  }: {
    label: string;
    items: readonly MenuItem[];
    /** An item was chosen; it does what its key does. */
    onChoose: (id: MenuCommand) => void;
  } = $props();
</script>

<div class="popup" role="menu" aria-label={label}>
  {#each items as { id, label: name, keys: fixed, announce } (id)}
    {@const keys = fixed ?? keysFor(id)}
    <button
      class="popup-item"
      type="button"
      role="menuitem"
      aria-keyshortcuts={announce === false ? undefined : keys}
      onclick={() => onChoose(id)}
    >
      <span>{name}</span>
      {#if keys}
        <kbd aria-hidden="true">{keys}</kbd>
      {/if}
    </button>
  {/each}
</div>
