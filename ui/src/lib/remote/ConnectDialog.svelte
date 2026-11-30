<script lang="ts">
  import type { SavedSite } from '$lib/ipc/bindings/SavedSite';
  import DialogFooter from '$lib/ops/DialogFooter.svelte';
  import { displayName } from '$lib/panes/format';
  import Modal from '$lib/shell/Modal.svelte';

  import type { Remote } from './remote.svelte';
  import SavedList from './SavedList.svelte';
  import { formOf, toSavedInput } from './savedForm';
  import { toTarget } from './target';
  import '$lib/ops/fields.css';

  let { remote }: { remote: Remote } = $props();

  let host = $state('');
  let user = $state('');
  let port = $state('');
  let keyFile = $state('');
  let path = $state('');
  let name = $state('');
  /** The saved connection the fields change (Save keeps them as it), and whether its saved password stays. */
  let editing = $state.raw<SavedSite | undefined>();
  let keep = $state(true);
  /** Why the fields cannot be sent or kept; the server's own refusal is `remote.failure`. */
  let problem = $state<string | undefined>();
  /** What Save did. */
  let done = $state<string | undefined>();

  const uid = $props.id();
  const listId = `${uid}-hosts`;
  /** The host of the SSH configuration the field names, whose user and port the empty fields stand for. */
  const named = $derived(remote.hosts.find((candidate) => candidate.alias === host.trim()));
  const saved = $derived(remote.saved);

  // A connection that was forgotten is not edited any more.
  $effect(() => {
    if (editing !== undefined && !saved.sites.some((site) => site.id === editing?.id)) {
      editing = undefined;
    }
  });

  async function submit() {
    const target = toTarget({ host, user, port, keyFile });
    problem = typeof target === 'string' ? target : undefined;
    done = undefined;

    if (typeof target !== 'string') {
      await remote.connect(target);
    }
  }

  async function save() {
    done = undefined;
    problem = saved.problem;
    if (problem !== undefined) {
      return;
    }

    const input = toSavedInput({ name, host, user, port, keyFile, path }, editing?.id ?? null, keep);
    if (typeof input === 'string') {
      problem = input;
      return;
    }

    const kept = await saved.save(input);
    if (typeof kept === 'string') {
      problem = kept;
      return;
    }

    editing = kept;
    keep = true;
    done = `Saved “${displayName(kept.name)}”.`;
  }

  function edit(site: SavedSite) {
    ({ name, host, user, port, keyFile, path } = formOf(site));
    editing = site;
    keep = true;
    problem = undefined;
    done = undefined;
  }

  function stopEditing() {
    editing = undefined;
    done = undefined;
    problem = undefined;
  }

  async function forget(site: SavedSite) {
    problem = undefined;
    done = undefined;

    return saved.forget(site.id);
  }

  function onkeydown(event: KeyboardEvent) {
    if (event.key === 'Enter' && !event.isComposing) {
      event.preventDefault();
      void submit();
    }
  }
</script>

<Modal title="Connect to SFTP server" onClose={() => remote.close()}>
  {#if saved.sites.length > 0}
    <SavedList sites={saved.sites} busy={remote.busy} onConnect={(site) => remote.connectSaved(site)} onEdit={edit} onForget={forget} />
  {/if}
  <!-- Enter in a field connects; the stack of fields is one column. -->
  <div class="fields" role="presentation" {onkeydown}>
    <label class="labelled">
      Host
      <input
        class="field"
        type="text"
        spellcheck="false"
        autocomplete="off"
        list={listId}
        placeholder="example.com, or a host of ~/.ssh/config"
        data-autofocus
        bind:value={host}
      />
    </label>
    <datalist id={listId}>
      {#each remote.hosts as { alias, hostName } (alias)}
        <option value={alias}>{hostName ?? ''}</option>
      {/each}
    </datalist>
    <label class="labelled">
      User
      <input class="field" type="text" spellcheck="false" autocomplete="off" placeholder={named?.user ?? 'your user name'} bind:value={user} />
    </label>
    <label class="labelled">
      Port
      <input class="field" type="text" inputmode="numeric" autocomplete="off" placeholder={String(named?.port ?? 22)} bind:value={port} />
    </label>
    <label class="labelled">
      Key file
      <input class="field" type="text" spellcheck="false" autocomplete="off" placeholder="optional: a private key to try first" bind:value={keyFile} />
    </label>
    <label class="labelled">
      Start folder (optional)
      <input class="field" type="text" spellcheck="false" autocomplete="off" placeholder="an absolute path; the home folder when empty" bind:value={path} />
    </label>
    <label class="labelled">
      Name
      <input class="field" type="text" autocomplete="off" placeholder="to keep this connection under a name" bind:value={name} />
    </label>
  </div>
  {#if editing}
    <p class="hint">
      Changing “{displayName(editing.name)}”.
      <button class="link" type="button" onclick={stopEditing}>Save as a new connection instead</button>
    </p>
    {#if editing.hasPassword}
      <label class="check"><input type="checkbox" bind:checked={keep} />Keep saved password</label>
      <p class="hint">Changing the host, port or user removes the saved password.</p>
    {/if}
  {/if}
  <p class="hint">
    The password or passphrase, if one is needed, is asked for next. It is kept in memory only, until you quit; the password of a saved connection can
    be kept in the system keychain.
  </p>
  {#if saved.problem}
    <p class="hint" role="status">{saved.problem}</p>
  {:else if !saved.keychain}
    <p class="hint" role="status">There is no system keychain on this computer, so a password cannot be remembered.</p>
  {/if}
  {#if done}
    <p class="hint" role="status">{done}</p>
  {/if}
  <DialogFooter
    failure={problem ?? remote.failure}
    busy={remote.busy}
    confirm="Connect"
    alternate="Save"
    onConfirm={submit}
    onAlternate={save}
    onCancel={() => remote.close()}
  />
</Modal>

<style>
  .fields {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .labelled {
    flex: none;
  }

  .labelled :global(.field) {
    min-width: 0;
  }

  .link {
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent);
    cursor: pointer;
    text-decoration: underline;
  }
</style>
