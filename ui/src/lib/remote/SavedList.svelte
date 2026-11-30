<script lang="ts">
  import type { SavedSite } from '$lib/ipc/bindings/SavedSite';
  import { displayName } from '$lib/panes/format';

  import { describe } from './savedForm';

  let {
    sites,
    busy,
    onConnect,
    onEdit,
    onForget,
  }: {
    sites: readonly SavedSite[];
    /** A connection is being made: the buttons are off. */
    busy: boolean;
    onConnect: (site: SavedSite) => void;
    onEdit: (site: SavedSite) => void;
    /** Forgets the connection: why it could not be, or nothing. */
    onForget: (site: SavedSite) => Promise<string | undefined>;
  } = $props();

  /** The connection whose forgetting is being asked about, and why the last one was refused. */
  let asking = $state<string | undefined>();
  let failure = $state<string | undefined>();
  let forgetting = $state(false);

  function ask(site: SavedSite) {
    failure = undefined;
    asking = site.id;
  }

  async function forget(site: SavedSite) {
    forgetting = true;
    failure = await onForget(site);
    forgetting = false;

    if (failure === undefined) {
      asking = undefined;
    }
  }

  /** Enter on a row (not on one of its buttons) connects. */
  function onkeydown(event: KeyboardEvent, site: SavedSite) {
    if (event.key === 'Enter' && !event.isComposing && event.target === event.currentTarget && !busy) {
      event.preventDefault();
      onConnect(site);
    }
  }
</script>

<ul class="sites" aria-label="Saved connections">
  {#each sites as site (site.id)}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions (a row is a stop of its own: Enter on it connects, as its first button does) -->
    <li class="site" role="group" aria-label={displayName(site.name)} tabindex="0" onkeydown={(event) => onkeydown(event, site)}>
      <span class="what">
        <span class="name">{displayName(site.name)}</span>
        <span class="where">{displayName(describe(site))}</span>
        {#if site.hasPassword}
          <span class="badge">password saved</span>
        {/if}
      </span>
      {#if asking === site.id}
        <p class="ask" role="alert">
          Forget “{displayName(site.name)}”?{site.hasPassword ? ' Its saved password is removed too.' : ''}
        </p>
        {#if failure}
          <p class="failure" role="alert">{displayName(failure)}</p>
        {/if}
        <span class="buttons">
          <button class="btn btn-danger" type="button" disabled={forgetting} onclick={() => forget(site)}>Forget</button>
          <button class="btn" type="button" disabled={forgetting} onclick={() => (asking = undefined)}>Keep</button>
        </span>
      {:else}
        <span class="buttons">
          <button class="btn" type="button" disabled={busy} onclick={() => onConnect(site)}>Connect</button>
          <button class="btn" type="button" disabled={busy} onclick={() => onEdit(site)}>Edit</button>
          <button class="btn" type="button" disabled={busy} onclick={() => ask(site)}>Forget</button>
        </span>
      {/if}
    </li>
  {/each}
</ul>

<style>
  .sites {
    display: flex;
    flex-direction: column;
    gap: 4px;
    max-height: 180px;
    margin: 0 0 10px;
    padding: 0;
    overflow: auto;
    list-style: none;
  }

  .site {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 12px;
    padding: 5px 8px;
    border: 1px solid var(--line);
    border-radius: 7px;
  }

  .site:focus-visible {
    border-color: var(--accent);
    outline: none;
  }

  .what {
    display: flex;
    flex: 1 1 200px;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 0 10px;
    min-width: 0;
  }

  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .where,
  .badge {
    color: var(--dim);
    font-size: 11.5px;
  }

  .where {
    font-family: var(--font-mono);
    overflow-wrap: anywhere;
  }

  .ask,
  .failure {
    flex: 1 1 100%;
    margin: 0;
  }

  .failure {
    color: var(--danger);
  }

  .buttons {
    display: flex;
    gap: 6px;
  }
</style>
