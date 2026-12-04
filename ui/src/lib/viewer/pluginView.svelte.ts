import type { PluginRef } from '$lib/ipc/bindings/PluginRef';
import type { PluginView } from '$lib/ipc/bindings/PluginView';
import type { ViewOpened } from '$lib/ipc/bindings/ViewOpened';
import { IpcFailure, type Transport } from '$lib/ipc/transport';

import { retryBusy, SLOW_BACKOFF_MS } from './busy';
import { IMAGE_CAP, readWhole } from './bytes';
import { type Decoded, parseDecoded } from './decoded';
import type { ViewSession } from './session.svelte';

/** The most a plugin's picture holds in the wire format: 16 million pixels of four bytes, and the eight bytes of the header. */
const PICTURE_CAP = IMAGE_CAP + 8;

/** What the plugin has made so far: nothing yet, a text or a picture, or why it made none. */
export type PluginState = 'working' | 'text' | 'image' | 'failed';

/**
 * What a viewer plugin makes of one file, asked for once and kept for as long as the session of the file is open. The
 * backend runs the plugin (one view at a time, so a busy answer is asked again after a longer wait) and answers with a
 * new viewer session that holds the result. A text stays in that session, which is adopted as a session of its own and
 * read like any text file. A picture is read whole from it, and the session is closed at once. Closing this closes
 * what it holds, and a result that arrives after it is closed is let go of.
 */
export class PluginOutput {
  state = $state<PluginState>('working');
  /** Why the plugin made nothing, in the backend's words (a fixed text) or the page's own. */
  error = $state<string | undefined>();
  /** The plugin's text, as a session to show with the text view. */
  text = $state.raw<ViewSession | undefined>();
  /** The plugin's picture, to draw on a canvas. */
  image = $state.raw<Decoded | undefined>();

  readonly #ipc: Transport;
  readonly #session: number;
  readonly #plugin: PluginRef;
  /** Makes the session that adopts what the backend opened. */
  readonly #adopt: (opened: ViewOpened) => ViewSession;
  readonly #abort = new AbortController();
  #started = false;

  constructor(ipc: Transport, session: number, plugin: PluginRef, adopt: (opened: ViewOpened) => ViewSession) {
    this.#ipc = ipc;
    this.#session = session;
    this.#plugin = plugin;
    this.#adopt = adopt;
  }

  /** Asks the backend to run the plugin; a second call does nothing. */
  start() {
    if (!this.#started) {
      this.#started = true;
      void this.#run();
    }
  }

  async #run() {
    const signal = this.#abort.signal;

    let view: PluginView;
    try {
      view = await retryBusy(() => this.#ipc.invoke('view_plugin', { session: this.#session, plugin: this.#plugin }), signal, SLOW_BACKOFF_MS);
    } catch (reason) {
      this.#fail(reason);
      return;
    }

    const output = this.#adopt(view.opened);
    if (signal.aborted) {
      output.close();
      return;
    }

    if (view.kind === 'text') {
      this.text = output;
      this.state = 'text';
      return;
    }

    try {
      const whole = await readWhole(output, PICTURE_CAP, signal);
      const image = parseDecoded(whole.buffer as ArrayBuffer);
      if (!signal.aborted) {
        this.image = image;
        this.state = 'image';
      }
    } catch (reason) {
      this.#fail(reason);
    } finally {
      output.close();
    }
  }

  #fail(reason: unknown) {
    if (!this.#abort.signal.aborted) {
      this.error = IpcFailure.from(reason).message;
      this.state = 'failed';
    }
  }

  /** Stops what is going on and lets go of the plugin's session; a second call does nothing. */
  close() {
    this.#abort.abort();
    this.text?.close();
  }
}
