<script lang="ts">
  import { displayName } from '$lib/panes/format';

  import DecodedCanvas from './DecodedCanvas.svelte';
  import type { PreviewProps } from './previews';
  import TextView from './TextView.svelte';
  import ViewNotice from './ViewNotice.svelte';

  let { session, focus = false }: PreviewProps = $props();

  // Starts the plugin on the file the first time the view is drawn; the session keeps what it made.
  $effect(() => {
    session.openPlugin();
  });

  const output = $derived(session.plugin);
  const text = $derived(output?.text);
  const image = $derived(output?.image);

  // The text the plugin made is a session of its own; it wraps as the toolbar's Wrap says for this one.
  $effect(() => {
    if (text !== undefined) {
      text.wrap = session.wrap;
    }
  });

  /** The canvas could not draw the picture: the plugin's picture is of no use. */
  let refused = $state<string>();
</script>

<div class="plugin">
  {#if text !== undefined}
    <TextView session={text} {focus} />
  {:else if image !== undefined && refused === undefined}
    <div class="picture">
      <DecodedCanvas
        decoded={image}
        label={displayName(session.name)}
        onrefused={(why) => {
          refused = why === 'too-big' ? 'This image is too big to show here' : 'This image cannot be shown here';
          // The pixels cannot be drawn, so they are not kept (up to 64 MiB) until the viewer closes.
          if (output !== undefined) {
            output.image = undefined;
          }
        }}
      />
    </div>
  {/if}
  <ViewNotice
    error={refused ?? (output?.state === 'failed' ? output.error : undefined)}
    text={output === undefined || output.state === 'working' ? 'Working…' : undefined}
  />
</div>

<style>
  .plugin {
    position: relative;
    display: flex;
    flex: 1;
    flex-direction: column;
    min-height: 0;
  }

  .picture {
    display: flex;
    flex: 1;
    align-items: center;
    justify-content: center;
    min-height: 0;
    padding: 12px;
  }
</style>
