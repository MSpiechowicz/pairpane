import { untrack } from 'svelte';

import type { SiteId } from '$lib/ipc/bindings/SiteId';
import type { ViewKind } from '$lib/ipc/bindings/ViewKind';
import type { ViewOpened } from '$lib/ipc/bindings/ViewOpened';
import { IpcFailure, type Transport } from '$lib/ipc/transport';

import { type PluginViewerSpec, pluginCatalog } from '$lib/plugins/catalog.svelte';

import { DEFAULT_ENCODING } from './encodings';
import { PluginOutput } from './pluginView.svelte';

/** What the toolbar asks to see: the file's own view (`auto`), its text, its bytes or what a viewer plugin makes of it. */
export type ViewMode = 'auto' | 'text' | 'hex' | 'plugin';

/** What is drawn: text, bytes, what a plugin made, or the preview that belongs to the kind (an image, a page, a rendering, a listing). */
export type Shown = 'text' | 'hex' | 'plugin' | 'preview';

/** The kinds that have a preview of their own; text and anything unknown are shown as text or bytes. */
const PREVIEWED: readonly ViewKind['kind'][] = ['markdown', 'image', 'pdf', 'audio', 'video', 'archive'];

/**
 * One viewer session on one file: the backend session it holds open, what the file is, and the choices the user
 * made for it (mode, encoding, wrapping). It opens at once and closes exactly once, also when it is closed before
 * the backend has answered. Every kind can be seen as text and as bytes, whatever its own view is, and a file a viewer
 * plugin is for can be seen as that plugin makes it (what the plugin made is the session's, and goes with it). A session
 * can also adopt a session the backend opened by itself (`given`): the output of a plugin, which is not offered a plugin.
 */
export class ViewSession {
  readonly name: string;
  readonly path: string;
  readonly ipc: Transport;
  /** What the user should know about why this file is shown (it was too large to edit). */
  readonly notice: string | undefined;
  /** For an entry of an archive: the folder it is in, inside the archive (`path` is then the archive file). */
  readonly inside: string | undefined;
  /** For a file on a server: which one (`path` is then the folder there). */
  readonly site: SiteId | undefined;

  status = $state<'opening' | 'ready' | 'failed'>('opening');
  /** Why the file could not be opened; the backend's own words (it never names a path). */
  error = $state<string | undefined>();
  opened = $state.raw<ViewOpened | undefined>();

  mode = $state<ViewMode>('auto');
  encoding = $state(DEFAULT_ENCODING);
  wrap = $state(false);
  /** The byte offset at the top of the text or hex view; the other one starts from it, and so does a search. */
  position = $state(0);

  /** What the viewer plugin made of the file; it is there once the plugin view has been drawn. */
  plugin = $state.raw<PluginOutput | undefined>();

  #closed = false;
  /** The session is the output of a plugin: it is read as it is, never given to a plugin again. */
  readonly #derived: boolean;

  constructor(ipc: Transport, path: string, name: string, notice?: string, inside?: string, site?: SiteId, given?: ViewOpened) {
    this.ipc = ipc;
    this.path = path;
    this.name = name;
    this.notice = notice;
    this.inside = inside;
    this.site = site;
    this.#derived = given !== undefined;

    if (given === undefined) {
      void this.#open();
    } else {
      this.#ready(given);
    }
  }

  async #open() {
    try {
      const opened = await this.#request();
      if (this.#closed) {
        this.#release(opened.session);
        return;
      }

      this.#ready(opened);
    } catch (error) {
      if (!this.#closed) {
        this.error = IpcFailure.from(error).message;
        this.status = 'failed';
      }
    }
  }

  #ready(opened: ViewOpened) {
    this.opened = opened;
    this.encoding = opened.encoding === '' ? DEFAULT_ENCODING : opened.encoding;
    this.status = 'ready';
  }

  /** Opens the file, the archive's entry (the backend reads it out of the archive for the session) or the file on the server (it reads it into a private copy). */
  #request(): Promise<ViewOpened> {
    if (this.site !== undefined) {
      return this.ipc.invoke('remote_view_open', { site: this.site, dir: this.path, name: this.name });
    }

    if (this.inside === undefined) {
      return this.ipc.invoke('view_open', { path: this.path, name: this.name });
    }

    return this.ipc.invoke('archive_view_open', { archive: this.path, dir: this.inside, name: this.name });
  }

  #release(session: number) {
    this.ipc.invoke('view_close', { session }).catch(() => {});
  }

  /** Ends the session on the backend (when it was opened); a second call does nothing. */
  close() {
    if (this.#closed) {
      return;
    }

    this.#closed = true;
    this.plugin?.close();
    if (this.opened !== undefined) {
      this.#release(this.opened.session);
    }
  }

  get id(): number | undefined {
    return this.opened?.session;
  }

  get size(): number {
    return this.opened?.size ?? 0;
  }

  get kind(): ViewKind['kind'] | undefined {
    return this.opened?.kind.kind;
  }

  /** Whether the kind has a preview of its own, which the modes `text` and `hex` are alternatives to. */
  get previewed(): boolean {
    return this.kind !== undefined && PREVIEWED.includes(this.kind);
  }

  /** The viewer plugin to offer for this file, if there is one: it is turned on, it is for the name and the file is not too big. Never for the output of a plugin. */
  get offer(): PluginViewerSpec | undefined {
    if (this.#derived || this.status !== 'ready') {
      return undefined;
    }

    return pluginCatalog.viewerFor(this.name, this.size);
  }

  /**
   * Starts the plugin on the file (once) and gives what it makes; the plugin view calls this when it is drawn. Nothing
   * when the file has no plugin to offer or the session is closed.
   */
  openPlugin(): PluginOutput | undefined {
    const offer = untrack(() => this.offer);
    const id = untrack(() => this.id);

    if (this.plugin === undefined && !this.#closed && offer !== undefined && id !== undefined) {
      const adopt = (opened: ViewOpened) => new ViewSession(this.ipc, this.path, this.name, undefined, this.inside, this.site, opened);
      this.plugin = new PluginOutput(this.ipc, id, offer.plugin, adopt);
      this.plugin.start();
    }

    return this.plugin;
  }

  /** The modes the toolbar offers: the preview only where there is one, the plugin's view only where there is an offer. */
  get modes(): readonly ViewMode[] {
    const own: readonly ViewMode[] = this.previewed ? ['auto', 'text', 'hex'] : ['text', 'hex'];

    return this.offer === undefined ? own : [...own, 'plugin'];
  }

  /**
   * What is drawn: `auto` is the preview, else what the plugin makes of a binary file it is offered for (and the bytes
   * where it makes nothing), the text of a text file and the bytes of anything binary.
   */
  get shown(): Shown {
    if (this.mode === 'text' || this.mode === 'hex') {
      return this.mode;
    }

    if (this.mode === 'plugin' && this.offer !== undefined) {
      return 'plugin';
    }

    if (this.previewed) {
      return 'preview';
    }

    if (this.kind !== 'binary') {
      return 'text';
    }

    // Only the plugin view the user asked for says why a plugin made nothing; the default falls back to the bytes.
    return this.offer !== undefined && this.plugin?.state !== 'failed' ? 'plugin' : 'hex';
  }

  /** The mode the toolbar marks: what is drawn, where there is no preview to name. */
  get marked(): ViewMode {
    return this.shown === 'preview' ? 'auto' : this.shown;
  }

  /** Whether the file's bytes are read as text in the encoding the user can change. */
  get decoded(): boolean {
    return this.shown === 'text' || (this.shown === 'preview' && this.kind === 'markdown');
  }

  /** Whether what is drawn is text that can be wrapped: a text, or a text a plugin made. */
  get wrappable(): boolean {
    return this.shown === 'text' || (this.shown === 'plugin' && this.plugin?.state === 'text');
  }
}
