import type { CommandId } from '$lib/palette/commands';

/** What a top-bar menu asks for: a palette command, or the palette itself (it is no command of its own list). */
export type MenuCommand = CommandId | 'palette';

/**
 * An item of a top-bar menu. `keys` are for an item whose key is no action of the keymap (the pane's own keys); without
 * them the keymap's are shown. `announce: false` shows the keys but does not name them to assistive technology.
 */
export interface MenuItem {
  id: MenuCommand;
  label: string;
  keys?: string;
  announce?: false;
}

/** The pane's own keys: they stay as they are, so the menu shows them as fixed hints. */
export const MARK_ITEMS: readonly MenuItem[] = [
  { id: 'selectAll', label: 'Select all', keys: 'Ctrl+A' },
  { id: 'unselectAll', label: 'Unselect all' },
  { id: 'invertSelection', label: 'Invert selection', keys: '*' },
  // "+" separates the keys in `aria-keyshortcuts`, so the key is shown but not announced.
  { id: 'selectPattern', label: 'Select by pattern…', keys: '+', announce: false },
  { id: 'unselectPattern', label: 'Unselect by pattern…', keys: '-' },
  { id: 'compare', label: 'Compare folders' },
];

export const COMMANDS_ITEMS: readonly MenuItem[] = [
  { id: 'terminal', label: 'Open terminal here' },
  { id: 'palette', label: 'Command palette' },
  { id: 'hotlist', label: 'Hotlist' },
  { id: 'transfers', label: 'Transfers' },
  { id: 'flatView', label: 'Flat view' },
  { id: 'find', label: 'Find files…' },
  { id: 'measureFolders', label: 'Calculate folder sizes' },
];

export const NET_ITEMS: readonly MenuItem[] = [
  { id: 'connectSftp', label: 'Connect to server…' },
  { id: 'disconnectSftp', label: 'Disconnect from the server' },
  { id: 'devices', label: 'Devices…' },
  { id: 'sendClipboard', label: 'Send clipboard to a device…' },
];
