<script lang="ts">
  import type { RemoteProtocol } from '$lib/ipc/bindings/RemoteProtocol';
  import type { SavedSite } from '$lib/ipc/bindings/SavedSite';
  import DialogFooter from '$lib/ops/DialogFooter.svelte';
  import { displayName } from '$lib/panes/format';
  import Modal from '$lib/shell/Modal.svelte';

  import ProtocolChoice from './ProtocolChoice.svelte';
  import type { Remote } from './remote.svelte';
  import SavedEditing from './SavedEditing.svelte';
  import SavedList from './SavedList.svelte';
  import { formOf, toSavedInput } from './savedForm';
  import { defaultPort, toTarget } from './target';
  import '$lib/ops/fields.css';

  /** Said when Connect is tried over plain FTP before the warning is accepted. */
  const UNCONFIRMED = 'Tick Connect without encryption to connect over plain FTP.';
  /** Said when a plain FTP connection is to be kept before the warning is accepted. */
  const UNCONFIRMED_SAVE = 'Tick Connect without encryption to save a plain FTP connection.';

  let { remote }: { remote: Remote } = $props();

  let protocol = $state<RemoteProtocol>('sftp');
  let choice: ProtocolChoice | undefined;
  /**
   * Plain FTP is to be used although it is not encrypted. It holds for one attempt: it is asked again when the
   * protocol, host, port or user changes, and after an attempt that did not end connected.
   */
  let confirmed = $state(false);
  let host = $state('');
  let user = $state('');
  let port = $state('');
  let keyFile = $state('');
  let path = $state('');
  let name = $state('');
  /** The saved connection the fields change (Save keeps them as it), and whether its saved password stays. */
  let editing = $state.raw<SavedSite | undefined>();
  let keep = $state(true);
  /** Whether the certificate trusted for the edited connection stays. */
  let keepCertificate = $state(true);
  /** Why the fields cannot be sent or kept; the server's own refusal is `remote.failure`. */
  let problem = $state<string | undefined>();
  /** What Save did. */
  let done = $state<string | undefined>();

  const uid = $props.id();
  const listId = `${uid}-hosts`;
  /** The host of the SSH configuration the field names, whose user and port the empty fields stand for. */
  const named = $derived(remote.hosts.find((candidate) => candidate.alias === host.trim()));
  const saved = $derived(remote.saved);
  const sftp = $derived(protocol === 'sftp');
  /** The connection that is changed is a plain FTP one that was accepted, and the fields still name its server and user. */
  const acceptedBefore = $derived(editing?.protocol === 'ftp' && editing.plainAccepted && sameServer(editing));

  // What was accepted for one server, account and protocol is not for another.
  $effect(() => {
    void [protocol, host, port, user];
    confirmed = false;
  });

  // The reminder to tick the box goes once it is ticked, or when there is no box any more.
  $effect(() => {
    if ((problem === UNCONFIRMED || problem === UNCONFIRMED_SAVE) && (confirmed || protocol !== 'ftp')) {
      problem = undefined;
    }
  });

  // A connection that was forgotten is not edited any more.
  $effect(() => {
    if (editing !== undefined && !saved.sites.some((site) => site.id === editing?.id)) {
      editing = undefined;
    }
  });

  /** The fields name the server and the user of `site` (the host in any case of the letters A to Z), as the app compares them. */
  function sameServer(site: SavedSite): boolean {
    const typed = port.trim();

    return asciiLower(host.trim()) === asciiLower(site.host) && (typed === '' ? null : Number(typed)) === site.port && (user.trim() || null) === site.user;
  }

  /** Only A to Z are lowercased, as the app compares hosts: another letter in another case is another host. */
  function asciiLower(text: string): string {
    return text.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
  }

  /** Plain FTP is not tried before the user has accepted that it is not encrypted (Enter in a field comes here too). */
  const unconfirmed = $derived(protocol === 'ftp' && !confirmed);

  async function submit() {
    if (unconfirmed) {
      problem = UNCONFIRMED;
      done = undefined;
      choice?.focus();

      return;
    }

    const target = toTarget({ host, user, port, keyFile, protocol });
    problem = typeof target === 'string' ? target : undefined;
    done = undefined;

    if (typeof target !== 'string') {
      await remote.connect(target);
      // The acceptance was for this attempt: when it did not end connected (refused, or a secret is asked for and may be
      // given up), the dialog asks again. A connected one closes the dialog. Not while another attempt is going on.
      if (!remote.busy) {
        confirmed = false;
      }
    }
  }

  async function save() {
    done = undefined;
    problem = saved.problem;
    if (problem !== undefined) {
      return;
    }

    const choices = { keepPassword: keep, acceptPlain: confirmed, keepCertificate: editing?.certificate != null && keepCertificate };
    const input = toSavedInput({ name, host, user, port, keyFile, path, protocol }, editing?.id ?? null, choices);
    if (typeof input === 'string') {
      problem = input;
      return;
    }

    // A plain FTP connection is kept once it is accepted: now, or when it was, for this server and user.
    if (protocol === 'ftp' && !confirmed && !acceptedBefore) {
      problem = UNCONFIRMED_SAVE;
      choice?.focus();
      return;
    }

    const kept = await saved.save(input);
    if (typeof kept === 'string') {
      problem = kept;
      return;
    }

    editing = kept;
    keep = true;
    keepCertificate = true;
    done = `Saved “${displayName(kept.name)}”.`;
  }

  function edit(site: SavedSite) {
    ({ name, host, user, port, keyFile, path, protocol } = formOf(site));
    editing = site;
    keep = true;
    keepCertificate = true;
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

<Modal title="Connect to server" onClose={() => remote.close()}>
  {#if saved.sites.length > 0}
    <SavedList sites={saved.sites} busy={remote.busy} onConnect={(site) => remote.connectSaved(site)} onEdit={edit} onForget={forget} />
  {/if}
  <!-- Enter in a field connects; the stack of fields is one column. -->
  <div class="fields" role="presentation" {onkeydown}>
    <ProtocolChoice bind:this={choice} bind:protocol bind:confirmed />
    <label class="labelled">
      Host
      <input
        class="field"
        type="text"
        spellcheck="false"
        autocomplete="off"
        list={sftp ? listId : undefined}
        placeholder={sftp ? 'example.com, or a host of ~/.ssh/config' : 'example.com'}
        data-autofocus
        bind:value={host}
      />
    </label>
    {#if sftp}
      <datalist id={listId}>
        {#each remote.hosts as { alias, hostName } (alias)}
          <option value={alias}>{hostName ?? ''}</option>
        {/each}
      </datalist>
    {/if}
    <label class="labelled">
      User
      <input class="field" type="text" spellcheck="false" autocomplete="off" placeholder={sftp ? (named?.user ?? 'your user name') : 'required; anonymous for a public server'} bind:value={user} />
    </label>
    <label class="labelled">
      Port
      <input class="field" type="text" inputmode="numeric" autocomplete="off" placeholder={String((sftp ? named?.port : undefined) ?? defaultPort(protocol))} bind:value={port} />
    </label>
    {#if sftp}
      <label class="labelled">
        Key file
        <input class="field" type="text" spellcheck="false" autocomplete="off" placeholder="optional: a private key to try first" bind:value={keyFile} />
      </label>
    {/if}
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
    <SavedEditing site={editing} bind:keep bind:keepCertificate onStop={stopEditing} />
  {/if}
  {#if !sftp}
    <p class="hint">The port is {defaultPort(protocol)} when it is left empty.</p>
  {/if}
  {#if protocol === 'ftps'}
    <p class="hint">A certificate the system does not trust is refused. Save the connection, then connect to it from the list to check its fingerprint and trust it.</p>
  {:else if protocol === 'ftp'}
    <p class="hint">The password of a plain FTP connection is never kept.</p>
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
    disabled={unconfirmed}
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
</style>
