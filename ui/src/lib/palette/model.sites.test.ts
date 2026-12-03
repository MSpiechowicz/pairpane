import { describe, expect, it } from 'vitest';

import type { SavedSite } from '$lib/ipc/bindings/SavedSite';

import { saved } from '../../../tests/saved';
import { Palette } from './model.svelte';

const palette = (sites: SavedSite[]) => new Palette({ folders: () => ['/srv/data'], names: () => ['notes.txt'], sites: () => sites, devices: () => [] });

describe('the saved connections in the palette', () => {
  it('are not offered while nothing is typed', () => {
    const shown = palette([saved('Work')]);
    shown.show();

    expect(shown.items.some((item) => item.kind === 'site')).toBe(false);
  });

  it('are offered as “Connect to <name>” when what is typed matches their name', () => {
    const work = saved('Work server');
    const shown = palette([work, saved('Home')]);
    shown.show();

    shown.type('work');

    expect(shown.items.filter((item) => item.kind === 'site')).toEqual([{ kind: 'site', site: work, label: 'Connect to Work server' }]);
  });

  it('are taken as they are listed, for the page to connect to', () => {
    const work = saved('Work');
    const shown = palette([work]);
    shown.show();
    shown.type('connect to work');

    const item = shown.items.find((candidate) => candidate.kind === 'site');
    expect(item).toBeDefined();
    shown.cursor = shown.items.indexOf(item!);

    expect(shown.take()).toMatchObject({ kind: 'site', site: work });
    expect(shown.shown).toBe(false);
  });

  it('follow what the source lists now', () => {
    const sites: SavedSite[] = [];
    const shown = palette(sites);
    shown.show();
    shown.type('work');
    expect(shown.items.some((item) => item.kind === 'site')).toBe(false);

    sites.push(saved('Work'));
    shown.type('worK');

    expect(shown.items.some((item) => item.kind === 'site')).toBe(true);
  });
});
