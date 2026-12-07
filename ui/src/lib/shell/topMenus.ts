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
];

/** The archive and pieces commands, in one top-bar menu of their own, alphabetically. */
export const ARCHIVE_ITEMS: readonly MenuItem[] = [
  { id: 'combine', label: 'Combine files…' },
  { id: 'extract', label: 'Extract…' },
  { id: 'pack', label: 'Pack…' },
  { id: 'split', label: 'Split file…' },
];

/** The app and pane commands, alphabetically: what the palette lists under commands too. */
export const COMMANDS_ITEMS: readonly MenuItem[] = [
  { id: 'measureFolders', label: 'Calculate folder sizes' },
  { id: 'palette', label: 'Command palette' },
  { id: 'compareFiles', label: 'Compare files…' },
  { id: 'compare', label: 'Compare folders' },
  { id: 'find', label: 'Find files…' },
  { id: 'flatView', label: 'Flat view' },
  { id: 'hotlist', label: 'Hotlist' },
  { id: 'terminal', label: 'Open terminal here' },
  { id: 'synchronize', label: 'Synchronize folders…' },
  { id: 'transfers', label: 'Transfers' },
];

export const NET_ITEMS: readonly MenuItem[] = [
  { id: 'connectSftp', label: 'Connect to server…' },
  { id: 'disconnectSftp', label: 'Disconnect from the server' },
  { id: 'devices', label: 'Devices…' },
  { id: 'sendClipboard', label: 'Send clipboard to a device…' },
];
