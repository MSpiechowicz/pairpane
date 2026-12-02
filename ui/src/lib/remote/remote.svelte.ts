import type { ConnectOutcome } from '$lib/ipc/bindings/ConnectOutcome';
import type { ConnectTarget } from '$lib/ipc/bindings/ConnectTarget';
import type { PaneId } from '$lib/ipc/bindings/PaneId';
import type { SavedConnectOutcome } from '$lib/ipc/bindings/SavedConnectOutcome';
import type { SavedSite } from '$lib/ipc/bindings/SavedSite';
import type { SecretKind } from '$lib/ipc/bindings/SecretKind';
import type { SecretReason } from '$lib/ipc/bindings/SecretReason';
import type { SiteId } from '$lib/ipc/bindings/SiteId';
import type { SshHost } from '$lib/ipc/bindings/SshHost';
import { IpcFailure, type Transport } from '$lib/ipc/transport';
import type { PaneTabs } from '$lib/panes/tabs.svelte';

import { openAt } from './open.svelte';
import { PairedDevices } from './paired.svelte';
import { Sites } from './saved.svelte';
import { targetOf } from './savedForm';

/** The question of a server that needs a password or a key's passphrase before it lets the user in. */
export interface SecretPrompt {
  secret: SecretKind;
  /** The other kind that would let the user in too, when there is one: the dialog can be switched to it. */
  other: SecretKind | null;
  /** The last one given was not accepted. */
  wrong: boolean;
  /** Why this kind is asked after the other one was answered (the key opened but was refused); nothing else when `null`. */
  reason: SecretReason | null;
  /** Something other than a wrong secret went wrong with the last try. */
  failure: string | undefined;
  busy: boolean;
  /**
   * Whether the password is to be kept in the system keychain once it is accepted (a password of a saved connection,
   * where there is a keychain); `null` when the question has no such choice.
   */
  remember: boolean | null;
  /** The password that was saved is the one that was not accepted (nothing was typed). */
  savedRefused: boolean;
}

/**
 * Connecting to a server (SFTP, FTPS or FTP) and leaving it again. The Connect dialog collects where to connect; a server that
 * wants a password (or the passphrase of a key) is asked for it in the password dialog and the connection tried
 * again with it. The secret goes with the one call, together with the kind the server asked for (a password is
 * never sent as a passphrase, nor the other way round), and is not kept here. A connection that is made is opened in
 * the active pane, at the server's home folder (or the start folder of a saved connection).
 *
 * A saved connection (`site`) is connected to by the app: it tries the password kept for it in the system keychain, if
 * there is one, and the page never sees it. A password typed for one is kept there only when `remember` is ticked.
 */
export class Remote {
  /** The Connect dialog is open. */
  shown = $state(false);
  /** The hosts the user's SSH configuration names, for the suggestions of the dialog. */
  hosts = $state.raw<SshHost[]>([]);
  /** The connections that were saved. */
  readonly saved: Sites;
  /** The paired devices the drive menu offers as places to open. */
  readonly paired: PairedDevices;
  /** The saved connection that is being connected to (and asked a secret for); `undefined` for one typed in the dialog. */
  site = $state.raw<SavedSite | undefined>();
  /** A connection is being made. */
  busy = $state(false);
  /** Why the last connection was refused, when it was not for a secret. */
  failure = $state<string | undefined>();
  /** The password (or passphrase) question on the screen, if any. */
  prompt = $state.raw<SecretPrompt | undefined>();
  /** Where the question on the screen is for: nothing but this is kept of the attempt. */
  target = $state.raw<ConnectTarget | undefined>();

  readonly #ipc: Transport;
  readonly #panes: Record<PaneId, PaneTabs>;
  readonly #active: () => PaneId;
  readonly #say: (text: string, error: boolean) => void;
  /** Counts the attempts: the answer of one that was given up (the dialog closed) is dropped. */
  #attempt = 0;
  /** The attempts whose `remote_connect` is still in flight. */
  #flight = 0;
  /** The servers an attempt of this one reached and opened in a pane: the pane may not list yet, but it is wanted. */
  readonly #claimed = new Set<SiteId>();
  /**
   * The saved connection had a password kept when this connect began. Trusting a certificate forgets it, so the record says
   * it has none by the time the question for the password comes; the question still starts with Remember ticked then.
   */
  #hadPassword = false;
  /** The servers an abandoned attempt reached while another attempt was in flight: judged when none is. */
  readonly #orphans = new Set<SiteId>();

  constructor(ipc: Transport, panes: Record<PaneId, PaneTabs>, active: () => PaneId, say: (text: string, error: boolean) => void) {
    this.#ipc = ipc;
    this.#panes = panes;
    this.#active = active;
    this.#say = say;
    this.saved = new Sites(ipc);
    this.paired = new PairedDevices(ipc);
  }

  /** A dialog has the keyboard: the shortcuts and Tab are its own then. */
  get modal(): boolean {
    return this.shown || this.prompt !== undefined;
  }

  /**
   * Opens the Connect dialog; the hosts the configuration names and the saved connections are asked for meanwhile (none
   * when they cannot be read).
   */
  async show() {
    this.shown = true;
    this.failure = undefined;

    await Promise.all([this.#loadHosts(), this.saved.load()]);
  }

  async #loadHosts() {
    try {
      this.hosts = await this.#ipc.invoke('remote_hosts', undefined);
    } catch {
      this.hosts = [];
    }
  }

  /** Closes the dialogs; a connection still being made is given up. */
  close() {
    this.#attempt += 1;
    this.shown = false;
    this.busy = false;
    this.failure = undefined;
    this.prompt = undefined;
    this.target = undefined;
    this.site = undefined;
  }

  /** Connects to `target`; the server may ask for a secret first (`prompt`). */
  async connect(target: ConnectTarget) {
    if (this.busy) {
      return;
    }

    this.site = undefined;
    this.#hadPassword = false;
    this.target = target;
    await this.#try(null);
  }

  /** Connects to the saved connection `site`, with its password if one is kept; the server may ask for a secret first. */
  async connectSaved(site: SavedSite) {
    if (this.busy) {
      return;
    }

    this.site = site;
    this.#hadPassword = site.hasPassword;
    this.target = targetOf(site);
    await this.#try(null);
  }

  /**
   * Opens the paired device `nodeId` in the active pane, at the root of what it shares. A device asks for no secret (the
   * pairing is its credential); a refusal is told in a toast, as for a saved connection chosen in the palette.
   */
  async connectDevice(nodeId: string) {
    if (this.busy) {
      return;
    }

    const attempt = ++this.#attempt;
    this.#flight += 1;
    this.busy = true;

    try {
      const outcome = await this.#ipc.invoke('devices_connect', { nodeId });
      if (outcome.kind === 'secretNeeded') {
        throw new Error('This device could not be opened.');
      }

      if (attempt === this.#attempt) {
        this.#answered(outcome, undefined, true);
      } else {
        await this.#release(outcome.site);
      }
    } catch (error) {
      this.#failed(attempt, error);
    } finally {
      await this.#landed();
    }
  }

  /** The password of the question on the screen is to be kept in the system keychain, or not. */
  setRemember(remember: boolean) {
    if (this.prompt !== undefined && this.prompt.remember !== null) {
      this.prompt = { ...this.prompt, remember };
    }
  }

  /** The secret typed in the password dialog: the connection is tried again with it. */
  async submitSecret(secret: string) {
    if (this.prompt !== undefined && !this.prompt.busy) {
      await this.#try(secret);
    }
  }

  /**
   * The user asks for the other kind of secret (`other`) instead of the one shown: the two swap, so the way back is
   * open too. Nothing is sent, and nothing typed or said about the last try carries over.
   */
  switchSecret() {
    const prompt = this.prompt;
    if (prompt === undefined || prompt.busy || prompt.other === null) {
      return;
    }

    this.prompt = {
      secret: prompt.other,
      other: prompt.secret,
      wrong: false,
      reason: null,
      failure: undefined,
      busy: false,
      remember: this.#remember(prompt.other, null),
      savedRefused: false,
    };
  }

  /** The password dialog was left: back to the Connect dialog. */
  cancelSecret() {
    if (this.prompt?.busy !== true) {
      this.#attempt += 1;
      this.prompt = undefined;
      this.site = undefined;
    }
  }

  /**
   * Whether a `kind` of secret can be kept for the saved connection: `previous` if that was chosen already, else as the
   * connection has one (or had one when this connect began, see `#hadPassword`). The password of a plain FTP connection is never kept.
   */
  #remember(kind: SecretKind, previous: boolean | null): boolean | null {
    if (kind !== 'password' || this.site === undefined || this.site.protocol === 'ftp' || !this.saved.keychain) {
      return null;
    }

    return previous ?? (this.site.hasPassword || this.#hadPassword);
  }

  async #try(secret: string | null) {
    const target = this.target;
    if (target === undefined) {
      return;
    }

    // The kind is the one the server asked for; a secret never goes without it.
    const kind = secret === null ? null : (this.prompt?.secret ?? null);
    if (secret !== null && kind === null) {
      return;
    }

    const site = this.site;
    // Only a password that is typed can be kept; a saved one is tried by the app without any word of it here.
    const remember = kind === 'password' && this.prompt?.remember === true;
    const attempt = ++this.#attempt;
    this.#flight += 1;
    this.#working(true);

    try {
      const { outcome, site: kept, note } = await this.#send(target, site, kind === null ? null : secret, kind, remember);
      this.#kept(site, kept, note);
      if (attempt === this.#attempt) {
        this.#answered(outcome, kept ?? undefined, secret === null);
      } else if (outcome.kind === 'connected') {
        await this.#release(outcome.site);
      }
    } catch (error) {
      this.#failed(attempt, error);
    } finally {
      await this.#landed();
    }
  }

  /** The attempt failed: that is told, unless it was given up. */
  #failed(attempt: number, error: unknown) {
    if (attempt === this.#attempt) {
      this.#refused(IpcFailure.from(error).message);
    }
  }

  /** An attempt is no longer in flight; when none is, the servers that were left to wait are judged. */
  async #landed() {
    this.#flight -= 1;
    if (this.#flight === 0) {
      await this.#sweep();
    }
  }

  /** Asks the app to connect: to the saved connection `site` when there is one (it answers what became of it too). */
  async #send(target: ConnectTarget, site: SavedSite | undefined, secret: string | null, kind: SecretKind | null, remember: boolean): Promise<SavedConnectOutcome> {
    if (site === undefined) {
      return { outcome: await this.#ipc.invoke('remote_connect', { target, secret, kind }), site: null, note: null };
    }

    return this.#ipc.invoke('remote_connect_saved', { id: site.id, secret, kind, remember });
  }

  /** What an attempt at the saved connection `site` left: the connection as it is now (none when it was forgotten meanwhile), and a note for the user. */
  #kept(site: SavedSite | undefined, kept: SavedSite | null, note: string | null) {
    if (site === undefined) {
      return;
    }

    if (kept === null) {
      this.saved.drop(site.id);
    } else {
      this.saved.replace(kept);
      this.site = this.site?.id === kept.id ? kept : this.site;
    }

    if (note !== null) {
      this.#say(note, false);
    }
  }

  #working(busy: boolean) {
    this.busy = busy;
    if (this.prompt !== undefined) {
      this.prompt = { ...this.prompt, busy, failure: busy ? undefined : this.prompt.failure };
    }
  }

  /** `site` is the saved connection as it is now; `silent`: nothing was typed (the saved password, if any, was tried). */
  #answered(outcome: ConnectOutcome, site: SavedSite | undefined, silent: boolean) {
    if (outcome.kind === 'secretNeeded') {
      this.busy = false;
      this.prompt = {
        secret: outcome.secret,
        other: outcome.other,
        wrong: outcome.wrong,
        reason: outcome.reason,
        failure: undefined,
        busy: false,
        remember: this.#remember(outcome.secret, this.prompt?.remember ?? null),
        savedRefused: silent && outcome.wrong && site !== undefined,
      };
      return;
    }

    this.#claimed.add(outcome.site);
    const place = { kind: 'remote', site: outcome.site, label: outcome.label, dir: outcome.home } as const;
    this.close();
    void openAt(this.#panes[this.#active()].view.listing, place, site?.path ?? null, this.#say);
  }

  /**
   * The connection of an attempt that was given up while it was made came through: nobody is told of it, so it is
   * closed again, unless a pane shows that server or an attempt of its own claimed it. The server hands one connection
   * to every attempt at it, so while another attempt is in flight (it may be about to claim this very server) the
   * decision waits until none is (`#sweep`). A server that cannot be told so is left; it is closed with the app.
   */
  async #release(site: SiteId) {
    if (this.#wanted(site)) {
      return;
    }

    if (this.#flight > 1) {
      this.#orphans.add(site);
      return;
    }

    await this.#close(site);
  }

  /** No attempt is in flight any more: the servers that were left to wait are closed, unless one was wanted meanwhile. */
  async #sweep() {
    const sites = [...this.#orphans];
    this.#orphans.clear();

    for (const site of sites) {
      if (!this.#wanted(site)) {
        await this.#close(site);
      }
    }
  }

  async #close(site: SiteId) {
    this.#claimed.delete(site);

    try {
      await this.#ipc.invoke('remote_disconnect', { site });
    } catch {
      // Nothing is shown of it, so there is nothing to tell the user.
    }
  }

  /** The server `site` is claimed by an attempt of this one, or a pane is on it. */
  #wanted(site: SiteId): boolean {
    return this.#claimed.has(site) || this.#shows(site);
  }

  /** A pane (a tab of it too) is on the server `site`. */
  #shows(site: SiteId): boolean {
    return [this.#panes.left, this.#panes.right].some(
      (tabs) => tabs.view.listing.remote?.site === site || tabs.tabs.some((tab) => tab.remote?.site === site),
    );
  }

  #refused(message: string) {
    this.busy = false;

    if (this.prompt === undefined && !this.shown) {
      // A saved connection chosen in the palette: there is no dialog to tell it in.
      this.#say(message, true);
    } else if (this.prompt === undefined) {
      this.failure = message;
    } else {
      this.prompt = { ...this.prompt, busy: false, failure: message };
    }
  }

  /** Closes the connection the pane `tabs` is on; every pane and tab that was on it goes back to its last folder on disk. */
  async disconnect(tabs: PaneTabs) {
    const site = tabs.view.listing.remote?.site;
    if (site === undefined) {
      this.#say('This pane is not on a server.', true);
      return;
    }

    try {
      await this.#ipc.invoke('remote_disconnect', { site });
    } catch (error) {
      this.#say(IpcFailure.from(error).message, true);
      return;
    }

    this.#claimed.delete(site);
    this.#panes.left.dropSite(site);
    this.#panes.right.dropSite(site);
  }
}
