<script lang="ts">
  import { onMount, untrack } from 'svelte';

  import type { Entry } from '$lib/ipc/bindings/Entry';
  import type { OpenChoice } from '$lib/ipc/bindings/OpenChoice';
  import type { OpenWithChoice } from '$lib/ipc/bindings/OpenWithChoice';
  import { IpcFailure, type Transport } from '$lib/ipc/transport';
  import { displayName, splitName } from '$lib/panes/format';
  import { PROGRAM_NOTICE } from '$lib/panes/openFile';

  import JobDialog from './JobDialog.svelte';
  import { DEFAULT_ARGUMENTS, splitArguments } from './openWith';
  import { Submission } from './submission.svelte';
  import './fields.css';

  let {
    ipc,
    path,
    entry,
    onClose,
    onDone,
    onNotice,
  }: {
    ipc: Transport;
    /** The folder the file is in. */
    path: string;
    entry: Entry;
    onClose: () => void;
    /** The program was started. */
    onDone: () => void;
    /** Says something once the dialog is gone: a program is not run by Enter. */
    onNotice: (text: string, error: boolean) => void;
  } = $props();

  /** The programs for the file; none until the backend has answered. */
  let choices = $state<OpenChoice[] | undefined>();
  /** The row that is chosen: the choices in order, then "Other program…". */
  let picked = $state(0);
  let program = $state('');
  let args = $state(DEFAULT_ARGUMENTS);
  let always = $state(true);
  const submission = new Submission(() => onClose());

  /** A rule is saved for the extension, so a file with none cannot have one. */
  const extension = $derived(splitName(entry).ext);
  const other = $derived(choices !== undefined && picked >= choices.length);

  /** What Open starts; none while the list is awaited or the typed program is empty. */
  const choice = $derived.by((): OpenWithChoice | undefined => {
    if (choices === undefined) {
      return undefined;
    }

    if (picked < choices.length) {
      return { id: choices[picked].id };
    }

    const typed = program.trim();
    return typed === '' ? undefined : { program: typed, args: splitArguments(args) };
  });

  onMount(async () => {
    try {
      choices = await ipc.invoke('file_open_with_list', { path, name: entry.name });
    } catch (error) {
      choices = [];
      submission.refuse(IpcFailure.from(error).message);
    }
  });

  /** The chosen row has the focus when the list appears (the program field when there is no other row). */
  function focusChosen(content: HTMLElement) {
    const listed = untrack(() => choices?.length ?? 0) > 0;
    content.querySelector<HTMLElement>(listed ? 'input:checked' : 'input[type="text"]')?.focus();
  }

  async function submit() {
    if (submission.busy || choice === undefined) {
      return;
    }

    await submission.run(async () => {
      const outcome = await ipc.invoke('file_open_with', { path, name: entry.name, choice, always: extension !== '' && always });
      if (outcome === 'runnable') {
        onNotice(PROGRAM_NOTICE, false);
      }

      onDone();
    });
  }
</script>

<JobDialog title="Open with…" confirm="Open" disabled={choice === undefined} {submission} onSubmit={submit}>
  <p class="file"><span class="dialog-path">{displayName(entry.name)}</span></p>
  {#if choices === undefined}
    <p class="hint">Looking for programs…</p>
  {:else}
    <div class="content" {@attach focusChosen}>
      {#if choices.length === 0}
        <p class="hint">No installed program was found for this type.</p>
      {/if}
      <fieldset class="list">
        <legend class="sr-only">Program</legend>
        {#each choices as { id, name, program: command, args: given, source, default: preferred }, index (id)}
          <label class="check row">
            <input type="radio" name="program" checked={picked === index} onchange={() => (picked = index)} />
            <span class="text">
              <span class="name">{displayName(name)}</span>
              {#if source === 'rule'}
                <span class="command">{displayName([command, ...given].join(' '))}</span>
              {/if}
            </span>
            {#if preferred}
              <span class="mark">Default</span>
            {/if}
          </label>
        {/each}
        <label class="check row">
          <input type="radio" name="program" checked={other} onchange={() => (picked = choices?.length ?? 0)} />
          <span class="name">Other program…</span>
        </label>
      </fieldset>
      {#if other}
        <input
          class="field"
          type="text"
          spellcheck="false"
          autocomplete="off"
          aria-label="Program"
          placeholder="Program (a name or an absolute path)"
          bind:value={program}
        />
        <input class="field" type="text" spellcheck="false" autocomplete="off" aria-label="Arguments" bind:value={args} />
        <p class="hint">Arguments are separated by spaces; {'{file}'} is the file.</p>
      {/if}
      {#if extension !== ''}
        <label class="check"><input type="checkbox" bind:checked={always} />Always open .{displayName(extension)} files with this</label>
      {/if}
    </div>
  {/if}
</JobDialog>

<style>
  .file {
    margin: 0;
  }

  .content {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .content :global(.hint) {
    margin: 0;
  }

  .list {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin: 0;
    padding: 0;
    border: 0;
  }

  .row {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .text {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .command {
    overflow: hidden;
    color: var(--dim);
    font: 11.5px var(--font-mono);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .mark {
    color: var(--dim);
    font-size: 11.5px;
  }
</style>
