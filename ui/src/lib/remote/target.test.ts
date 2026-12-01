import { describe, expect, it } from 'vitest';

import { defaultPort, toTarget } from './target';

const form = (extra: Partial<Parameters<typeof toTarget>[0]> = {}) => ({ host: 'files.example.com', user: '', port: '', keyFile: '', protocol: 'sftp' as const, ...extra });

describe('toTarget', () => {
  it('sends only the host when the other fields are empty: the configuration decides the rest', () => {
    expect(toTarget(form())).toEqual({ host: 'files.example.com', port: null, user: null, keyFile: null, protocol: 'sftp' });
  });

  it('trims what was typed and reads the port as a number', () => {
    expect(toTarget(form({ host: ' work ', user: ' ann ', port: ' 2222 ', keyFile: ' ~/.ssh/work ' }))).toEqual({
      host: 'work',
      port: 2222,
      user: 'ann',
      keyFile: '~/.ssh/work',
      protocol: 'sftp',
    });
  });

  it.each(['', '   '])('asks for a host (%j)', (host) => {
    expect(toTarget(form({ host }))).toBe('Enter the host to connect to.');
  });

  it.each(['0', '65536', '22a', '-1', '2.5', '1e3'])('refuses the port %j', (port) => {
    expect(toTarget(form({ port }))).toBe('The port is a number from 1 to 65535.');
  });

  it('takes the ends of the range', () => {
    expect(toTarget(form({ port: '1' }))).toMatchObject({ port: 1 });
    expect(toTarget(form({ port: '65535' }))).toMatchObject({ port: 65535 });
  });

  it('does not ask for a user of an SFTP server: the configuration has one', () => {
    expect(toTarget(form({ protocol: 'sftp', user: '' }))).toMatchObject({ user: null, protocol: 'sftp' });
  });
});

describe('toTarget for an FTP server', () => {
  it.each(['ftps', 'ftp'] as const)('sends the protocol %s, the user, and never a key file', (protocol) => {
    expect(toTarget(form({ protocol, user: ' anonymous ', port: ' 2121 ', keyFile: '~/.ssh/work' }))).toEqual({
      host: 'files.example.com',
      port: 2121,
      user: 'anonymous',
      keyFile: null,
      protocol,
    });
  });

  it.each(['ftps', 'ftp'] as const)('asks for the user with %s', (protocol) => {
    for (const user of ['', '   ']) {
      expect(toTarget(form({ protocol, user }))).toBe('Enter the user name; anonymous for a public server.');
    }
  });

  it.each(['ftps', 'ftp'] as const)('leaves an empty port to the server side default with %s, and keeps the port range', (protocol) => {
    expect(toTarget(form({ protocol, user: 'ann' }))).toMatchObject({ port: null });
    expect(toTarget(form({ protocol, user: 'ann', port: '0' }))).toBe('The port is a number from 1 to 65535.');
  });

  it('asks for the host before the user', () => {
    expect(toTarget(form({ protocol: 'ftp', host: ' ' }))).toBe('Enter the host to connect to.');
  });
});

describe('defaultPort', () => {
  it('is 22 for SFTP and 21 for the FTP kinds', () => {
    expect([defaultPort('sftp'), defaultPort('ftps'), defaultPort('ftp')]).toEqual([22, 21, 21]);
  });
});
