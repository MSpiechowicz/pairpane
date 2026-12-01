import { describe, expect, it } from 'vitest';

import { saved } from '../../../tests/saved';
import { describe as describeSite, fingerprintText, formOf, MOST_NAME, targetOf, toSavedInput } from './savedForm';

const KEEP = { keepPassword: true, acceptPlain: false, keepCertificate: false };
const FORM = { name: ' Work ', host: ' work.example ', user: ' ann ', port: ' 2222 ', keyFile: '', path: ' /srv/data ', protocol: 'sftp' as const };

describe('toSavedInput', () => {
  it('trims the fields; what is left empty is the configuration’s, or the home folder', () => {
    expect(toSavedInput(FORM, null, KEEP)).toEqual({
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
    expect(toSavedInput({ ...FORM, user: '', port: '', path: ' ' }, 'a'.repeat(32), { ...KEEP, keepPassword: false })).toMatchObject({
      id: 'a'.repeat(32),
      port: null,
      user: null,
      path: null,
      keepPassword: false,
    });
  });

  it('gives the words of the host and the port that a plain connect gives', () => {
    expect(toSavedInput({ ...FORM, host: ' ' }, null, KEEP)).toBe('Enter the host to connect to.');
    expect(toSavedInput({ ...FORM, port: 'ssh' }, null, KEEP)).toBe('The port is a number from 1 to 65535.');
  });

  it.each([
    [{ name: '  ' }, 'Enter a name for the connection.'],
    [{ name: 'x'.repeat(MOST_NAME + 1) }, 'The name is longer than 100 characters.'],
    [{ name: 'bad‮name' }, 'The name has characters that cannot be shown.'],
    [{ name: 'bad\nname' }, 'The name has characters that cannot be shown.'],
    [{ keyFile: '/home/ann/key\u0000' }, 'The key file path is not valid.'],
    [{ path: 'srv/data' }, 'The start folder must be an absolute path on the server.'],
  ])('refuses %j: %s', (change, text) => {
    expect(toSavedInput({ ...FORM, ...change }, null, KEEP)).toBe(text);
  });

  it('keeps an FTPS connection as it is: the user is required, there is no key file, and the choices that are for FTP stay off', () => {
    const form = { ...FORM, protocol: 'ftps' as const, keyFile: '/home/ann/key' };

    expect(toSavedInput(form, null, { keepPassword: true, acceptPlain: true, keepCertificate: true })).toEqual({
      id: null,
      name: 'Work',
      host: 'work.example',
      port: 2222,
      user: 'ann',
      keyFile: null,
      path: '/srv/data',
      keepPassword: true,
      protocol: 'ftps',
      acceptPlain: false,
      keepCertificate: true,
    });
    expect(toSavedInput({ ...form, user: ' ' }, null, KEEP)).toBe('Enter the user name; anonymous for a public server.');
  });

  it('keeps a plain FTP connection with the acceptance, without a key file or a certificate to keep', () => {
    const form = { ...FORM, protocol: 'ftp' as const, keyFile: '/home/ann/key' };

    expect(toSavedInput(form, 'b'.repeat(32), { keepPassword: false, acceptPlain: true, keepCertificate: true })).toEqual({
      id: 'b'.repeat(32),
      name: 'Work',
      host: 'work.example',
      port: 2222,
      user: 'ann',
      keyFile: null,
      path: '/srv/data',
      keepPassword: false,
      protocol: 'ftp',
      acceptPlain: true,
      keepCertificate: false,
    });
    expect(toSavedInput(form, null, KEEP)).toMatchObject({ acceptPlain: false });
  });

  it.each(['ftps', 'ftp'] as const)('checks the name and the folder of a %s connection as it does an SFTP one', (protocol) => {
    expect(toSavedInput({ ...FORM, protocol, name: ' ' }, null, KEEP)).toBe('Enter a name for the connection.');
    expect(toSavedInput({ ...FORM, protocol, path: 'srv' }, null, KEEP)).toBe('The start folder must be an absolute path on the server.');
    expect(toSavedInput({ ...FORM, protocol, host: '' }, null, KEEP)).toBe('Enter the host to connect to.');
  });

  it('counts a name in characters, not in the units a string is made of', () => {
    expect(toSavedInput({ ...FORM, name: '😀'.repeat(MOST_NAME) }, null, KEEP)).toMatchObject({ name: '😀'.repeat(MOST_NAME) });
    expect(toSavedInput({ ...FORM, name: '😀'.repeat(MOST_NAME + 1) }, null, KEEP)).toBe('The name is longer than 100 characters.');
  });
});

describe('the fingerprint of a certificate', () => {
  it('is read as uppercase pairs joined by colons', () => {
    expect(fingerprintText('00ff1aab')).toBe('00:FF:1A:AB');
    expect(fingerprintText('ab'.repeat(32))).toBe(Array.from({ length: 32 }, () => 'AB').join(':'));
    expect(fingerprintText('')).toBe('');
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

  it('has the protocol the connection speaks, in the fields and in where it is connected to', () => {
    const ftps = saved('Files', { protocol: 'ftps', keyFile: null, port: null });
    const ftp = saved('Plain', { protocol: 'ftp', keyFile: null, plainAccepted: true });

    expect(formOf(ftps)).toMatchObject({ protocol: 'ftps', port: '', keyFile: '' });
    expect(formOf(ftp).protocol).toBe('ftp');
    expect(targetOf(ftps)).toEqual({ host: 'files.example', port: null, user: 'ann', keyFile: null, protocol: 'ftps' });
    expect(targetOf(ftp)).toMatchObject({ protocol: 'ftp', keyFile: null });
  });

  it('is connected to as its host, port, user and key say', () => {
    expect(targetOf(saved('Work', { keyFile: '/k' }))).toEqual({ host: 'work.example', port: 2222, user: 'ann', keyFile: '/k', protocol: 'sftp' });
  });

  it('is described as user@host:port as far as it says them', () => {
    expect(describeSite(saved('Work'))).toBe('ann@work.example:2222');
    expect(describeSite(saved('Work', { user: null, port: null }))).toBe('work.example');
  });

  it('is described with ftps:// or ftp:// in front when it is not an SFTP connection', () => {
    expect(describeSite(saved('Files', { protocol: 'ftps' }))).toBe('ftps://ann@files.example:2222');
    expect(describeSite(saved('Plain', { protocol: 'ftp', user: null, port: null }))).toBe('ftp://plain.example');
  });
});
