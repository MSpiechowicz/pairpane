<script lang="ts">
  import { onMount } from 'svelte';

  import type { PluginInfo } from '$lib/ipc/bindings/PluginInfo';
  import { IpcFailure, type Transport } from '$lib/ipc/transport';
  import { CHECKSUM_DIGITS } from '$lib/panes/extras';
  import { displayName, formatSize } from '$lib/panes/format';
  import type { Preferences } from '$lib/shell/preferences.svelte';

  import { pluginCatalog } from './catalog.svelte';

  let { preferences, ipc }: { preferences: Preferences; ipc: Transport } = $props();

  /** What the last Add plugin or Open plugins folder did, or why it did not. */
  let status = $state<{ text: string; error: boolean }>();
  /** A command is on its way (or the file is being picked). */
  let busy = $state(false);
  let open = true;

  const list = $derived(pluginCatalog.list);
  const available = $derived(list?.available === true);

  /** The plugin the user turned on under this id, if any (it may be another file than the one in the folder now). */
  const chosen = (info: PluginInfo) => preferences.value.plugins.find((ref) => ref.id === info.id);
  /** Turned on: this very file is the one that was. */
  const isOn = (info: PluginInfo) => info.hash !== '' && chosen(info)?.hash === info.hash;
  /** Turned on once, and the file has changed since. */
  const changed = (info: PluginInfo) => info.id !== '' && info.hash !== '' && chosen(info) !== undefined && !isOn(info);
  /** A plugin that is off can only be turned on if it can run. */
  const blocked = (info: PluginInfo) => !available || info.problem !== undefined || info.id === '' || info.hash === '';

  /** Turning on replaces whatever was turned on under the id (the file that changed); turning off drops it. */
  function turn(info: PluginInfo, on: boolean) {
    const others = preferences.value.plugins.filter((ref) => ref.id !== info.id);
    preferences.set({ plugins: on ? [...others, { id: info.id, hash: info.hash }] : others });
  }

  /** The extensions of a plugin, as `.a, .b`. */
  const dotted = (info: PluginInfo) => info.extensions.map((extension) => `.${displayName(extension)}`).join(', ');

  /** What the plugin adds, in words: a column, a view for some kinds of file, or the reading of some kinds of archive. */
  const adds = (info: PluginInfo) => {
    if (info.kind === 'viewer') {
      return `Adds the view ${displayName(info.label)} for ${dotted(info)} files`;
    }

    if (info.kind === 'archive') {
      return `Opens ${dotted(info)} files as read-only archives`;
    }

    return `Adds the column ${displayName(info.label)}`;
  };

  /** The bytes the plugin reads of each file, in words. */
  const reads = (info: PluginInfo) => {
    if (info.kind === 'viewer') {
      return 'Reads the whole file it shows, up to 64 MiB';
    }

    if (info.kind === 'archive') {
      return 'Reads the whole archive, up to 64 MiB';
    }

    return info.headBytes > 0 ? `Reads the first ${formatSize(info.headBytes)} of each file` : 'Reads only the name and size';
  };

  /** Runs one command: what it answers (if anything) is shown as the result, and a failure is shown as the reason. */
  async function run(send: () => Promise<string | undefined>) {
    if (busy) {
      return;
    }

    busy = true;
    status = undefined;

    try {
      const text = await send();
      if (open && text !== undefined) {
        status = { text, error: false };
      }
    } catch (error) {
      if (open) {
        status = { text: IpcFailure.from(error).message, error: true };
      }
    } finally {
      if (open) {
        busy = false;
      }
    }
  }

  async function add() {
    const added = await ipc.invoke('plugins_add', undefined);
    if (added === null) {
      return undefined;
    }

    await pluginCatalog.refresh(ipc); // a listing that started before the copy may have missed the new file
    return `Added ${displayName(added.name)}. Tick it to turn it on.`;
  }

  onMount(() => {
    // Opening the page is also a try again for the plugins the user turned on, when listing them or telling the backend failed earlier.
    void pluginCatalog.load(ipc).then(() => pluginCatalog.retry(ipc));

    return () => (open = false);
  });
</script>

<p class="note">
  A plugin adds a column, a view or a kind of archive to open. It runs in a sandbox and is given a file's name and size, and the first bytes of the file if
  it asks for them (a view or an archive is given the whole file it shows): it cannot read anything else or reach the network. It stays off until you turn it
  on.
</p>

{#if pluginCatalog.failure !== undefined}
  <p class="problem" role="alert">{displayName(pluginCatalog.failure)}</p>
{:else if list !== undefined}
  {#if !list.available}
    <p class="note">Plugins are not available on this system.</p>
  {/if}
  {#if list.note}
    <p class="note">{displayName(list.note)}</p>
  {/if}

  {#if list.plugins.length === 0}
    <p class="note">No plugin files yet. Add one, or put its .wasm file in the plugins folder.</p>
  {:else}
    <ul class="plugins">
      {#each list.plugins as info (info.file)}
        <li>
          <label class="check">
            <input type="checkbox" checked={isOn(info)} disabled={!isOn(info) && blocked(info)} onchange={(event) => turn(info, event.currentTarget.checked)} />
            {displayName(info.name || info.file)}
            {#if info.version}<span class="version">{displayName(info.version)}</span>{/if}
          </label>
          <p class="note detail">
            <span>File {displayName(info.file)}</span>
            {#if info.label}<span>{adds(info)}</span>{/if}
            {#if info.id !== ''}<span>{reads(info)}</span>{/if}
            {#if info.hash !== ''}<span title={info.hash}>SHA-256 {info.hash.slice(0, CHECKSUM_DIGITS)}</span>{/if}
          </p>
          {#if info.problem !== undefined}
            <p class="problem">{displayName(info.problem)}</p>
          {:else if changed(info)}
            <p class="problem">This plugin file has changed since you enabled it. Tick it to turn the new file on.</p>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
{/if}

<div class="buttons">
  <button class="btn" type="button" disabled={busy} onclick={() => run(add)}>Add plugin…</button>
  <button class="btn" type="button" disabled={busy} onclick={() => run(async () => void (await ipc.invoke('plugins_open_folder', undefined)))}>
    Open plugins folder
  </button>
</div>
{#if status !== undefined}
  <p class={status.error ? 'problem' : 'note'} role={status.error ? 'alert' : 'status'}>{displayName(status.text)}</p>
{/if}

<style>
  .note,
  .problem {
    flex-basis: 100%;
    margin: 0;
  }

  .note {
    color: var(--dim);
  }

  .problem {
    color: var(--danger);
  }

  .plugins {
    display: flex;
    flex: 1 1 100%;
    flex-direction: column;
    gap: 8px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .version {
    color: var(--dim);
  }

  .detail {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 12px;
    margin: 2px 0 0 22px;
    font-size: 11.5px;
    overflow-wrap: anywhere;
  }

  .buttons {
    display: flex;
    gap: 8px;
  }
</style>
