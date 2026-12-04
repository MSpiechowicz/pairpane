import { render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { DEFAULT_PREFERENCES, preferences } from '$lib/shell/preferences.svelte';

import { entry, fakeBackend } from '../../../tests/panes';
import ColumnHeader from './ColumnHeader.svelte';
import { columnTracks, shows } from './columns';
import PaneRow from './PaneRow.svelte';
import { PaneTabs } from './tabs.svelte';

const none = { ...DEFAULT_PREFERENCES, showExt: false, showSize: false, showModified: false };

describe('the grid of the columns', () => {
  it('has the icon, the name and every column the settings show', () => {
    expect(columnTracks(DEFAULT_PREFERENCES)).toEqual({
      full: '20px minmax(0, 1fr) 48px 74px 118px',
      narrow: '20px minmax(0, 1fr) 74px',
    });
  });

  it('drops a column that is hidden and keeps the others in their order', () => {
    expect(columnTracks({ ...DEFAULT_PREFERENCES, showExt: false }).full).toBe('20px minmax(0, 1fr) 74px 118px');
    expect(columnTracks({ ...DEFAULT_PREFERENCES, showSize: false }).full).toBe('20px minmax(0, 1fr) 48px 118px');
    expect(columnTracks({ ...DEFAULT_PREFERENCES, showModified: false }).full).toBe('20px minmax(0, 1fr) 48px 74px');
    expect(columnTracks(none)).toEqual({ full: '20px minmax(0, 1fr)', narrow: '20px minmax(0, 1fr)' });
  });

  it('the narrow layout has the size only when it is shown', () => {
    expect(columnTracks({ ...DEFAULT_PREFERENCES, showSize: false }).narrow).toBe('20px minmax(0, 1fr)');
  });

  it('puts the dimensions and the checksum after Modified when the settings show them, and not in the narrow layout', () => {
    const extra = { ...DEFAULT_PREFERENCES, showDimensions: true, showChecksum: true };

    expect(columnTracks({ ...extra, showDimensions: false }).full).toBe('20px minmax(0, 1fr) 48px 74px 118px 104px');
    expect(columnTracks({ ...extra, showChecksum: false }).full).toBe('20px minmax(0, 1fr) 48px 74px 118px 92px');
    expect(columnTracks({ ...extra, showModified: false }).full).toBe('20px minmax(0, 1fr) 48px 74px 92px 104px');
    expect(columnTracks(extra)).toEqual({
      full: '20px minmax(0, 1fr) 48px 74px 118px 92px 104px',
      narrow: '20px minmax(0, 1fr) 74px',
    });
  });

  it('always shows the name', () => {
    expect(shows('name', none)).toBe(true);
    expect(shows('size', none)).toBe(false);
  });

  it('has the extra columns off, until the settings show them', () => {
    expect(shows('dimensions', DEFAULT_PREFERENCES)).toBe(false);
    expect(shows('checksum', DEFAULT_PREFERENCES)).toBe(false);
    expect(shows('dimensions', { ...DEFAULT_PREFERENCES, showDimensions: true })).toBe(true);
    expect(shows('checksum', { ...DEFAULT_PREFERENCES, showChecksum: true })).toBe(true);
  });
});

describe('the Git column on Windows', () => {
  const windows = () =>
    vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue('Mozilla/5.0 (Windows NT 10.0; Win64; x64)');
  const saved = { ...DEFAULT_PREFERENCES, showGit: true };

  afterEach(() => vi.restoreAllMocks());

  it('is not shown, whatever was saved in the settings, and has no track of the grid', () => {
    expect(shows('git', saved)).toBe(true);
    expect(columnTracks(saved).full).toContain('44px');

    windows();

    expect(shows('git', saved)).toBe(false);
    expect(columnTracks(saved).full).not.toContain('44px');
    expect(columnTracks(saved).full).toBe(columnTracks({ ...saved, showGit: false }).full);
    // The other columns are not touched.
    expect(shows('size', saved)).toBe(true);
  });

  it('leaves the header cell and the cell of a row out', () => {
    windows();
    preferences.set({ showGit: true });
    render(ColumnHeader, { view: new PaneTabs(fakeBackend().ipc, 'left').view });
    render(PaneRow, {
      id: 'r-1',
      index: 1,
      entry: entry('a.txt'),
      cursor: false,
      selected: false,
      size: '0 B',
      extra: { dimensions: { text: '' }, checksum: { text: '' }, git: { text: '–' } },
    });

    expect(screen.queryByRole('button', { name: /^Git/ })).toBeNull();
    expect(document.querySelector('.row .gt')).toBeNull();
  });
});

describe('the columns of a pane', () => {
  const headers = () => screen.getAllByRole('button').map((button) => /^\w+/.exec(button.textContent ?? '')?.[0]);
  const row = () => render(PaneRow, { id: 'r-1', index: 1, entry: entry('a.txt', 'file', { size: 5, modified: 0 }), cursor: false, selected: false, size: '5 B' });

  it('shows every column of the header and of a row by default', () => {
    render(ColumnHeader, { view: new PaneTabs(fakeBackend().ipc, 'left').view });
    row();

    expect(headers()).toEqual(['Name', 'Ext', 'Size', 'Modified']);
    for (const cell of ['.nm', '.ex', '.sz', '.dt']) {
      expect(document.querySelector(`.row ${cell}`)).not.toBeNull();
    }
  });

  it('leaves a column out of both the header and the rows when the settings hide it', () => {
    preferences.set({ showExt: false, showModified: false });
    render(ColumnHeader, { view: new PaneTabs(fakeBackend().ipc, 'left').view });
    row();

    expect(headers()).toEqual(['Name', 'Size']);
    expect(document.querySelector('.row .ex')).toBeNull();
    expect(document.querySelector('.row .dt')).toBeNull();
    expect(document.querySelector('.row .sz')).toHaveTextContent('5 B');
    expect(document.querySelector('.row .nm')).toHaveTextContent('a');
  });

  it('adds the Dimensions and Checksum columns to the header and the rows, as buttons like the others', () => {
    preferences.set({ showDimensions: true, showChecksum: true, showGit: true });
    render(ColumnHeader, { view: new PaneTabs(fakeBackend().ipc, 'left').view });
    render(PaneRow, {
      id: 'r-1',
      index: 1,
      entry: entry('a.jpg'),
      cursor: false,
      selected: false,
      size: '0 B',
      extra: {
        dimensions: { text: '640×480', tip: '640 × 480 pixels' },
        checksum: { text: 'abcdef012345', tip: 'abcdef0123456789' },
        git: { text: 'M', tip: 'Modified', tone: 'accent' },
      },
    });

    expect(headers()).toEqual(['Name', 'Ext', 'Size', 'Modified', 'Dimensions', 'Checksum', 'Git']);
    expect(document.querySelector('.row .dm')).toHaveTextContent('640×480');
    expect(document.querySelector('.row .dm')).toHaveAttribute('title', '640 × 480 pixels');
    expect(document.querySelector('.row .ck')).toHaveTextContent('abcdef012345');
    expect(document.querySelector('.row .ck')).toHaveAttribute('title', 'abcdef0123456789');
    expect(document.querySelector('.row .gt')).toHaveTextContent('M');
    expect(document.querySelector('.row .gt')).toHaveAttribute('title', 'Modified');
    expect(document.querySelector('.row .gt')).toHaveClass('accent');
  });

  it('leaves the extra columns out of a brief row and of a tile, whatever the settings say', () => {
    preferences.set({ showDimensions: true, showChecksum: true, showGit: true });
    const extra = { dimensions: { text: '1×1' }, checksum: { text: 'ab' }, git: { text: 'M' } };
    const common = { id: 'r-1', index: 1, entry: entry('a.jpg'), cursor: false, selected: false, size: '0 B', extra };

    render(PaneRow, { ...common, brief: true });
    render(PaneRow, { ...common, tile: true });

    expect(document.querySelector('.row .dm, .row .ck, .row .gt')).toBeNull();
  });

  it('shows the name alone when every column is hidden', () => {
    preferences.set({ showExt: false, showSize: false, showModified: false });
    render(ColumnHeader, { view: new PaneTabs(fakeBackend().ipc, 'left').view });
    row();

    expect(headers()).toEqual(['Name']);
    expect(document.querySelectorAll('.row > span')).toHaveLength(2); // the icon and the name
  });
});

describe('the columns of the plugins', () => {
  const plugins = [
    { column: 'plugin:age', width: 90 },
    { column: 'plugin:words', width: 140 },
  ] as const;

  it('come last in the grid of the detailed layout and have no track in the narrow one', () => {
    expect(columnTracks(DEFAULT_PREFERENCES, plugins)).toEqual({
      full: '20px minmax(0, 1fr) 48px 74px 118px 90px 140px',
      narrow: '20px minmax(0, 1fr) 74px',
    });
    expect(columnTracks({ ...DEFAULT_PREFERENCES, showExt: false }, plugins).full).toBe('20px minmax(0, 1fr) 74px 118px 90px 140px');
    expect(columnTracks(DEFAULT_PREFERENCES)).toEqual(columnTracks(DEFAULT_PREFERENCES, []));
  });

  it('are shown while their plugin is turned on, and by no setting', () => {
    expect(shows('plugin:age', DEFAULT_PREFERENCES, plugins)).toBe(true);
    expect(shows('plugin:other', DEFAULT_PREFERENCES, plugins)).toBe(false);
    expect(shows('plugin:age', DEFAULT_PREFERENCES)).toBe(false);
    expect(shows('plugin:age', none, plugins)).toBe(true);
  });
});
