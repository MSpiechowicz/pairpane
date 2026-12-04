import '@testing-library/jest-dom/vitest';
import { afterEach } from 'vitest';

import { pluginCatalog } from '../src/lib/plugins/catalog.svelte';
import { DEFAULT_PREFERENCES, preferences } from '../src/lib/shell/preferences.svelte';

// The preferences and the plugin catalog are the app's one: what a test sets does not reach the next.
afterEach(() => {
  preferences.restore({ ...DEFAULT_PREFERENCES });
  pluginCatalog.list = undefined;
  pluginCatalog.enabled = [];
});
