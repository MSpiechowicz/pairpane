<script lang="ts">
  import { untrack } from 'svelte';

  import type { Transport } from '$lib/ipc/transport';
  import Modal from '$lib/shell/Modal.svelte';

  import { type Notice, perform, specOf, watched } from './dialogs';
  import DialogFooter from './DialogFooter.svelte';
  import { Submission } from './submission.svelte';
  import type { OpRequest } from './targets';
  import './fields.css';

  let {
    request,
    ipc,
    onClose,
    onDone,
    onFailed,
    onNotice,
  }: {
    request: OpRequest;
    ipc: Transport;
    onClose: () => void;
    /** The job started, the item was renamed or made, or the link was made (its name is `name`). */
    onDone: (name: string) => void;
    /**
     * The backend refused or failed the request (the dialog shows why and stays): what it asked may have been done in part.
     * Not called for a refusal of the page's own, before anything was asked.
     */
    onFailed?: () => void;
    /** Called before `onDone` when there is something to tell: a new file that was not opened. */
    onNotice?: (notice: Notice) => void;
  } = $props();

  const spec = $derived(specOf(request));

  // The dialog is made for one request: what the field starts with is read once.
  let value = $state(untrack(() => spec.initial));
  let verify = $state(false);
  const submission = new Submission(() => onClose());

  /** The field has the focus; a name has its stem selected so that typing keeps the extension. */
  function select(input: HTMLInputElement) {
    input.focus();
    if (spec.stem === undefined) {
      input.select();
    } else {
      input.setSelectionRange(0, spec.stem);
    }
  }

  /** A move to or from a server that cannot tell the exact size and time of a file was refused: it can still be copied. */
  const copyInstead = $derived(request.kind === 'remote' && request.move && submission.failureCode === 'copyOnly');

  const submit = () => start(request);

  /** Asks for `asked`, which is `request` or, for Copy instead, the same as a copy. */
  async function start(asked: OpRequest) {
    if (submission.busy || value.trim() === '') {
      return;
    }

    // The same name asks for nothing: the backend would refuse it as taken.
    if (request.kind === 'rename' && value === request.name) {
      onDone(value);
      return;
    }

    await submission.run(async () => {
      let sent = false;
      let done;
      try {
        done = await perform(
          watched(ipc, () => (sent = true)),
          asked,
          value,
          verify,
        );
      } catch (error) {
        if (sent) {
          onFailed?.();
        }
        throw error;
      }

      if (done.notice) {
        onNotice?.(done.notice);
      }

      onDone(done.name);
    });
  }

  const copy = () => {
    if (request.kind === 'remote') {
      void start({ ...request, move: false });
    }
  };

  function onkeydown(event: KeyboardEvent) {
    if (event.key === 'Enter' && !event.isComposing && event.target instanceof HTMLInputElement) {
      event.preventDefault();
      void submit();
    }
  }
</script>

<Modal title={spec.title} onClose={submission.close}>
  <div class="row">
    <input
      class="field"
      type="text"
      spellcheck="false"
      autocomplete="off"
      aria-label={spec.label}
      readonly={spec.fixed}
      data-autofocus
      bind:value
      {onkeydown}
      {@attach select}
    />
    {#if spec.verify}
      <label class="check"><input type="checkbox" bind:checked={verify} {onkeydown} />Verify after {spec.confirm.toLowerCase()}</label>
    {/if}
  </div>
  {#if spec.hint}
    <p class="hint">{spec.hint}</p>
  {/if}
  <DialogFooter
    failure={submission.failure}
    busy={submission.busy}
    confirm={spec.confirm}
    alternate={copyInstead ? 'Copy instead' : undefined}
    onConfirm={submit}
    onAlternate={copy}
    onCancel={submission.close}
  />
</Modal>

<style>
  .row {
    display: flex;
    align-items: center;
    gap: 12px;
  }

  .row > .field {
    flex: 1;
    min-width: 0;
  }
</style>
