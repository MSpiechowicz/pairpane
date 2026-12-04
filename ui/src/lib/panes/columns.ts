import type { Preferences } from '$lib/ipc/bindings/Preferences';
import type { Flag } from '$lib/shell/preferences.svelte';

import { isWindowsPlatform } from './keys';
import type { PluginColumn, SortColumn } from './order';

/** The column a plugin adds, as the pane needs it to lay it out: its name in the header and the width of its track. */
export interface PluginTrack {
  column: PluginColumn;
  /** The width of the track, in pixels. */
  width: number;
}

/** One column of the detailed layout besides the name. */
interface ColumnSpec {
  column: Exclude<SortColumn, 'name' | PluginColumn>;
  /** The header's button. */
  label: string;
  /** The class of its cell in the header and in a row (the stylesheets hide the cells of the columns the narrow layout drops). */
  cell: string;
  /** The preference that shows the column. */
  shownBy: Flag;
  /** The width of its track in the grid. */
  width: string;
  /** The narrow layout keeps the column. */
  narrow: boolean;
}

/**
 * The columns the settings can hide, in the order the header and the rows have them. A column is added here (with its
 * preference), in the cells of a row and in the stylesheets of the header and the row (for the narrow layout).
 */
export const COLUMNS: readonly ColumnSpec[] = [
  { column: 'ext', label: 'Ext', cell: 'ex', shownBy: 'showExt', width: '48px', narrow: false },
  { column: 'size', label: 'Size', cell: 'sz', shownBy: 'showSize', width: '74px', narrow: true },
  { column: 'modified', label: 'Modified', cell: 'dt', shownBy: 'showModified', width: '118px', narrow: false },
  { column: 'dimensions', label: 'Dimensions', cell: 'dm', shownBy: 'showDimensions', width: '92px', narrow: false },
  { column: 'checksum', label: 'Checksum', cell: 'ck', shownBy: 'showChecksum', width: '104px', narrow: false },
  { column: 'git', label: 'Git', cell: 'gt', shownBy: 'showGit', width: '44px', narrow: false },
];

/** Whether the settings show the column of `spec` here: the Git column is not there on Windows (yet), whatever was saved in the settings. */
function isOn(spec: ColumnSpec, preferences: Readonly<Preferences>): boolean {
  return preferences[spec.shownBy] && !(spec.column === 'git' && isWindowsPlatform());
}

/**
 * Whether the pane shows `column`; the name is always shown. A plugin's column is shown while that plugin is one of
 * `plugins` (the ones that are turned on).
 */
export function shows(column: SortColumn, preferences: Readonly<Preferences>, plugins: readonly PluginTrack[] = []): boolean {
  return column === 'name' || COLUMNS.some((spec) => spec.column === column && isOn(spec, preferences)) || plugins.some((plugin) => plugin.column === column);
}

/** The icon and the name, which are always there. */
const FIXED = '20px minmax(0, 1fr)';

/**
 * The grid of the header and of every row: the icon, the name and the columns that are shown, in the order the
 * header has them, then the columns of the `plugins` that are turned on. The narrow layout drops the columns that do not
 * stay in it, whatever the settings say about them, and all the plugins' columns.
 */
export function columnTracks(preferences: Readonly<Preferences>, plugins: readonly PluginTrack[] = []): { full: string; narrow: string } {
  const shown = COLUMNS.filter((spec) => isOn(spec, preferences));
  const tracks = (specs: readonly ColumnSpec[]) => specs.map((spec) => ` ${spec.width}`).join('');
  const added = plugins.map((plugin) => ` ${plugin.width}px`).join('');

  return { full: `${FIXED}${tracks(shown)}${added}`, narrow: `${FIXED}${tracks(shown.filter((spec) => spec.narrow))}` };
}
