import { describe, expect, it } from 'vitest';

import { PaneView } from '$lib/panes/view.svelte';

import { archiveStart, deliver, deliverRemote, entry, fakeBackend } from '../../../tests/panes';
import {
  CANT_ADD_NOTICE,
  chosen,
  EXTRACT_INTO_ARCHIVE_NOTICE,
  INTO_ARCHIVE_NOTICE,
  isFirstPart,
  READ_ONLY_NOTICE,
  refusal,
  requestFor,
  stemLength,
  targets,
} from './targets';

/** A pane that has listed `path` (rows: `..`, docs, a.txt, b.md, c.txt). */
async function shown(path = '/work') {
  const backend = fakeBackend();
  const view = new PaneView(backend.ipc, 'left');
  await deliver(backend, () => view.listing.open(path), path, [
    entry('docs', 'dir'),
    entry('a.txt', 'file'),
    entry('b.md', 'file'),
    entry('c.txt', 'file'),
  ]);
  return view;
}

describe('targets', () => {
  it('is the selection, in the folder`s order, even when the cursor is elsewhere', async () => {
    const view = await shown();
    view.setCursor(2);
    view.pick(4, 'toggle'); // c.txt (the cursor moves to it)
    view.pick(2, 'toggle'); // a.txt

    expect(targets(view)).toEqual(['a.txt', 'c.txt']);
  });

  it('leaves out the selected entries the quick filter hides', async () => {
    const view = await shown();
    view.selectAll();
    view.setFilter('a.');

    expect(targets(view)).toEqual(['a.txt']);

    view.setFilter('.txt');
    expect(targets(view)).toEqual(['a.txt', 'c.txt']);

    view.setFilter('');
    expect(targets(view)).toEqual(['docs', 'a.txt', 'b.md', 'c.txt']);
  });

  it('is the entry under the cursor when every selected entry is hidden', async () => {
    const view = await shown();
    view.pick(3, 'toggle'); // b.md
    view.setFilter('c.');

    expect(view.cursor).toBe(1);
    expect(targets(view)).toEqual(['c.txt']);
  });

  it('is the entry under the cursor when nothing is selected', async () => {
    const view = await shown();
    view.setCursor(3);

    expect(targets(view)).toEqual(['b.md']);
  });

  it('never counts the `..` row', async () => {
    const view = await shown();

    expect(view.isUp(view.cursor)).toBe(true);
    expect(targets(view)).toEqual([]);
  });

  it('is empty in a folder with no entries', async () => {
    const backend = fakeBackend();
    const view = new PaneView(backend.ipc, 'left');
    await deliver(backend, () => view.listing.open('/'), '/', []);

    expect(targets(view)).toEqual([]);
  });
});

describe('chosen', () => {
  it('is the entries targets names, in the folder`s order', async () => {
    const view = await shown();
    view.pick(4, 'toggle');
    view.pick(2, 'toggle');

    expect(chosen(view).map((item) => item.name)).toEqual(['a.txt', 'c.txt']);
    expect(chosen(view)[0]).toMatchObject({ name: 'a.txt', kind: 'file' });
  });

  it('is the entry under the cursor when nothing is selected, and nothing on `..`', async () => {
    const view = await shown();
    expect(chosen(view)).toEqual([]);

    view.setCursor(1);
    expect(chosen(view).map((item) => item.name)).toEqual(['docs']);
  });
});

describe('isFirstPart', () => {
  it('is a name that ends in .001', () => {
    expect(isFirstPart('movie.mkv.001')).toBe(true);
    expect(isFirstPart('a.001')).toBe(true);
    expect(isFirstPart('movie.mkv.002')).toBe(false);
    expect(isFirstPart('movie.mkv.0010')).toBe(false);
    expect(isFirstPart('001')).toBe(false);
  });
});

describe('requestFor', () => {
  it('combines the first part under the cursor into the other pane`s folder', async () => {
    const backend = fakeBackend();
    const source = new PaneView(backend.ipc, 'left');
    await deliver(backend, () => source.listing.open('/work'), '/work', [
      entry('movie.mkv.001', 'file'),
      entry('movie.mkv.002', 'file'),
      entry('old.001', 'dir'),
    ]);
    const other = await shown('/restore');

    source.setCursor(1);
    expect(requestFor('combine', source, other)).toEqual({
      kind: 'combine',
      from: '/work',
      name: 'movie.mkv.001',
      to: '/restore',
    });

    source.setCursor(2);
    expect(requestFor('combine', source, other)).toBeUndefined();
    source.setCursor(3); // a folder
    expect(requestFor('combine', source, other)).toBeUndefined();
    source.setCursor(0);
    expect(requestFor('combine', source, other)).toBeUndefined();
  });

  it('offers the other pane`s folder as the target of a copy or move', async () => {
    const source = await shown('/work');
    const other = await shown('/backup');
    source.setCursor(2);

    expect(requestFor('copy', source, other)).toEqual({ kind: 'copy', from: '/work', names: ['a.txt'], to: '/backup' });
    expect(requestFor('move', source, other)).toMatchObject({ kind: 'move' });
  });

  it('asks about the items on screen only, so the dialog count matches the selection shown', async () => {
    const source = await shown('/work');
    const other = await shown('/backup');
    source.selectAll();
    source.setFilter('a.');

    expect(requestFor('move', source, other)).toMatchObject({ names: ['a.txt'] });
  });

  it('is nothing when there is nothing to act on', async () => {
    const source = await shown();
    const other = await shown('/backup');

    expect(requestFor('copy', source, other)).toBeUndefined();
    expect(requestFor('rename', source, other)).toBeUndefined();
  });

  it('is nothing when the pane has not listed a folder', () => {
    const view = new PaneView(fakeBackend().ipc, 'left');

    expect(requestFor('copy', view, view)).toBeUndefined();
  });

  it('renames the entry under the cursor, whatever is selected', async () => {
    const source = await shown('/work');
    source.pick(3, 'toggle'); // b.md is selected and under the cursor
    source.pick(1, 'cursor');

    expect(requestFor('rename', source, source)).toEqual({ kind: 'rename', path: '/work', name: 'docs', dir: true });
  });

  it('makes a folder or a file in the pane`s own folder, even with nothing under the cursor', async () => {
    const source = await shown('/work'); // the cursor is on `..`
    const other = await shown('/backup');

    expect(requestFor('mkdir', source, other)).toEqual({ kind: 'mkdir', path: '/work' });
    expect(requestFor('mkfile', source, other)).toEqual({ kind: 'mkfile', path: '/work' });
    expect(requestFor('mkdir', new PaneView(fakeBackend().ipc, 'left'), other)).toBeUndefined();
  });

  it('links the entry under the cursor, whatever is selected, from the other pane`s folder', async () => {
    const source = await shown('/work');
    const other = await shown('/backup');
    source.pick(3, 'toggle');
    source.pick(2, 'cursor');

    expect(requestFor('symlink', source, other)).toEqual({
      kind: 'symlink',
      path: '/work',
      name: 'a.txt',
      dir: false,
      to: '/backup',
    });
    expect(requestFor('hardlink', source, other)).toMatchObject({ kind: 'hardlink', name: 'a.txt' });
  });

  it('links nothing from the `..` row, or into a pane that has not listed a folder', async () => {
    const source = await shown('/work');
    const empty = new PaneView(fakeBackend().ipc, 'right');

    expect(requestFor('symlink', source, source)).toBeUndefined();
    source.setCursor(2);
    expect(requestFor('symlink', source, empty)).toBeUndefined();
  });
});

/** A pane in the folder `dir` of the archive `/work/a.zip`, or of `archive` (rows: `..`, docs, readme, notes). */
async function insideZip(archive = '/work/a.zip', dir = '') {
  const backend = fakeBackend();
  const view = new PaneView(backend.ipc, 'left');
  const spot = { archive, dir };
  await view.listing.openArchive(spot);
  const entries = [entry('docs', 'dir'), entry('readme', 'file'), entry('notes', 'file')];
  backend.last().emit(archiveStart('/work', 3, spot));
  backend.last().emit({ kind: 'batch', offset: 0, entries });
  backend.last().emit({ kind: 'done', dirs: 1, files: 2, bytes: 0, free: null });
  return view;
}

/** A pane that has listed `/work` with archives and other files (rows: `..`, a.zip, b.txt, c.TAR.GZ, d). */
async function withArchives() {
  const backend = fakeBackend();
  const view = new PaneView(backend.ipc, 'left');
  await deliver(backend, () => view.listing.open('/work'), '/work', [
    entry('a.zip'),
    entry('b.txt'),
    entry('c.TAR.GZ'),
    entry('d', 'dir', {}),
  ]);
  return view;
}

describe('requestFor extract', () => {
  it('in an archive pane, copy and extract are the selection (or the cursor entry) of the folder shown, to the other pane', async () => {
    const source = await insideZip();
    const other = await shown('/out');
    const spot = { archive: '/work/a.zip', dir: '' };
    source.pick(3, 'toggle');
    source.pick(1, 'toggle');

    expect(requestFor('extract', source, other)).toEqual({ kind: 'extract', archives: [spot], names: ['docs', 'notes'], to: '/out' });
    expect(requestFor('copy', source, other)).toEqual(requestFor('extract', source, other));
  });

  it('in an archive pane, nothing is asked for on the `..` row', async () => {
    const source = await insideZip();

    expect(requestFor('extract', source, await shown('/out'))).toBeUndefined();
  });

  it('in a folder, the archives that are selected (or under the cursor) are extracted whole, other files left out', async () => {
    const source = await withArchives();
    const other = await shown('/out');
    source.selectAll();

    expect(requestFor('extract', source, other)).toEqual({
      kind: 'extract',
      archives: [
        { archive: '/work/a.zip', dir: '' },
        { archive: '/work/c.TAR.GZ', dir: '' },
      ],
      names: [],
      to: '/out',
    });
  });

  it('in a folder, a selection without an archive asks for nothing', async () => {
    const source = await withArchives();
    source.setCursor(2); // b.txt

    expect(requestFor('extract', source, await shown('/out'))).toBeUndefined();
    source.setCursor(4); // d, a folder
    expect(requestFor('extract', source, await shown('/out'))).toBeUndefined();
  });
});

describe('requestFor add', () => {
  it('copying into a pane that shows an archive adds the selection to the folder shown in it', async () => {
    const source = await shown('/work');
    const other = await insideZip('/backup/a.tar.zst', 'docs/img');
    source.pick(2, 'toggle');
    source.pick(4, 'toggle');

    expect(requestFor('copy', source, other)).toEqual({
      kind: 'add',
      archive: '/backup/a.tar.zst',
      dir: 'docs/img',
      from: '/work',
      names: ['a.txt', 'c.txt'],
    });
  });

  it('is nothing with nothing to add', async () => {
    expect(requestFor('copy', await shown('/work'), await insideZip())).toBeUndefined();
  });
});

describe('requestFor a drop on a folder row', () => {
  it('copy and move go into that folder of the other pane; without one, into its own folder as before', async () => {
    const source = await shown('/work');
    source.setCursor(2); // a.txt
    const other = await shown('/backup');

    expect(requestFor('copy', source, other, 'docs')).toEqual({ kind: 'copy', from: '/work', names: ['a.txt'], to: '/backup/docs' });
    expect(requestFor('move', source, other, 'docs')).toEqual({ kind: 'move', from: '/work', names: ['a.txt'], to: '/backup/docs' });
    expect(requestFor('copy', source, other)).toEqual({ kind: 'copy', from: '/work', names: ['a.txt'], to: '/backup' });
  });

  it('into a folder of the archive a pane shows, the add goes into that folder of the archive', async () => {
    const source = await shown('/work');
    source.setCursor(2); // a.txt
    const other = await insideZip('/backup/a.tar.zst', 'docs/img');

    expect(requestFor('copy', source, other, 'docs')).toMatchObject({ kind: 'add', archive: '/backup/a.tar.zst', dir: 'docs/img/docs' });
  });

  it('into a folder of a server pane, the transfer goes into that folder on the server', async () => {
    const source = await shown('/work');
    source.setCursor(2); // a.txt
    const backend = fakeBackend();
    const other = new PaneView(backend.ipc, 'right');
    await deliverRemote(backend, other.listing, '/home/ann', [entry('docs', 'dir')], 3, 'ann@work');

    expect(requestFor('copy', source, other, 'docs')).toMatchObject({
      kind: 'remote',
      move: false,
      to: { kind: 'remote', site: 3, dir: '/home/ann/docs' },
      shown: 'ann@work: /home/ann/docs',
    });
    expect(requestFor('copy', source, other)).toMatchObject({ to: { kind: 'remote', site: 3, dir: '/home/ann' } });
  });
});

describe('refusal', () => {
  it('refuses everything but copy and extract in an archive pane, as read-only', async () => {
    const archive = await insideZip();
    const folder = await shown('/out');

    expect(refusal('move', archive, folder)).toBe(READ_ONLY_NOTICE);
    expect(refusal('trash', archive, folder)).toBe(READ_ONLY_NOTICE);
    expect(refusal('properties', archive, folder)).toBe(READ_ONLY_NOTICE);
    expect(refusal('copy', archive, folder)).toBeUndefined();
    expect(refusal('extract', archive, folder)).toBeUndefined();
  });

  it('refuses what writes into the other pane but copying, and extracting, when that one is an archive', async () => {
    const archive = await insideZip();
    const folder = await shown('/out');

    for (const action of ['move', 'symlink', 'hardlink', 'split', 'combine'] as const) {
      expect(refusal(action, folder, archive)).toBe(INTO_ARCHIVE_NOTICE);
    }

    expect(refusal('extract', folder, archive)).toBe(EXTRACT_INTO_ARCHIVE_NOTICE);
    expect(refusal('trash', folder, archive)).toBeUndefined();
    expect(refusal('newFolder', folder, archive)).toBeUndefined();
    expect(refusal('pack', folder, archive)).toBeUndefined();
  });

  it.each([
    '/work/a.zip',
    '/work/a.JAR',
    '/work/a.tar',
    '/work/a.tar.gz',
    '/work/a.tgz',
    '/work/a.tar.xz',
    '/work/a.txz',
    '/work/a.tar.zst',
    '/work/a.tzst',
    '/work/a.tar.bz2',
    '/work/a.tbz2',
    '/work/a.tbz',
    '/work/a.7z',
  ])('lets copying from a folder into %s through', async (path) => {
    expect(refusal('copy', await shown('/out'), await insideZip(path))).toBeUndefined();
  });

  it.each(['/work/a.rar', '/work/notes.gz'])('refuses copying into %s as an archive that cannot be written', async (path) => {
    expect(refusal('copy', await shown('/out'), await insideZip(path))).toBe(CANT_ADD_NOTICE);
  });

  it('refuses copying out of an archive into another one: that would extract into it', async () => {
    expect(refusal('copy', await insideZip(), await insideZip('/other/b.7z'))).toBe(EXTRACT_INTO_ARCHIVE_NOTICE);
  });
});

describe('stemLength', () => {
  it('leaves the extension out, but not for a folder, a dot file or a trailing dot', () => {
    expect(stemLength('report.final.pdf', false)).toBe('report.final'.length);
    expect(stemLength('notes', false)).toBe(5);
    expect(stemLength('.bashrc', false)).toBe(7);
    expect(stemLength('trailing.', false)).toBe(9);
    expect(stemLength('v1.2', true)).toBe(4);
  });
});
