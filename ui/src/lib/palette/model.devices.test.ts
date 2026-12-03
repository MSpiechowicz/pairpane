import { describe, expect, it } from 'vitest';

import type { PairedDevice } from '$lib/ipc/bindings/PairedDevice';

import { ONE, paired, TWO } from '../../../tests/devices';
import { Palette } from './model.svelte';

const LAPTOP = paired(ONE, 'Laptop');
const PHONE = paired(TWO, 'Phone');

const palette = (devices: PairedDevice[]) => new Palette({ folders: () => ['/srv/data'], names: () => ['notes.txt'], sites: () => [], devices: () => devices });

const sending = (shown: Palette) => shown.items.filter((item) => item.kind === 'device');

describe('the paired devices in the palette', () => {
  it('are not offered while nothing is typed, but the command that asks which one is', () => {
    const shown = palette([LAPTOP]);
    shown.show();

    expect(sending(shown)).toEqual([]);
    expect(shown.items).toContainEqual(expect.objectContaining({ kind: 'command', id: 'sendClipboard', label: 'Send clipboard to a device…', keys: 'Ctrl+Shift+Y' }));
  });

  it('are offered as “Send clipboard to <name>” when what is typed matches', () => {
    const shown = palette([LAPTOP, PHONE]);
    shown.show();

    shown.type('send');

    expect(sending(shown)).toHaveLength(2);
    expect(sending(shown)).toContainEqual({ kind: 'device', device: LAPTOP, label: 'Send clipboard to Laptop' });
    expect(sending(shown)).toContainEqual({ kind: 'device', device: PHONE, label: 'Send clipboard to Phone' });
    expect(shown.items.some((item) => item.kind === 'command' && item.id === 'sendClipboard')).toBe(true);
  });

  it('are the only rows, all of them while nothing is typed, when the palette is opened for them', () => {
    const shown = palette([LAPTOP, PHONE]);

    shown.show('device');
    expect(shown.items.map((item) => item.label)).toEqual(['Send clipboard to Laptop', 'Send clipboard to Phone']);

    shown.type('pho');
    expect(shown.items.map((item) => item.label)).toEqual(['Send clipboard to Phone']);

    shown.type('copy');
    expect(shown.items.some((item) => item.kind !== 'device')).toBe(false);
  });

  it('are offered with everything else again the next time the palette opens', () => {
    const shown = palette([LAPTOP]);
    shown.show('device');
    shown.close();

    shown.show();

    expect(shown.items.some((item) => item.kind === 'command')).toBe(true);
  });

  it('follow what the source lists now', () => {
    const devices: PairedDevice[] = [];
    const shown = palette(devices);
    shown.show('device');
    expect(shown.items).toEqual([]);

    devices.push(LAPTOP);
    shown.type('lap');

    expect(sending(shown)).toHaveLength(1);
  });
});
