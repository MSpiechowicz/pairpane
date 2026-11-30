import type { SavedSite } from '$lib/ipc/bindings/SavedSite';
import type { SavedSiteInput } from '$lib/ipc/bindings/SavedSiteInput';
import { IpcFailure, type Transport } from '$lib/ipc/transport';

/** The order the app keeps the saved connections in: by name ignoring case, then by id. */
function before(a: SavedSite, b: SavedSite): number {
  const left = a.name.toLowerCase();
  const right = b.name.toLowerCase();
  if (left !== right) {
    return left < right ? -1 : 1;
  }

  return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
}

/**
 * The saved connections the Connect dialog and the palette offer. The app keeps them (and a password of one, in the
 * system keychain): this holds what it listed, and never a password.
 */
export class Sites {
  /** The saved connections, in name order. */
  sites = $state.raw<SavedSite[]>([]);
  /** Why none are shown or they cannot be changed (a damaged file, no settings folder); nothing when all is well. */
  problem = $state<string | undefined>();
  /** The system has a keychain a password can be kept in; not known (false) until the connections are listed. */
  keychain = $state(false);

  readonly #ipc: Transport;
  /** Counts the loads: the answer of one that another has overtaken is dropped. */
  #loads = 0;

  constructor(ipc: Transport) {
    this.#ipc = ipc;
  }

  /**
   * Lists them again. When that cannot be done the list and the keychain stay as they were (a busy app must not look like
   * one with nothing saved) and, unless the app was only busy, `problem` says why.
   */
  async load() {
    const load = ++this.#loads;

    try {
      const listed = await this.#ipc.invoke('sites_list', undefined);
      if (load === this.#loads) {
        this.sites = listed.sites;
        this.problem = listed.problem ?? undefined;
        this.keychain = listed.keychain;
      }
    } catch (error) {
      const failure = IpcFailure.from(error);
      if (load === this.#loads && failure.code !== 'busy') {
        this.problem = failure.message;
      }
    }
  }

  /** Keeps `input` (a new connection, or a change of the one it names): the connection as kept, or why it was not. */
  async save(input: SavedSiteInput): Promise<SavedSite | string> {
    try {
      const site = await this.#ipc.invoke('sites_save', { site: input });
      this.replace(site);

      return site;
    } catch (error) {
      return IpcFailure.from(error).message;
    }
  }

  /** Forgets the connection `id`, with its password: why it could not be, or nothing. */
  async forget(id: string): Promise<string | undefined> {
    try {
      await this.#ipc.invoke('sites_forget', { id });
    } catch (error) {
      return IpcFailure.from(error).message;
    }

    this.drop(id);
    return undefined;
  }

  /** The connection as the app now has it (a new one, or a changed one). */
  replace(site: SavedSite) {
    this.sites = [...this.sites.filter((known) => known.id !== site.id), site].sort(before);
  }

  /** The connection `id` is no longer kept. */
  drop(id: string) {
    this.sites = this.sites.filter((known) => known.id !== id);
  }
}
