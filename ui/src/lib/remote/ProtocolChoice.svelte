<script lang="ts">
  import type { RemoteProtocol } from '$lib/ipc/bindings/RemoteProtocol';
  import '$lib/ops/fields.css';

  let {
    protocol = $bindable(),
    confirmed = $bindable(),
  }: {
    /** What the connection speaks. */
    protocol: RemoteProtocol;
    /** The user accepted that a plain FTP connection is not encrypted; it holds for one attempt, and the dialog that owns it takes it back. */
    confirmed: boolean;
  } = $props();

  let accept: HTMLInputElement | undefined = $state();

  /** Takes the focus to the box that accepts plain FTP, when there is one. */
  export function focus() {
    accept?.focus();
  }

  const CHOICES: { value: RemoteProtocol; label: string }[] = [
    { value: 'sftp', label: 'SFTP' },
    { value: 'ftps', label: 'FTPS (FTP over TLS)' },
    { value: 'ftp', label: 'FTP (not encrypted)' },
  ];
</script>

<fieldset class="group choice">
  <legend>Protocol</legend>
  {#each CHOICES as { value, label } (value)}
    <label class="check"><input type="radio" name="protocol" {value} bind:group={protocol} />{label}</label>
  {/each}
</fieldset>
{#if protocol === 'ftp'}
  <div class="warning" role="note">
    <p>Plain FTP is not encrypted: your password and the files you open travel over the network as they are, and anyone on the way can read them.</p>
    <label class="check"><input type="checkbox" bind:this={accept} bind:checked={confirmed} />Connect without encryption</label>
  </div>
{/if}

<style>
  .choice {
    flex: none;
  }

  .warning {
    margin-top: 8px;
    padding: 6px 10px 8px;
    border: 1px solid var(--danger);
    border-radius: 7px;
    color: var(--text);
  }

  .warning p {
    margin: 0 0 6px;
  }

  .warning .check {
    white-space: normal;
  }
</style>
