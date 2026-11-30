<script lang="ts">
  import { displayName } from '$lib/panes/format';
  import PasswordDialog from '$lib/ops/PasswordDialog.svelte';

  import ConnectDialog from './ConnectDialog.svelte';
  import type { Remote } from './remote.svelte';
  import { describe } from './savedForm';

  let { remote }: { remote: Remote } = $props();

  const prompt = $derived(remote.prompt);
  // A saved connection is named as the user named it.
  const host = $derived(displayName(remote.site?.name ?? remote.target?.host ?? ''));
  // A name says little: where the saved connection leads is shown with the question.
  const where = $derived(remote.site === undefined ? undefined : displayName(describe(remote.site)));
  const passphrase = $derived(prompt?.secret === 'passphrase');
  const what = $derived(passphrase ? 'passphrase' : 'password');
  const message = $derived.by(() => {
    if (prompt?.savedRefused) {
      return 'The saved password was not accepted. Enter it again.';
    }

    if (prompt?.wrong) {
      return `The ${what} is wrong. Try again.`;
    }

    return passphrase ? 'The private key is protected by a passphrase.' : 'The server asks for a password.';
  });
  // Told apart from the question: the key opened, but the server turned it down, so it asks for something else.
  const notice = $derived(prompt?.reason === 'keyNotAccepted' ? 'The key opened, but the server did not accept it.' : undefined);
  const alternate = $derived(
    prompt?.other === 'password' ? 'Use password instead' : prompt?.other === 'passphrase' ? "Use the key's passphrase instead" : undefined,
  );
</script>

{#if remote.shown}
  <ConnectDialog {remote} />
{/if}

{#if prompt}
  <!-- A new dialog whenever the asked kind changes (switched, or turned over by the server): nothing typed is carried across. -->
  {#key prompt.secret}
    <PasswordDialog
      title="{passphrase ? 'Passphrase' : 'Password'} for “{host}”"
      detail={where}
      {message}
      {notice}
      alert={prompt.wrong}
      label={passphrase ? 'Passphrase' : 'Password'}
      failure={prompt.failure}
      busy={prompt.busy}
      {alternate}
      bind:remember={() => prompt.remember ?? undefined, (value) => remote.setRemember(value ?? false)}
      onAlternate={() => remote.switchSecret()}
      onSubmit={(secret) => remote.submitSecret(secret)}
      onCancel={() => remote.cancelSecret()}
    />
  {/key}
{/if}
