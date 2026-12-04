<script lang="ts">
  import { pluginCatalog } from '$lib/plugins/catalog.svelte';
  import { preferences } from '$lib/shell/preferences.svelte';

  import { COLUMNS, shows } from './columns';
  import { displayName } from './format';
  import type { SortColumn } from './order';
  import type { PaneView } from './view.svelte';

  let { view }: { view: PaneView } = $props();

  /** `cell` names the column in the narrow layout, which keeps the name and the size only. */
  const columns: { column: SortColumn; label: string; cell: string; tip?: string }[] = [{ column: 'name', label: 'Name', cell: 'nm' }, ...COLUMNS];

  /** The columns the plugins that are turned on add, after the others; the tooltip says where the column comes from. */
  const added = $derived(pluginCatalog.columns.map(({ column, label, name }) => ({ column, label: displayName(label), cell: 'pl', tip: `From plugin ${displayName(name)}` })));
  const shown = $derived([...columns.filter(({ column }) => shows(column, preferences.value)), ...added]);
</script>

<div class="head" role="group" aria-label="Sort by">
  <span></span>
  {#each shown as { column, label, cell, tip } (column)}
    <div class={cell}>
      <button type="button" title={tip} onclick={() => view.sortBy(column)}>
        {label}
        {#if column === view.column}
          <span class="arrow" aria-hidden="true">{view.desc ? '▼' : '▲'}</span>
          <span class="sr-only">sorted {view.desc ? 'descending' : 'ascending'}</span>
        {/if}
      </button>
    </div>
  {/each}
</div>

<style>
  .head {
    display: grid;
    grid-template-columns: var(--pane-cols);
    align-items: center;
    gap: 8px;
    height: 25px;
    padding: 0 10px 0 12px;
    border-bottom: 1px solid var(--line);
    font-size: 11px;
    letter-spacing: 0.05em;
    text-transform: uppercase;
    color: var(--dim);
    user-select: none;
  }

  .head button {
    display: inline-flex;
    gap: 3px;
    padding: 0;
    border: 0;
    background: none;
    color: inherit;
    font: inherit;
    letter-spacing: inherit;
    text-transform: inherit;
  }

  .head button:hover {
    color: var(--text);
  }

  .arrow {
    font-size: 8px;
    line-height: 1.6;
  }

  .sz {
    text-align: right;
  }

  .sz button {
    margin-left: auto;
  }

  @media (max-width: 760px) {
    .ex,
    .dt,
    .dm,
    .ck,
    .gt,
    .pl {
      display: none;
    }
  }
</style>
