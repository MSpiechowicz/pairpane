<script lang="ts">
  import { displayName, displayText } from '$lib/panes/format';

  import type { CommandLine } from './command-line.svelte';

  let { commandLine }: { commandLine: CommandLine } = $props();

  const shown = $derived(commandLine.shown);
  /** A command that was not run has no output to show: the panel is its header and the note on why. */
  const outputless = $derived(shown?.status === 'failed' && shown.output === '');

  /** What the status line says of how the command stands. */
  const status = $derived.by(() => {
    switch (shown?.status) {
      case 'starting':
        return 'Starting…';
      case 'running':
        return 'Running…';
      case 'stopped':
        return 'Stopped';
      case 'failed':
        return 'Not run';
      case 'done':
        return shown.code === null || shown.code === undefined ? 'Ended' : `Exit code ${shown.code}`;
      default:
        return '';
    }
  });

  /** Keeps the newest output in view while it comes, unless the user scrolled up to read (until they scroll back down). */
  function follow(node: HTMLElement) {
    let atEnd = true;
    const onScroll = () => (atEnd = node.scrollHeight - node.scrollTop - node.clientHeight < 24);
    node.addEventListener('scroll', onScroll);

    $effect(() => {
      void shown?.output;
      if (atEnd) {
        node.scrollTop = node.scrollHeight;
      }
    });

    return () => node.removeEventListener('scroll', onScroll);
  }
</script>

{#if shown}
  <section class="output" class:sized={!outputless} aria-label="Command output">
    <header class="head">
      <span class="line" title={displayName(shown.line)}><span aria-hidden="true">❯ </span>{displayName(shown.line)}</span>
      <span class="status" class:bad={shown.status === 'failed' || (shown.status === 'done' && shown.code !== 0)} role="status">
        {status}
      </span>
      {#if commandLine.running}
        <button class="btn" type="button" onclick={() => commandLine.stop()}>Stop</button>
      {/if}
      <button class="btn" type="button" aria-label="Close the output" onclick={() => commandLine.close()}>Close</button>
    </header>
    {#if !outputless}
      <pre class="text" tabindex="-1" {@attach follow}>{displayText(shown.output)}</pre>
    {/if}
    {#if shown.note}
      <p class="note">{displayName(shown.note)}</p>
    {/if}
  </section>
{/if}

<style>
  /* Just above the dock's top edge, whatever the dock's height. */
  .output {
    position: absolute;
    left: 8px;
    right: 8px;
    bottom: calc(100% + 4px);
    z-index: 20;
    display: flex;
    flex-direction: column;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--panel);
    box-shadow: 0 8px 24px rgb(0 0 0 / 25%);
  }

  /* One height while output comes in, so the top edge does not climb with every line. */
  .output.sized {
    height: min(320px, 45vh);
  }

  .head {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 8px 6px 12px;
    border-bottom: 1px solid var(--line);
  }

  .line {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font: 12.5px var(--font-mono);
  }

  .status {
    color: var(--dim);
    font-size: 12px;
  }

  .status.bad {
    color: var(--danger);
  }

  .text {
    flex: 1;
    min-height: 40px;
    margin: 0;
    padding: 8px 12px;
    overflow: auto;
    font: 12px/1.45 var(--font-mono);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .note {
    margin: 0;
    padding: 4px 12px 8px;
    color: var(--dim);
    font-size: 12px;
  }
</style>
