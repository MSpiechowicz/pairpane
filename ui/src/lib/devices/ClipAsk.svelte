<script lang="ts">
  import { displayName, formatSize } from '$lib/panes/format';

  import { joinNames, type ClipboardSend } from './clipboard.svelte';

  let { clipboard }: { clipboard: ClipboardSend } = $props();
</script>

<!-- A large clipboard that is kept in step waits here until the user says whether it goes: the card stays until then. It is a
     question that came up by itself, so it is an alert dialog (a screen reader says it when it appears), and it takes no
     focus: the user was typing or copying somewhere else, and the card is not modal. -->
{#each clipboard.asking as ask (ask.id)}
  <div
    class="fade-in w-80 rounded-lg border border-line bg-panel p-4 text-sm text-fg shadow-lg"
    role="alertdialog"
    aria-label="Large clipboard"
    aria-describedby="clip-ask-{ask.id}"
  >
    <p class="m-0" id="clip-ask-{ask.id}">{displayName(`Send this large clipboard (${formatSize(ask.bytes)}) to ${joinNames(ask.devices)}?`)}</p>
    <div class="mt-3 flex justify-end gap-2">
      <button class="btn" type="button" onclick={() => void clipboard.answer(ask.id, false)}>Don't send</button>
      <button class="btn btn-primary" type="button" onclick={() => void clipboard.answer(ask.id, true)}>Send</button>
    </div>
  </div>
{/each}
