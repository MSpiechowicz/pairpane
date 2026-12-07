<script lang="ts">
  import { displayName } from '$lib/panes/format';

  let {
    text,
    error = false,
    undoable = false,
    onUndo,
    onClose,
  }: {
    /** Shown as it is said, with controls and invisible characters of any name in it written out. */
    text: string;
    /** A failure: marked by the danger colour (its icon and edge), the text stays readable. */
    error?: boolean;
    /** Offers Undo, which does not take the focus until it is used. */
    undoable?: boolean;
    onUndo: () => void;
    onClose: () => void;
  } = $props();

  /** How long the card stays; hovering or focusing it stops the clock. */
  const LIFETIME = 8000;

  let hovered = $state(false);
  let focused = $state(false);
  let left = LIFETIME;
  const paused = $derived(hovered || focused);
  /** The mark of the card's kind: a fixed character, never anything of the notice's own. */
  const mark = $derived(error ? '!' : 'i');

  $effect(() => {
    if (paused) {
      return;
    }

    const started = Date.now();
    const timer = setTimeout(() => onClose(), left);

    return () => {
      clearTimeout(timer);
      left -= Date.now() - started;
    };
  });
</script>

<section
  class="toast fade-in"
  class:error
  style:--life="{LIFETIME}ms"
  aria-live="polite"
  aria-label="Notice"
  onmouseenter={() => (hovered = true)}
  onmouseleave={() => (hovered = false)}
  onfocusin={() => (focused = true)}
  onfocusout={(event) => (focused = event.currentTarget.contains(event.relatedTarget as Node | null))}
>
  <span class="icon" aria-hidden="true">{mark}</span>
  <p class="text">{displayName(text)}</p>
  {#if undoable}
    <button class="undo" type="button" onclick={onUndo}>Undo</button>
  {/if}
  <button class="close" type="button" aria-label="Close" onclick={onClose}>×</button>
  <!-- The time left before the card closes by itself; it stops with the clock. -->
  <span class="life" class:paused aria-hidden="true"></span>
</section>

<style>
  .toast {
    position: relative;
    display: flex;
    align-items: flex-start;
    gap: 10px;
    width: min(360px, calc(100vw - 24px));
    padding: 10px 8px 12px 12px;
    overflow: hidden;
    border: 1px solid var(--line);
    border-left: 3px solid var(--accent);
    border-radius: 10px;
    background: var(--panel);
    color: var(--text);
    font-size: 13px;
    box-shadow: 0 16px 50px rgb(0 0 0 / 0.35);
  }

  .toast.error {
    border-left-color: var(--danger);
  }

  .icon {
    flex: none;
    display: grid;
    place-items: center;
    width: 18px;
    height: 18px;
    margin-top: 1px;
    border-radius: 50%;
    background: color-mix(in srgb, var(--accent) 18%, transparent);
    color: var(--accent);
    font-size: 11px;
    font-weight: 700;
  }

  .error .icon {
    background: color-mix(in srgb, var(--danger) 18%, transparent);
    color: var(--danger);
  }

  .text {
    flex: 1;
    min-width: 0;
    margin: 1px 0 0;
    line-height: 1.4;
    overflow-wrap: anywhere;
  }

  .undo,
  .close {
    flex: none;
    border: 0;
    background: none;
    cursor: default;
    transition:
      color 0.12s,
      background-color 0.12s;
  }

  .undo {
    height: 22px;
    padding: 0 6px;
    border-radius: 5px;
    color: var(--accent-2);
    font-weight: 600;
  }

  .close {
    width: 22px;
    height: 22px;
    padding: 0;
    border-radius: 5px;
    color: var(--dim);
    font-size: 16px;
    line-height: 1;
  }

  .undo:hover,
  .close:hover {
    background: var(--panel-2);
  }

  .close:hover {
    color: var(--text);
  }

  .life {
    position: absolute;
    left: 0;
    bottom: 0;
    width: 100%;
    height: 2px;
    background: var(--accent);
    opacity: 0.5;
    transform-origin: left;
    animation: life var(--life) linear forwards;
  }

  .error .life {
    background: var(--danger);
  }

  .life.paused {
    animation-play-state: paused;
  }

  @keyframes life {
    to {
      transform: scaleX(0);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .life {
      display: none;
    }
  }
</style>
