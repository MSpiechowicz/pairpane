import { describe, expect, it } from 'vitest';

import { saved } from '../../../tests/saved';
import { describe as describeSite, formOf, MOST_NAME, targetOf, toSavedInput } from './savedForm';

const FORM = { name: ' Work ', host: ' work.example ', user: ' ann ', port: ' 2222 ', keyFile: '', path: ' /srv/data ', protocol: 'sftp' as const };

describe('toSavedInput', () => {
  it('trims the fields; what is left empty is the configuration’s, or the home folder', () => {
    expect(toSavedInput(FORM, null, true)).toEqual({
      id: null,
      name: 'Work',
      host: 'work.example',
      port: 2222,
      user: 'ann',
      keyFile: null,
      path: '/srv/data',
      keepPassword: true,
      protocol: 'sftp',
      acceptPlain: false,
      keepCertificate: false,
    });
    expect(toSavedInput({ ...FORM, user: '', port: '', path: ' ' }, 'a'.repeat(32), false)).toMatchObject({
      id: 'a'.repeat(32),
      port: null,
      user: null,
      path: null,
      keepPassword: false,
    });
  });

  it('gives the words of the host and the port that a plain connect gives', () => {
    expect(toSavedInput({ ...FORM, host: ' ' }, null, true)).toBe('Enter the host to connect to.');
    expect(toSavedInput({ ...FORM, port: 'ssh' }, null, true)).toBe('The port is a number from 1 to 65535.');
  });

  it.each([
    [{ name: '  ' }, 'Enter a name for the connection.'],
    [{ name: 'x'.repeat(MOST_NAME + 1) }, 'The name is longer than 100 characters.'],
    [{ name: 'bad‮name' }, 'The name has characters that cannot be shown.'],
    [{ name: 'bad\nname' }, 'The name has characters that cannot be shown.'],
    [{ keyFile: '/home/ann/key\u0000' }, 'The key file path is not valid.'],
    [{ path: 'srv/data' }, 'The start folder must be an absolute path on the server.'],
  ])('refuses %j: %s', (change, text) => {
    expect(toSavedInput({ ...FORM, ...change }, null, true)).toBe(text);
  });

  it.each(['ftps', 'ftp'] as const)('refuses to keep a %s connection, before anything else is checked', (protocol) => {
    expect(toSavedInput({ ...FORM, protocol }, null, true)).toBe('FTP connections cannot be saved yet.');
    expect(toSavedInput({ ...FORM, protocol, host: '', name: '' }, null, true)).toBe('FTP connections cannot be saved yet.');
  });

  it('counts a name in characters, not in the units a string is made of', () => {
    expect(toSavedInput({ ...FORM, name: '😀'.repeat(MOST_NAME) }, null, true)).toMatchObject({ name: '😀'.repeat(MOST_NAME) });
    expect(toSavedInput({ ...FORM, name: '😀'.repeat(MOST_NAME + 1) }, null, true)).toBe('The name is longer than 100 characters.');
  });
});

describe('a saved connection in the form', () => {
  it('fills the fields, empty for what it leaves to the configuration', () => {
    expect(formOf(saved('Work', { user: null, port: null, path: '/srv', keyFile: '/k' }))).toEqual({
      name: 'Work',
      host: 'work.example',
      user: '',
      port: '',
      keyFile: '/k',
      path: '/srv',
      protocol: 'sftp',
    });
  });

  it('is connected to as its host, port, user and key say', () => {
    expect(targetOf(saved('Work', { keyFile: '/k' }))).toEqual({ host: 'work.example', port: 2222, user: 'ann', keyFile: '/k', protocol: 'sftp' });
  });

  it('is described as user@host:port as far as it says them', () => {
    expect(describeSite(saved('Work'))).toBe('ann@work.example:2222');
    expect(describeSite(saved('Work', { user: null, port: null }))).toBe('work.example');
  });
});
