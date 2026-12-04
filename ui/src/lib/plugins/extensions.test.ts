import { describe, expect, it } from 'vitest';

import { matchLength, pickViewer } from './extensions';

describe('matchLength', () => {
  it.each([
    ['photo.png', ['png'], 3],
    ['PHOTO.PNG', ['png'], 3],
    ['Ünï.PnG', ['png'], 3],
    ['a.tar.gz', ['gz'], 2],
    ['a.tar.gz', ['tar.gz'], 6],
    ['a.tar.gz', ['gz', 'tar.gz'], 6],
    ['a.tar.gz', ['tar.gz', 'gz'], 6],
    ['..png', ['png'], 3],
    ['a..png', ['png'], 3],
  ])('%s with %j matches %d characters', (name, extensions, length) => {
    expect(matchLength(name, extensions)).toBe(length);
  });

  it.each([
    ['.png', ['png']],
    ['png', ['png']],
    ['apng', ['png']],
    ['a.png.txt', ['png']],
    ['a.png', ['']],
    ['a.png', []],
    ['a.', ['']],
    ['tar.gz', ['tar.gz']],
    ['x.png', ['.png']],
  ])('%s with %j matches nothing', (name, extensions) => {
    expect(matchLength(name, extensions)).toBe(0);
  });
});

describe('pickViewer', () => {
  const viewer = (id: string, ...extensions: string[]) => ({ id, extensions });

  it('is none when no viewer is for the name', () => {
    expect(pickViewer([viewer('a', 'png')], 'a.txt')).toBeUndefined();
    expect(pickViewer([], 'a.png')).toBeUndefined();
  });

  it('takes the viewer with the longest matching extension, whatever the order', () => {
    const short = viewer('a', 'gz');
    const long = viewer('z', 'tar.gz');

    expect(pickViewer([short, long], 'x.tar.gz')).toBe(long);
    expect(pickViewer([long, short], 'x.tar.gz')).toBe(long);
    expect(pickViewer([short, long], 'x.gz')).toBe(short);
  });

  it('takes the lowest id of equal matches, whatever the order', () => {
    const first = viewer('alpha', 'png');
    const second = viewer('beta', 'png', 'jpg');

    expect(pickViewer([second, first], 'a.png')).toBe(first);
    expect(pickViewer([first, second], 'a.png')).toBe(first);
    expect(pickViewer([viewer('B', 'png'), viewer('a', 'png')], 'x.png')?.id).toBe('B'); // ASCII order: capitals first
  });
});
