<script lang="ts">
  import type { SavedSite } from '$lib/ipc/bindings/SavedSite';
  import { displayName } from '$lib/panes/format';
  import '$lib/ops/fields.css';

  import { fingerprintText } from './savedForm';

  let {
    site,
    keep = $bindable(),
    keepCertificate = $bindable(),
    onStop,
  }: {
    /** The saved connection the fields change. */
    site: SavedSite;
    /** Whether its saved password stays. */
    keep: boolean;
    /** Whether the certificate trusted for it stays. */
    keepCertificate: boolean;
    /** Save the fields as a new connection instead. */
    onStop: () => void;
  } = $props();
</script>

<p class="hint">
  Changing “{displayName(site.name)}”.
  <button class="link" type="button" onclick={onStop}>Save as a new connection instead</button>
</p>
{#if site.hasPassword}
  <label class="check"><input type="checkbox" bind:checked={keep} />Keep saved password</label>
  <p class="hint">Changing the host, port or user removes the saved password.</p>
{/if}
{#if site.certificate !== null}
  <p class="hint">Trusted certificate (SHA-256): <span class="fingerprint">{fingerprintText(site.certificate)}</span></p>
  <label class="check"><input type="checkbox" bind:checked={keepCertificate} />Keep trusted certificate</label>
  <p class="hint">Changing the protocol, host, port or user removes the trusted certificate.</p>
{/if}

<style>
  .link {
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent);
    cursor: pointer;
    text-decoration: underline;
  }

  .fingerprint {
    font-family: var(--font-mono);
    overflow-wrap: anywhere;
  }
</style>
