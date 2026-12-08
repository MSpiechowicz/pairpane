import { joinResult } from '$lib/find/results';
import type { ArchiveSpot } from '$lib/ipc/bindings/ArchiveSpot';
import type { Crumb } from '$lib/ipc/bindings/Crumb';
import type { Entry } from '$lib/ipc/bindings/Entry';
import type { FindId } from '$lib/ipc/bindings/FindId';
import type { ListEvent } from '$lib/ipc/bindings/ListEvent';
import type { PaneCapabilities } from '$lib/ipc/bindings/PaneCapabilities';
import type { PaneId } from '$lib/ipc/bindings/PaneId';
import type { PaneLocation } from '$lib/ipc/bindings/PaneLocation';
import { IpcFailure, type Transport } from '$lib/ipc/transport';

import { joinInner, sameSpot, spotOf } from './archive';
import { type RemotePlace, remoteOf, sameRemote } from './remote';

/** A listing slower than this shows a spinner in its pane; a faster one never flashes it. */
export const SPINNER_DELAY_MS = 150;

export type ListingStatus = 'loading' | 'ready' | 'error';

/** What an open asks for: a real folder (`null`: home) and one of its folders, a place inside an archive, a folder on a server (and one of its folders), or the results of a search. */
type Target =
  | { folder: string | null; child: string | null }
  | { spot: ArchiveSpot }
  | { remote: RemotePlace; child: string | null }
  | { results: FindId };

/** What a pane's view needs to hear about a listing besides its (reactive) state. */
export interface ListingHooks {
  /** An open begins (any open, a silent one included), before any of its events. */
  onOpen?: () => void;
  /** A listing started. `reload`: the same folder again (a change on disk, hidden toggled), not another folder. */
  onStart?: (reload: boolean) => void;
  /** A listing delivered its last batch. */
  onDone?: () => void;
  /** An open failed and the pane has nothing to show (a failed move away from a listed folder is a notice instead). */
  onFail?: () => void;
  /** An open of another folder failed and the pane stays in the folder it had (the notice says why). */
  onNotice?: () => void;
  /** Whether hidden entries are listed; asked as an open begins, so that a folder opened at startup is listed as the preferences say. */
  showHidden?: () => boolean;
}

/**
 * One pane's folder as the backend streams it: `start` sizes the list, batches fill it in order, `done` adds the
 * summary. Only the latest `open` of a pane may change its state; events of an earlier one are dropped. A folder
 * inside an archive is listed the same way (`openArchive`); the archive is then read-only and has no `path`. The
 * results of a search are listed the same way too (`openResults`): the entries are named by their path below the
 * folder searched, so the pane has no `path` either (nothing may treat those names as one folder's), and `enter`
 * opens the real folder. A folder on a server is listed the same way too (`openRemote`): it is read-only, and its
 * path is the server's, so the pane has neither a `path` nor a `folder` (nothing may use it as a local one).
 */
export class Listing {
  /** The real folder listed, or the folder that holds the archive shown. */
  #folder = $state<string | undefined>();
  /** Set while the pane shows a folder inside an archive. */
  archive = $state.raw<ArchiveSpot | undefined>();
  /** Set while the pane shows the results of a search; `folder` is then the folder searched. */
  results = $state<FindId | undefined>();
  /** Where the backend says the listing is (`undefined` before the first one); `archive` and `results` come from it. */
  place = $state.raw<PaneLocation | undefined>();
  /** What the backend says may be done with the entries (`undefined` before the first listing). */
  capabilities = $state.raw<PaneCapabilities | undefined>();
  parent = $state<string | null>(null);
  crumbs = $state.raw<Crumb[]>([]);
  /**
   * `total` slots; a slot is `undefined` until its batch arrives. A plain array filled in place (100 000 entries
   * must not be proxied, nor copied per batch); readers track `#revision`, bumped on every change.
   */
  #rows: (Entry | undefined)[] = [];
  #revision = $state(0);
  status = $state<ListingStatus>('loading');
  /** Set once loading has taken longer than {@link SPINNER_DELAY_MS}. */
  slow = $state(false);
  /** The folder cannot be shown at all (nothing listed before, or it failed partway). */
  error = $state<string | undefined>();
  /** Opening another folder failed; the current one stays listed and this says why. */
  notice = $state<string | undefined>();
  summary = $state<{ dirs: number; files: number; bytes: number; free: number | null } | undefined>();
  /**
   * How many times the folder shown was listed again (a change on disk, hidden toggled, the same folder opened once
   * more). What is kept about the folder's state on disk (a git status) is out of date once this changes.
   */
  reloads = $state(0);
  /** Milliseconds from `open` to the first batch (the first screen). */
  firstScreenMs = $state<number | undefined>();

  readonly #ipc: Transport;
  readonly #pane: PaneId;
  readonly #hooks: ListingHooks;
  #showHidden = false;
  #generation = 0;
  /** Aborted once the next open has started: the open it belongs to is not wanted any more (its password question goes unless that one needs it too). */
  #wanted: AbortController | undefined;
  #spinner: ReturnType<typeof setTimeout> | undefined;
  /** The folder changed while it was still loading: list it again once done. */
  #stale = false;
  /** Whether the latest open has delivered its `start`. */
  #started = false;

  /** Which of the two panes this listing is for. */
  get pane(): PaneId {
    return this.#pane;
  }

  /** Where on a server the pane is (set while it shows a folder there); a path of it is the server's, not a local one. */
  get remote(): RemotePlace | undefined {
    return remoteOf(this.place);
  }

  /** The real folder shown; `undefined` before the first listing, inside an archive, on a server and in search results (their names are no plain names of one folder). */
  get path(): string | undefined {
    return this.archive === undefined && this.results === undefined ? this.folder : undefined;
  }

  /** The real folder shown, the folder that holds the archive shown, or the folder searched; never one on a server. */
  get folder(): string | undefined {
    return this.remote === undefined ? this.#folder : undefined;
  }

  /** What is listed cannot be changed (the backend says so: inside an archive, for one). */
  get readonly(): boolean {
    return this.capabilities?.writable === false;
  }

  /** Tells one listed place from another: a folder, a folder inside an archive or on a server, or the results of a search. */
  get location(): string {
    const remote = this.remote;
    if (remote !== undefined) {
      return `\0remote\0${remote.site}\0${remote.dir}`;
    }

    if (this.results !== undefined) {
      return `${this.#folder}\0\0${this.results}`;
    }

    return this.archive === undefined ? (this.#folder ?? '') : `${this.archive.archive}\0${this.archive.dir}`;
  }

  get entries(): readonly (Entry | undefined)[] {
    void this.#revision;
    return this.#rows;
  }

  #setRows(rows: (Entry | undefined)[]) {
    this.#rows = rows;
    this.#revision += 1;
  }

  constructor(ipc: Transport, pane: PaneId, hooks: ListingHooks = {}) {
    this.#ipc = ipc;
    this.#pane = pane;
    this.#hooks = hooks;
  }

  /** Opens `path` (`null`: the home folder), or its folder `child`. */
  open(path: string | null, child: string | null = null): Promise<void> {
    return this.#open({ folder: path, child }, false);
  }

  /** Opens the folder of an archive `spot`, or its folder `child`. */
  openArchive(spot: ArchiveSpot, child: string | null = null): Promise<void> {
    const dir = child === null ? spot.dir : joinInner(spot.dir, child);
    return this.#open({ spot: { archive: spot.archive, dir } }, false);
  }

  /** Opens the folder of a server `place` (a pane's `remote`, or a crumb's place), or its folder `child`. */
  openRemote(place: RemotePlace, child: string | null = null): Promise<void> {
    return this.#open({ remote: place, child }, false);
  }

  /** Opens the folder a path-bar step `crumb` stands for: on a server its `path` is the server's. */
  openCrumb(crumb: Crumb): Promise<void> {
    const remote = this.remote;
    if (remote !== undefined) {
      return this.openRemote({ ...remote, dir: crumb.path });
    }

    return crumb.inside === undefined ? this.open(crumb.path) : this.openArchive({ archive: crumb.path, dir: crumb.inside });
  }

  /** Opens the folder above the one shown on the server (`parent`); nothing at its root. */
  openParent(): Promise<void> {
    const remote = this.remote;
    if (remote === undefined || this.parent === null) {
      return Promise.resolve();
    }

    return this.openRemote({ ...remote, dir: this.parent });
  }

  /** Lists the results of the search `id` (the backend keeps them under it); `..` leads to the folder searched. */
  openResults(id: FindId): Promise<void> {
    return this.#open({ results: id }, false);
  }

  /** What is shown now, as an open that lists it again. */
  #here(): Target {
    const remote = this.remote;
    if (remote !== undefined) {
      return { remote, child: null };
    }

    if (this.results !== undefined) {
      return { results: this.results };
    }

    return this.archive === undefined ? { folder: this.#folder ?? null, child: null } : { spot: this.archive };
  }

  /** Whether `target` is the place shown (a reload), not another one. */
  #isHere(target: Target): boolean {
    if ('results' in target) {
      return target.results === this.results;
    }

    if ('spot' in target) {
      return sameSpot(target.spot, this.archive);
    }

    if ('remote' in target) {
      return target.child === null && sameRemote(target.remote, this.place) && target.remote.dir === this.#folder;
    }

    return this.remote === undefined && this.archive === undefined && this.results === undefined && target.child === null && target.folder === (this.#folder ?? null);
  }

  #request(target: Target, onEvent: (event: ListEvent) => void, signal: AbortSignal) {
    const showHidden = (this.#showHidden = this.#hooks.showHidden?.() ?? this.#showHidden);
    if ('results' in target) {
      return this.#ipc.invoke('find_open', { pane: this.#pane, id: target.results, onEvent });
    }

    if ('spot' in target) {
      const { archive, dir } = target.spot;
      return this.#ipc.invoke('archive_open', { pane: this.#pane, archive, dir, showHidden, onEvent }, { signal });
    }

    if ('remote' in target) {
      const { site, dir } = target.remote;
      return this.#ipc.invoke('remote_open', { pane: this.#pane, site, dir, child: target.child, showHidden, onEvent });
    }

    const { folder, child } = target;
    return this.#ipc.invoke('pane_open', {
      pane: this.#pane,
      path: folder,
      child,
      showHidden,
      onEvent,
    });
  }

  /**
   * `quiet`: lists the shown folder again behind a failed open, only so the backend watches it once more; the
   * notice stays and the pane does not show itself as loading.
   */
  #open(target: Target, quiet: boolean): Promise<void> {
    const generation = ++this.#generation;
    const replaced = this.#wanted;
    this.#wanted = new AbortController();
    const started = performance.now();
    // Listing the shown folder again (a live update, hidden toggled) must not be answered by one more reload.
    const reload = this.#isHere(target);

    this.#hooks.onOpen?.();
    this.#stale = false;
    this.#started = false;

    if (!quiet) {
      this.status = 'loading';
      this.notice = undefined;
      clearTimeout(this.#spinner);
      this.slow = false;
      this.#spinner = setTimeout(() => {
        if (generation === this.#generation && this.status === 'loading') {
          this.slow = true;
        }
      }, SPINNER_DELAY_MS);
    }

    const onEvent = (event: ListEvent) => {
      if (generation === this.#generation) {
        this.#apply(event, started, reload);
      }
    };

    const request = this.#request(target, onEvent, this.#wanted.signal);

    // Only now: the new open has joined the password question of the old one (a reload of the same archive), which
    // would otherwise close, with what was typed in it, as its last waiter leaves.
    replaced?.abort();

    return request
      .then(() => undefined)
      .catch((error: unknown) => {
        if (generation === this.#generation) {
          this.#fail(IpcFailure.from(error).message, reload);
        }
      });
  }

  /** Lists the current folder again (after a change on disk, or with hidden entries toggled). */
  reload(): Promise<void> {
    return this.#open(this.#here(), false);
  }

  /** Lists hidden entries or not; the folder is listed again when that is a change. */
  setShowHidden(show: boolean): Promise<void> {
    if (show === this.#showHidden) {
      return Promise.resolve();
    }

    this.#showHidden = show;
    return this.reload();
  }

  /** Opens the folder named `name` inside the current one (inside an archive too); in search results it is the path below the folder searched. */
  enter(name: string): Promise<void> {
    const remote = this.remote;
    if (remote !== undefined) {
      return this.openRemote(remote, name);
    }

    if (this.results !== undefined) {
      return this.open(joinResult(this.#folder ?? '', name));
    }

    return this.archive === undefined ? this.open(this.#folder ?? null, name) : this.openArchive(this.archive, name);
  }

  #apply(event: ListEvent, started: number, wasReload: boolean) {
    switch (event.kind) {
      case 'start': {
        // A reload of the same folder keeps showing the previous rows (and summary) until the new ones replace
        // them, so a live update does not flash empty rows.
        const archive = spotOf(event.location);
        const results = event.location.kind === 'results' ? event.location.id : undefined;
        const reload =
          event.path === this.#folder &&
          sameSpot(archive, this.archive) &&
          results === this.results &&
          sameRemote(event.location, this.place) &&
          this.error === undefined;
        const next = new Array<Entry | undefined>(event.total);
        if (reload) {
          this.reloads += 1;
          this.#rows.slice(0, event.total).forEach((entry, index) => (next[index] = entry));
        } else {
          this.summary = undefined;
        }
        this.#started = true;
        this.error = undefined;
        this.#folder = event.path;
        this.place = event.location;
        this.capabilities = event.capabilities;
        this.archive = archive;
        this.results = results;
        this.parent = event.parent;
        this.crumbs = event.crumbs;
        this.#setRows(next);
        this.firstScreenMs = undefined;
        if (event.total === 0) {
          this.firstScreenMs = performance.now() - started;
        }
        this.#hooks.onStart?.(reload);
        break;
      }
      case 'batch': {
        event.entries.forEach((entry, index) => (this.#rows[event.offset + index] = entry));
        this.#revision += 1;
        this.firstScreenMs ??= performance.now() - started;
        break;
      }
      case 'done':
        this.summary = {
          dirs: event.dirs,
          files: event.files,
          bytes: event.bytes,
          free: event.free,
        };
        this.#settle('ready');
        this.#hooks.onDone?.();
        if (this.#stale) {
          void this.reload();
        }
        break;
      case 'changed':
        if (this.status === 'loading') {
          this.#stale = true;
        } else {
          void this.reload();
        }
        break;
      case 'error':
        this.#fail(event.error.message, wasReload);
        break;
    }
  }

  /** `wasReload`: the failed open was of the folder shown (nothing to go back to, or it would never end). */
  #fail(message: string, wasReload: boolean) {
    // Another folder could not be opened: stay in the current one and say why. The failed open made the backend
    // stop watching the shown folder, so it is listed again quietly to bring the watch back.
    if (!this.#started && this.#folder !== undefined && this.error === undefined) {
      this.notice = message;
      this.#settle('ready');

      // The owner may open another folder at once; that open brings the watch back by itself. A server's folder has no watch.
      const generation = this.#generation;
      this.#hooks.onNotice?.();
      if (!wasReload && generation === this.#generation && this.remote === undefined) {
        void this.#open(this.#here(), true);
      }

      return;
    }

    this.error = message;
    this.#setRows([]);
    this.summary = undefined;
    this.#settle('error');
    this.#hooks.onFail?.();
  }

  #settle(status: ListingStatus) {
    this.status = status;
    this.slow = false;
    clearTimeout(this.#spinner);
  }
}
