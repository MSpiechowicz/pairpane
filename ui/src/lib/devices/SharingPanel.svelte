<script lang="ts">
  import { onMount } from 'svelte';

  import type { PairedDevice } from '$lib/ipc/bindings/PairedDevice';
  import type { ShareAccess } from '$lib/ipc/bindings/ShareAccess';
  import type { Transport } from '$lib/ipc/transport';
  import DialogFooter from '$lib/ops/DialogFooter.svelte';
  import { displayName } from '$lib/panes/format';
  import Modal from '$lib/shell/Modal.svelte';
  import '$lib/ops/fields.css';

  import { Sharing } from './sharing.svelte';

  let { ipc, device, onClose }: { ipc: Transport; device: PairedDevice; onClose: () => void } = $props();

  // The device and the transport do not change while the panel is open.
  // svelte-ignore state_referenced_locally
  const sharing = new Sharing(ipc, device.nodeId);

  const CHOICES: { access: ShareAccess; text: string; about: string }[] = [
    { access: 'inbox', text: 'Inbox only', about: 'Sees only the Inbox folder.' },
    { access: 'folders', text: 'Selected folders', about: 'Sees only the folders you add below.' },
    { access: 'full', text: 'Full access', about: 'Sees and changes everything in your home folder and on the whole disk.' },
  ];

  /** Whether a folder that is added may be changed by the device too. */
  let writable = $state(false);
  let choices = $state<HTMLElement>();
  let acceptBox = $state<HTMLInputElement>();
  let syncBox = $state<HTMLInputElement>();

  onMount(() => {
    void sharing.load();

    return () => sharing.close();
  });

  /** Each setting can change the other (and a refusal changes neither): both boxes show what the app says. */
  function showClip() {
    if (acceptBox) {
      acceptBox.checked = sharing.clipAccept ?? false;
    }

    if (syncBox) {
      syncBox.checked = sharing.clipSync ?? false;
    }
  }

  async function accept(box: HTMLInputElement) {
    await sharing.setClipAccept(box.checked);
    showClip();
  }

  async function keepInStep(box: HTMLInputElement) {
    await sharing.setClipSync(box.checked);
    showClip();
  }

  /** A refused choice leaves the state as it was: the buttons say so too. */
  async function choose(access: ShareAccess) {
    await sharing.setAccess(access);

    for (const input of choices?.querySelectorAll<HTMLInputElement>('input[name="access"]') ?? []) {
      input.checked = input.value === sharing.current?.access;
    }
  }
</script>

<Modal title="Sharing with {displayName(device.name)}" variant="wide" {onClose}>
  <div class="sections">
    {#if sharing.error !== undefined}
      <p class="failure" role="alert">{displayName(sharing.error)}</p>
      <div><button class="btn" type="button" onclick={() => sharing.load()}>Try again</button></div>
    {:else if sharing.current === undefined}
      <p class="note">Opening…</p>
    {:else}
      {@const { access, folders } = sharing.current}
      <fieldset class="group choices" bind:this={choices}>
        <legend>What {displayName(device.name)} can see on this computer</legend>
        {#each CHOICES as choice (choice.access)}
          <div class="choice">
            <label class="check">
              <input
                type="radio"
                name="access"
                value={choice.access}
                checked={access === choice.access}
                disabled={sharing.busy}
                aria-describedby="note-{choice.access}"
                onchange={() => choose(choice.access)}
              />{choice.text}
            </label>
            <span class="note" id="note-{choice.access}">{choice.about}</span>
          </div>
        {/each}
      </fieldset>

      {#if access === 'folders'}
        <fieldset class="group folders">
          <legend>Shared folders</legend>
          {#if folders.length === 0}
            <p class="note">No folder is shared yet.</p>
          {:else}
            <ul class="list" aria-label="Shared folders">
              {#each folders as folder (folder.name)}
                <li class="row">
                  <div class="who">
                    <span class="name">{displayName(folder.name)}</span>
                    <span class="dialog-path" title={displayName(folder.path)}>{displayName(folder.path)}</span>
                  </div>
                  <div class="buttons">
                    <button
                      class="btn"
                      type="button"
                      disabled={sharing.busy}
                      aria-label="Change {displayName(folder.name)} to {folder.writable ? 'read-only' : 'read & write'}"
                      onclick={() => sharing.setWritable(folder.name, !folder.writable)}
                    >{folder.writable ? 'Read & write' : 'Read-only'}</button>
                    <button class="btn" type="button" disabled={sharing.busy} aria-label="Remove {displayName(folder.name)}" onclick={() => sharing.remove(folder.name)}>Remove</button>
                  </div>
                </li>
              {/each}
            </ul>
          {/if}
          <div class="add">
            <button class="btn" type="button" disabled={sharing.busy} onclick={() => sharing.addFolder(writable)}>Add folder…</button>
            <label class="check"><input type="checkbox" bind:checked={writable} />Allow writing in it</label>
          </div>
        </fieldset>
      {/if}

      <fieldset class="group choices">
        <legend>Clipboard</legend>
        <label class="check">
          <input
            type="checkbox"
            bind:this={acceptBox}
            checked={sharing.clipAccept}
            disabled={sharing.busy}
            onchange={(event) => accept(event.currentTarget)}
          />Accept clipboard from {displayName(device.name)}
        </label>
        <div class="choice">
          <label class="check">
            <input
              type="checkbox"
              bind:this={syncBox}
              checked={sharing.clipSync}
              disabled={sharing.busy || !sharing.clipAccept}
              aria-describedby="note-clip-sync"
              onchange={(event) => keepInStep(event.currentTarget)}
            />Keep clipboard in step with {displayName(device.name)}
          </label>
          <span class="note" id="note-clip-sync">Both computers must turn this on. Items marked as passwords are never sent. Larger items are asked about first.</span>
        </div>
      </fieldset>

      <p class="note">Links inside shared folders are never followed. With Read &amp; write, the device can add, change and delete files there.</p>
    {/if}
  </div>

  <DialogFooter busy={false} cancel="Close" focus="cancel" failure={sharing.failure} onCancel={onClose} />
</Modal>

<style>
  .sections {
    display: flex;
    flex-direction: column;
    gap: 10px;
    max-height: min(560px, 68vh);
    overflow: auto;
  }

  .note,
  .failure {
    margin: 0;
  }

  .note {
    color: var(--dim);
  }

  .failure {
    color: var(--danger);
  }

  .choices,
  .folders {
    flex-direction: column;
    align-items: stretch;
  }

  .choice {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 2px 10px;
  }

  .choice .check {
    color: var(--text);
  }

  .list {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    align-items: center;
    gap: 6px 14px;
    padding: 6px 0;
    border-top: 1px solid var(--line);
  }

  .row:first-child {
    border-top: 0;
  }

  .who {
    display: flex;
    align-items: baseline;
    gap: 10px;
    min-width: 0;
  }

  .name,
  .dialog-path {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .dialog-path {
    color: var(--dim);
    font-size: 12px;
  }

  .buttons,
  .add {
    display: flex;
    align-items: center;
    gap: 8px;
  }
</style>
