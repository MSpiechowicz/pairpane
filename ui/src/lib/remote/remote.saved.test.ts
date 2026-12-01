import { describe, expect, it, vi } from 'vitest';

import type { ConnectOutcome } from '$lib/ipc/bindings/ConnectOutcome';
import type { ConnectTarget } from '$lib/ipc/bindings/ConnectTarget';
import type { SavedConnectOutcome } from '$lib/ipc/bindings/SavedConnectOutcome';
import type { SavedSite } from '$lib/ipc/bindings/SavedSite';
import { PaneTabs } from '$lib/panes/tabs.svelte';

import { arrive, entry, fakeBackend, remoteStart } from '../../../tests/panes';
import { saved } from '../../../tests/saved';
import { START_FOLDER_FAILED } from './open.svelte';
import { Remote } from './remote.svelte';

const CONNECTED: ConnectOutcome = { kind: 'connected', site: 5, label: 'ann@work.example', home: '/home/ann' };
const ASK: ConnectOutcome = { kind: 'secretNeeded', reason: null, secret: 'password', wrong: false, other: null };
const REFUSED: ConnectOutcome = { ...ASK, wrong: true };

/** The answer of the app for `outcome`; the connection is as it was unless `site` says otherwise. */
const answer = (outcome: ConnectOutcome, site: SavedSite | null, note: string | null = null): SavedConnectOutcome => ({ outcome, site, note });

/** Two panes (the right one active, in `/work`) and a controller whose app answers `answers`, one per try, for the keychain `keychain`. */
async function world(answers: (SavedConnectOutcome | Error)[], keychain = true, listed: SavedSite[] = []) {
  const queue = [...answers];
  const backend = fakeBackend({
    sites_list: () => ({ sites: listed, problem: null, keychain }),
    remote_connect: () => CONNECTED,
    remote_connect_saved: () => {
      const next = queue.shift();
      return next instanceof Error ? Promise.reject({ code: 'forbidden', message: next.message }) : next;
    },
  });
  const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
  await panes.right.view.listing.open('/work');
  arrive(backend.last(), '/work', [entry('a.txt')]);
  const say = vi.fn();
  const remote = new Remote(backend.ipc, panes, () => 'right', say);
  const sent = (name = 'remote_connect_saved') => backend.invoke.mock.calls.filter(([command]) => command === name).map(([, args]) => args);
  /** Lists what the last `remote_open` asked for. */
  const list = (dir: string) => {
    const channel = backend.last();
    channel.emit(remoteStart(5, 'ann@work.example', dir, 0));
    channel.emit({ kind: 'done', dirs: 0, files: 0, bytes: 0, free: null });
  };

  return { backend, panes, remote, say, sent, list };
}

const WORK = saved('Work');

describe('Remote and the saved connections', () => {
  it('lists the saved connections when its dialog opens', async () => {
    const { remote } = await world([], true, [WORK]);

    await remote.show();

    expect(remote.saved.sites).toEqual([WORK]);
    expect(remote.saved.keychain).toBe(true);
  });

  it('connects to a saved connection by its id, with no secret, and opens its home folder in the active pane', async () => {
    const { backend, panes, remote, sent } = await world([answer(CONNECTED, WORK)]);

    await remote.connectSaved(WORK);

    expect(sent()).toEqual([{ id: WORK.id, secret: null, kind: null, remember: false }]);
    expect(sent('remote_connect')).toEqual([]);
    expect(backend.last().args).toMatchObject({ pane: 'right', site: 5, dir: '/home/ann', child: null });
    expect(panes.left.view.listing.remote).toBeUndefined();
    expect(remote.modal).toBe(false);
    expect(remote.site).toBeUndefined();
  });

  it('opens its start folder instead, when it has one', async () => {
    const start = saved('Work', { path: '/srv/data' });
    const { backend, remote, say, list } = await world([answer(CONNECTED, start)]);

    await remote.connectSaved(start);
    list('/srv/data');
    await Promise.resolve();

    expect(backend.last().args).toMatchObject({ site: 5, dir: '/srv/data' });
    expect(say).not.toHaveBeenCalled();
  });

  it('shows the home folder, with a card, when the start folder cannot be listed', async () => {
    const start = saved('Work', { path: '/gone' });
    const { backend, remote, say } = await world([answer(CONNECTED, start)]);

    await remote.connectSaved(start);
    expect(backend.last().args).toMatchObject({ dir: '/gone' });
    backend.last().emit({ kind: 'error', error: { code: 'notFound', message: 'No such folder.' } });

    await vi.waitFor(() => expect(backend.last().args).toMatchObject({ site: 5, dir: '/home/ann' }));
    expect(say).toHaveBeenCalledWith(START_FOLDER_FAILED, true);
  });

  it('asks for the password again when a typed one is needed, and sends it with the choice to keep it', async () => {
    const { remote, sent } = await world([answer(ASK, WORK), answer(CONNECTED, { ...WORK, hasPassword: true }, 'The password was saved in the system keychain.')]);
    await remote.show();
    await remote.connectSaved(WORK);
    expect(remote.prompt).toMatchObject({ secret: 'password', remember: false, savedRefused: false });

    remote.setRemember(true);
    await remote.submitSecret('hunter2');

    expect(sent()[1]).toEqual({ id: WORK.id, secret: 'hunter2', kind: 'password', remember: true });
    expect(remote.saved.sites).toEqual([{ ...WORK, hasPassword: true }]);
    expect(JSON.stringify(remote)).not.toContain('hunter2');
  });

  it('says the note of the app, and keeps the list as the app says the connection is now', async () => {
    const withPassword = saved('Work', { hasPassword: true });
    const note = 'The saved password was removed from the system keychain.';
    const { remote, say } = await world([answer(ASK, withPassword), answer(CONNECTED, { ...withPassword, hasPassword: false }, note)]);
    await remote.show();
    remote.saved.replace(withPassword);
    await remote.connectSaved(withPassword);
    expect(remote.prompt?.remember).toBe(true);

    remote.setRemember(false);
    await remote.submitSecret('pw');

    expect(say).toHaveBeenCalledWith(note, false);
    expect(remote.saved.sites).toEqual([{ ...withPassword, hasPassword: false }]);
  });

  it('asks again, saying the saved password was not accepted, and leaves the choice to keep ticked', async () => {
    const withPassword = saved('Work', { hasPassword: true });
    const { remote, sent } = await world([answer(REFUSED, withPassword), answer(REFUSED, withPassword), answer(CONNECTED, withPassword)]);
    await remote.show();
    await remote.connectSaved(withPassword);

    expect(remote.prompt).toMatchObject({ wrong: true, savedRefused: true, remember: true });

    await remote.submitSecret('typed');
    expect(remote.prompt).toMatchObject({ wrong: true, savedRefused: false, remember: true });
    await remote.submitSecret('again');

    expect(sent().map((args) => (args as unknown as { remember: boolean }).remember)).toEqual([false, true, true]);
  });

  it('offers no choice to keep a passphrase, a connection typed in the dialog, or a password where there is no keychain', async () => {
    const passphrase: ConnectOutcome = { ...ASK, secret: 'passphrase' };
    const first = await world([answer(passphrase, WORK)]);
    await first.remote.show();
    await first.remote.connectSaved(WORK);
    expect(first.remote.prompt).toMatchObject({ secret: 'passphrase', remember: null });
    first.remote.setRemember(true);
    expect(first.remote.prompt?.remember).toBeNull();

    const typed = await world([]);
    typed.backend.invoke.mockImplementation(async (name: string) => (name === 'remote_connect' ? ASK : null));
    await typed.remote.show();
    await typed.remote.connect({ host: 'work', port: null, user: null, keyFile: null, protocol: 'sftp' });
    expect(typed.remote.prompt).toMatchObject({ secret: 'password', remember: null });

    const bare = await world([answer(ASK, WORK)], false);
    await bare.remote.show();
    await bare.remote.connectSaved(WORK);
    expect(bare.remote.prompt).toMatchObject({ secret: 'password', remember: null });
  });

  it('works the choice out again for the other kind of secret when the question is switched', async () => {
    const both: ConnectOutcome = { ...ASK, secret: 'passphrase', other: 'password' };
    const { remote } = await world([answer(both, WORK)]);
    await remote.show();
    await remote.connectSaved(WORK);
    expect(remote.prompt?.remember).toBeNull();

    remote.switchSecret();
    expect(remote.prompt).toMatchObject({ secret: 'password', remember: false });
    remote.setRemember(true);
    remote.switchSecret();
    expect(remote.prompt).toMatchObject({ secret: 'passphrase', remember: null });
  });

  it('sends a typed passphrase without the choice to keep it', async () => {
    const passphrase: ConnectOutcome = { ...ASK, secret: 'passphrase' };
    const { remote, sent } = await world([answer(passphrase, WORK), answer(CONNECTED, WORK)]);
    await remote.show();
    await remote.connectSaved(WORK);

    await remote.submitSecret('phrase');

    expect(sent()[1]).toEqual({ id: WORK.id, secret: 'phrase', kind: 'passphrase', remember: false });
  });

  it('drops a connection that the app no longer has', async () => {
    const { remote } = await world([answer(CONNECTED, null)]);
    await remote.show();
    remote.saved.replace(WORK);

    await remote.connectSaved(WORK);

    expect(remote.saved.sites).toEqual([]);
  });

  it('drops a connection that was forgotten while its password was asked for', async () => {
    const { remote } = await world([answer(ASK, null)]);
    await remote.show();
    remote.saved.replace(WORK);

    await remote.connectSaved(WORK);

    expect(remote.saved.sites).toEqual([]);
    expect(remote.prompt).toMatchObject({ secret: 'password' });
  });

  it('connects to a typed target with remote_connect, even after a saved connection was asked about', async () => {
    const { remote, sent } = await world([answer(ASK, WORK)]);
    await remote.show();
    await remote.connectSaved(WORK);
    remote.cancelSecret();
    const target: ConnectTarget = { host: 'other', port: null, user: null, keyFile: null, protocol: 'sftp' };

    await remote.connect(target);

    expect(sent('remote_connect')).toEqual([{ target, secret: null, kind: null }]);
    expect(sent()).toHaveLength(1);
  });

  it('tells a refusal in a card when no dialog is open to tell it in, and in the dialog when there is one', async () => {
    const { remote, say } = await world([new Error('The host key was not accepted.'), new Error('The host key was not accepted.')]);

    await remote.connectSaved(WORK);
    expect(say).toHaveBeenCalledWith('The host key was not accepted.', true);
    expect(remote.failure).toBeUndefined();

    await remote.show();
    await remote.connectSaved(WORK);
    expect(remote.failure).toBe('The host key was not accepted.');
  });

  it('has the keyboard while its password question is on the screen, with no dialog under it', async () => {
    const { remote } = await world([answer(ASK, WORK)]);

    await remote.connectSaved(WORK);

    expect(remote.shown).toBe(false);
    expect(remote.modal).toBe(true);
    remote.cancelSecret();
    expect(remote.modal).toBe(false);
  });

  it('connects to a saved plain FTP connection by its id, as it does any other: nothing about encryption is asked', async () => {
    const plain = saved('Plain', { protocol: 'ftp', plainAccepted: true, port: null });
    const { remote, sent } = await world([answer(CONNECTED, plain)]);

    await remote.connectSaved(plain);

    expect(sent()).toEqual([{ id: plain.id, secret: null, kind: null, remember: false }]);
    expect(sent('remote_connect')).toEqual([]);
    expect(remote.prompt).toBeUndefined();
  });

  it('offers no choice to keep the password of a plain FTP connection, keychain or not', async () => {
    const plain = saved('Plain', { protocol: 'ftp', plainAccepted: true });
    const { remote, sent } = await world([answer(ASK, plain), answer(CONNECTED, plain)]);
    await remote.show();

    await remote.connectSaved(plain);
    expect(remote.prompt).toMatchObject({ remember: null });
    remote.setRemember(true);
    expect(remote.prompt?.remember).toBeNull();
    await remote.submitSecret('hunter2');

    expect(sent()[1]).toEqual({ id: plain.id, secret: 'hunter2', kind: 'password', remember: false });
  });

  it('offers the choice to keep the password of an FTPS connection, as for an SFTP one', async () => {
    const files = saved('Files', { protocol: 'ftps', hasPassword: true, certificate: 'ab'.repeat(32) });
    const { remote } = await world([answer(ASK, files)]);
    await remote.show();

    await remote.connectSaved(files);

    expect(remote.prompt).toMatchObject({ remember: true });
  });

  it('starts the password question with Remember ticked when the connection had a saved password that trusting a certificate forgot', async () => {
    const files = saved('Files', { protocol: 'ftps', hasPassword: true });
    const trusted = { ...files, hasPassword: false, certificate: 'ab'.repeat(32) };
    const { remote, sent } = await world([answer(ASK, trusted, 'The server\'s certificate is trusted.'), answer(CONNECTED, trusted)]);
    await remote.show();

    await remote.connectSaved(files);

    expect(remote.prompt).toMatchObject({ remember: true });
    await remote.submitSecret('hunter2');
    expect(sent()[1]).toEqual({ id: files.id, secret: 'hunter2', kind: 'password', remember: true });
  });

  it('starts the question without Remember for a connection that had no saved password, or is plain FTP, and keeps the choice made', async () => {
    const files = saved('Files', { protocol: 'ftps', hasPassword: false });
    const plain = saved('Plain', { protocol: 'ftp', plainAccepted: true, hasPassword: true });
    const { remote } = await world([answer(ASK, files), answer(REFUSED, files), answer(ASK, plain)]);
    await remote.show();

    await remote.connectSaved(files);
    expect(remote.prompt).toMatchObject({ remember: false });
    remote.setRemember(true);
    await remote.submitSecret('wrong');
    expect(remote.prompt).toMatchObject({ remember: true, wrong: true });
    remote.cancelSecret();

    await remote.connectSaved(plain);
    expect(remote.prompt).toMatchObject({ remember: null });
  });
});
