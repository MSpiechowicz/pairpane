<script lang="ts">
  import { onMount } from 'svelte';

  import { volumeOf } from '$lib/panes/crumbs';
  import { displayName, formatFree } from '$lib/panes/format';
  import type { PaneTabs } from '$lib/panes/tabs.svelte';
  import type { Volumes } from '$lib/panes/volumes.svelte';
  import { stateText } from '$lib/remote/paired.svelte';
  import type { Remote } from '$lib/remote/remote.svelte';

  import Dropdown from './Dropdown.svelte';

  let {
    tabs,
    volumes,
    remote,
    onClose,
  }: {
    tabs: PaneTabs;
    volumes: Volumes;
    /** Connects to and leaves servers; without it the menu offers neither. */
    remote?: Remote;
    onClose: (refocus: boolean) => void;
  } = $props();

  const listing = $derived(tabs.view.listing);
  const places = $derived(volumes.list);
  /** The paired devices follow the drives in the one list of the menu. */
  const devices = $derived(remote?.paired.devices ?? []);
  /** The volume the pane is in; the menu opens on it. */
  // A server's folders are not on any drive of this computer.
  const current = $derived(listing.remote === undefined ? volumeOf(listing.crumbs, places) : undefined);

  let moved = $state<number>();
  const active = $derived(moved ?? Math.max(0, places.findIndex((volume) => volume === current)));

  // The list is read again every 2 s for as long as the menu is open.
  $effect(() => volumes.poll());

  // The devices that are paired are listed, and each asked whether it is there, whenever the menu opens.
  onMount(() => void remote?.paired.load());

  /** The volume's root opens in the current tab like any other move, so it is in the tab's history. */
  function choose(index: number) {
    if (index >= places.length) {
      // A device that is offline is still tried: the answer may be old, and the refusal is told in a toast.
      void remote?.connectDevice(devices[index - places.length].nodeId);
    } else {
      void listing.open(places[index].path);
    }

    onClose(true);
  }

  /** The dialog or the disconnect is the pane's (and the app's), not the menu's: the menu closes at once. */
  function connect() {
    onClose(false);
    void remote?.show();
  }

  function disconnect() {
    onClose(true);
    void remote?.disconnect(tabs);
  }
</script>

<Dropdown
  label="Drives"
  count={places.length + devices.length}
  bind:active={() => active, (index) => (moved = index)}
  selected={(index) => index < places.length && places[index].path === current?.path}
  heading={(index) => (index === places.length ? 'Paired devices' : undefined)}
  empty="No drives found."
  onChoose={choose}
  {onClose}
>
  {#snippet row(index)}
    {#if index < places.length}
      {@const volume = places[index]}
      <span class="fit">{displayName(volume.name)}</span>
      {#if volume.label}<span class="dim fit">{displayName(volume.label)}</span>{/if}
      {#if volume.free !== null}<span class="dim end">{formatFree(volume.free)}</span>{/if}
    {:else if remote}
      {@const device = devices[index - places.length]}
      {@const state = remote.paired.stateOf(device.nodeId)}
      {@const online = state !== 'checking' && state.kind === 'online'}
      <span class="fit" class:dim={!online}>{displayName(device.name)}</span>
      <span class="end" class:dim={!online} class:online>{stateText(state)}</span>
    {/if}
  {/snippet}

  {#snippet footer()}
    {#if remote}
      <button class="action" type="button" onclick={connect}>Connect to server…</button>
      {#if listing.remote !== undefined}
        <button class="action" type="button" onclick={disconnect}>Disconnect from {displayName(listing.remote.label)}</button>
      {/if}
    {/if}
  {/snippet}
</Dropdown>

<style>
  .online {
    color: var(--ok);
  }
</style>
