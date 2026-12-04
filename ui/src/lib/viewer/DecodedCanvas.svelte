<script lang="ts">
  import { type Decoded, type Drawn, drawDecoded } from './decoded';

  let {
    decoded,
    label,
    onrefused,
  }: {
    /** The picture to draw, as large as the canvas. */
    decoded: Decoded;
    /** What the picture is called, for people who cannot see it. */
    label: string;
    /** The picture could not be drawn: there is no 2D context, or the webview refused one this big. */
    onrefused: (why: Exclude<Drawn, 'drawn'>) => void;
  } = $props();

  let canvas = $state<HTMLCanvasElement>();

  // Draws the pixels once the canvas is mounted.
  $effect(() => {
    if (canvas === undefined) {
      return;
    }

    const drawn = drawDecoded(canvas, decoded);
    if (drawn !== 'drawn') {
      onrefused(drawn);
    }
  });
</script>

<!-- svelte-ignore a11y_no_interactive_element_to_noninteractive_role -- a canvas is the picture itself, not a control -->
<canvas bind:this={canvas} role="img" aria-label={label} width={decoded.width} height={decoded.height}></canvas>

<style>
  canvas {
    max-width: 100%;
    max-height: 100%;
    object-fit: contain;
  }
</style>
