import type { Listing } from '$lib/panes/listing.svelte';
import type { RemotePlace } from '$lib/panes/remote';

/** What a card says when the folder a saved connection starts in cannot be listed. */
export const START_FOLDER_FAILED = 'The start folder of this connection could not be opened; the home folder is shown.';

/** How long a listing is waited for before it is taken as shown. */
const LISTING_WAIT_MS = 30_000;

/** Resolves once `listing` has stopped loading (listed, or failed). */
function settled(listing: Listing): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(() => finish(), LISTING_WAIT_MS);
    let stop = () => {};

    function finish() {
      clearTimeout(timer);
      resolve();
      queueMicrotask(() => stop());
    }

    stop = $effect.root(() => {
      $effect(() => {
        if (listing.status !== 'loading') {
          finish();
        }
      });
    });
  });
}

/**
 * Opens `home` (a folder of a server, where it starts) in `listing`, or `start` below the same server when the connection
 * has one: a start folder that cannot be listed falls back to the home folder, with a card saying so.
 */
export async function openAt(listing: Listing, home: RemotePlace, start: string | null, say: (text: string, error: boolean) => void) {
  if (start === null || start === home.dir) {
    await listing.openRemote(home);
    return;
  }

  await listing.openRemote({ ...home, dir: start });
  await settled(listing);

  if (listing.error !== undefined || listing.notice !== undefined) {
    await listing.openRemote(home);
    say(START_FOLDER_FAILED, true);
  }
}
