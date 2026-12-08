<script lang="ts">
  import { onMount } from 'svelte';

  import type { InboxSetting } from '$lib/ipc/bindings/InboxSetting';
  import { IpcFailure, type Transport } from '$lib/ipc/transport';
  import { displayName } from '$lib/panes/format';

  let { ipc }: { ipc: Transport } = $props();

  /** The folder paired devices drop files in; none until the app has said. */
  let inbox = $state.raw<InboxSetting>();
  /** Why the folder could not be read or changed. */
  let failure = $state<string>();
  /** A change is on its way (or the folder is being picked). */
  let busy = $state(false);
  let open = true;

  /** Runs one command: its answer is the folder now (`null`: nothing changed); a failure is shown and the folder stays. */
  async function run(send: () => Promise<InboxSetting | null>) {
    if (busy) {
      return;
    }

    busy = true;
    failure = undefined;

    try {
      const setting = await send();
      if (open && setting !== null) {
        inbox = setting;
      }
    } catch (error) {
      if (open) {
        failure = IpcFailure.from(error).message;
      }
    } finally {
      if (open) {
        busy = false;
      }
    }
  }

  onMount(() => {
    void run(() => ipc.invoke('devices_inbox', undefined));

    return () => (open = false);
  });
</script>

<p class="note">Files that paired devices send to this computer land here. Every paired device can see what is in this folder.</p>
<div class="inbox">
  <span>Inbox</span>
  <span class="dialog-path" aria-label="Inbox folder" title={inbox?.path ? displayName(inbox.path) : undefined}>
    {inbox === undefined ? (failure === undefined ? 'Reading…' : 'Unknown') : inbox.path === null ? 'Not set' : displayName(inbox.path)}
  </span>
  <div class="buttons">
    <button class="btn" type="button" disabled={busy} onclick={() => run(() => ipc.invoke('devices_inbox_choose', undefined))}>Change…</button>
    <button class="btn" type="button" disabled={busy || inbox?.chosen !== true} onclick={() => run(() => ipc.invoke('devices_inbox_reset', undefined))}>Reset to default</button>
  </div>
</div>
{#if failure !== undefined}
  <p class="failure" role="alert">{displayName(failure)}</p>
{/if}

<style>
  .note,
  .failure {
    flex-basis: 100%;
    margin: 0;
  }

  .note {
    color: var(--dim);
  }

  .failure {
    color: var(--danger);
  }

  .inbox {
    display: flex;
    flex: 1 1 100%;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 14px;
    min-width: 0;
  }

  .dialog-path {
    flex: 1 1 160px;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .buttons {
    display: flex;
    flex-basis: 100%;
    gap: 8px;
  }
</style>
