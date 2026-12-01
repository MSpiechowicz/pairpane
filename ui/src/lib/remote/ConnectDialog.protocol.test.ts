import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';

import type { ConnectOutcome } from '$lib/ipc/bindings/ConnectOutcome';
import type { SavedSite } from '$lib/ipc/bindings/SavedSite';
import { PaneTabs } from '$lib/panes/tabs.svelte';

import { fakeBackend } from '../../../tests/panes';
import { saved } from '../../../tests/saved';
import RemoteDialogs from './RemoteDialogs.svelte';
import { Remote } from './remote.svelte';

const CONNECTED: ConnectOutcome = { kind: 'connected', site: 5, label: 'ftp://ann@files', home: '/' };

/** The dialogs on a controller whose app answers `Connected` to every try (or what `answers` lists, one per try), and keeps `sites`. */
async function open(sites: SavedSite[] = [], answers: (ConnectOutcome | Error)[] = []) {
  const queue = [...answers];
  const backend = fakeBackend({
    remote_hosts: () => [{ alias: 'work', hostName: 'work.example.com', user: 'ann', port: 2222 }],
    sites_list: () => ({ sites, problem: null, keychain: true }),
    remote_connect: () => {
      const next = queue.shift() ?? CONNECTED;
      if (next instanceof Error) {
        throw next;
      }

      return next;
    },
  });
  const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
  const remote = new Remote(backend.ipc, panes, () => 'left', vi.fn());
  render(RemoteDialogs, { remote });
  await remote.show();
  await tick();

  const sent = () => backend.invoke.mock.calls.filter(([name]) => name === 'remote_connect').map(([, args]) => args);
  const type = (label: string, value: string) => fireEvent.input(screen.getByLabelText(label), { target: { value } });
  const choose = (name: string) => fireEvent.click(screen.getByRole('radio', { name }));
  const connect = () => screen.getByRole('button', { name: 'Connect' });

  return { remote, sent, type, choose, connect };
}

const FTPS = 'FTPS (FTP over TLS)';
const FTP = 'FTP (not encrypted)';

describe('the protocol of the Connect dialog', () => {
  it('is a group of three choices, SFTP the one that is on', async () => {
    await open();

    const group = screen.getByRole('group', { name: 'Protocol' });
    expect(group).toBeInTheDocument();
    expect(screen.getAllByRole('radio').map((radio) => radio.parentElement?.textContent)).toEqual(['SFTP', FTPS, FTP]);
    expect(screen.getByRole('radio', { name: 'SFTP' })).toBeChecked();
    expect(screen.queryByRole('checkbox', { name: 'Connect without encryption' })).toBeNull();
  });

  it('has the Key file field and the suggestions of ~/.ssh with SFTP only', async () => {
    const { choose } = await open();
    expect(screen.getByLabelText('Key file')).toBeInTheDocument();
    expect(document.querySelector('datalist option')).toHaveAttribute('value', 'work');

    for (const name of [FTPS, FTP]) {
      await choose(name);

      expect(screen.queryByLabelText('Key file')).toBeNull();
      expect(document.querySelector('datalist')).toBeNull();
      expect(screen.getByLabelText('Host')).not.toHaveAttribute('list');
    }

    await choose('SFTP');
    expect(screen.getByLabelText('Key file')).toBeInTheDocument();
    expect(document.querySelector('datalist')).not.toBeNull();
  });

  it('shows the port 21 as the placeholder of FTPS and FTP, and the host’s own port with SFTP', async () => {
    const { choose, type } = await open();
    await type('Host', 'work');
    expect(screen.getByLabelText('Port')).toHaveAttribute('placeholder', '2222');

    for (const name of [FTPS, FTP]) {
      await choose(name);

      expect(screen.getByLabelText('Port')).toHaveAttribute('placeholder', '21');
      expect(screen.getByLabelText('User')).not.toHaveAttribute('placeholder', 'ann');
      expect(screen.getByText(/The port is 21 when it is left empty/)).toBeInTheDocument();
    }

    await choose('SFTP');
    expect(screen.getByLabelText('Port')).toHaveAttribute('placeholder', '2222');
  });

  it('sends FTPS as chosen, with the user and no key file, and needs no confirmation', async () => {
    const { choose, type, sent, connect } = await open();
    await choose(FTPS);
    await type('Host', 'files.example.com');
    await type('User', 'ann');

    expect(screen.queryByRole('checkbox', { name: 'Connect without encryption' })).toBeNull();
    await fireEvent.click(connect());

    expect(sent()).toEqual([{ target: { host: 'files.example.com', port: null, user: 'ann', keyFile: null, protocol: 'ftps' }, secret: null, kind: null }]);
  });

  it('asks for the user of an FTP connection without asking the server', async () => {
    const { choose, type, sent, connect } = await open();
    await choose(FTPS);
    await type('Host', 'files.example.com');

    await fireEvent.click(connect());

    expect(screen.getByRole('alert')).toHaveTextContent('Enter the user name; anonymous for a public server.');
    expect(sent()).toEqual([]);
  });
});

describe('plain FTP', () => {
  it('warns that the password and the files are not encrypted, and keeps Connect off until that is accepted', async () => {
    const { choose, type, sent, connect } = await open();
    await type('Host', 'files.example.com');
    await type('User', 'ann');
    await choose(FTP);

    expect(screen.getByRole('note')).toHaveTextContent('not encrypted: your password and the files you open travel over the network as they are');
    const accept = screen.getByRole('checkbox', { name: 'Connect without encryption' });
    expect(accept).not.toBeChecked();
    expect(connect()).toBeDisabled();

    await fireEvent.click(connect());
    expect(sent()).toEqual([]);

    await fireEvent.click(accept);
    expect(connect()).toBeEnabled();
    await fireEvent.click(connect());

    expect(sent()).toEqual([{ target: { host: 'files.example.com', port: null, user: 'ann', keyFile: null, protocol: 'ftp' }, secret: null, kind: null }]);
  });

  it('does not connect on Enter before it is accepted', async () => {
    const { choose, type, sent } = await open();
    await choose(FTP);
    await type('Host', 'files.example.com');
    await type('User', 'ann');

    await fireEvent.keyDown(screen.getByLabelText('User'), { key: 'Enter' });
    expect(sent()).toEqual([]);

    await fireEvent.click(screen.getByRole('checkbox', { name: 'Connect without encryption' }));
    await fireEvent.keyDown(screen.getByLabelText('User'), { key: 'Enter' });
    expect(sent()).toHaveLength(1);
  });

  it('says what to tick when Enter is pressed before it is accepted, takes the focus to the box, and drops the message once it is ticked', async () => {
    const { choose, type, sent } = await open();
    await choose(FTP);
    await type('Host', 'files.example.com');
    await type('User', 'ann');

    await fireEvent.keyDown(screen.getByLabelText('User'), { key: 'Enter' });

    const accept = screen.getByRole('checkbox', { name: 'Connect without encryption' });
    expect(screen.getByRole('alert')).toHaveTextContent('Tick Connect without encryption to connect over plain FTP.');
    expect(accept).toHaveFocus();
    expect(sent()).toEqual([]);

    await fireEvent.click(accept);
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('drops the message when the protocol is changed away from plain FTP', async () => {
    const { choose, type } = await open();
    await choose(FTP);
    await type('Host', 'files.example.com');
    await fireEvent.keyDown(screen.getByLabelText('Host'), { key: 'Enter' });
    expect(screen.getByRole('alert')).toBeInTheDocument();

    await choose(FTPS);
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('asks again when the port or the user changes', async () => {
    const { choose, type, connect } = await open();
    await choose(FTP);
    await type('Host', 'files.example.com');

    for (const label of ['Port', 'User']) {
      await fireEvent.click(screen.getByRole('checkbox', { name: 'Connect without encryption' }));
      expect(connect()).toBeEnabled();

      await type(label, label === 'Port' ? '2121' : 'ann');
      expect(screen.getByRole('checkbox', { name: 'Connect without encryption' })).not.toBeChecked();
      expect(connect()).toBeDisabled();
    }
  });

  it('asks again after an attempt that was refused, without any field changed', async () => {
    const { choose, type, sent, connect } = await open([], [new Error('Connection refused.')]);
    await choose(FTP);
    await type('Host', 'files.example.com');
    await type('User', 'ann');
    await fireEvent.click(screen.getByRole('checkbox', { name: 'Connect without encryption' }));

    await fireEvent.click(connect());

    await waitFor(() => expect(screen.getByRole('checkbox', { name: 'Connect without encryption' })).not.toBeChecked());
    expect(sent()).toHaveLength(1);
    expect(screen.getByRole('alert')).toHaveTextContent('Connection refused.');
    expect(connect()).toBeDisabled();

    await fireEvent.keyDown(screen.getByLabelText('User'), { key: 'Enter' });
    expect(sent()).toHaveLength(1);

    await fireEvent.click(screen.getByRole('checkbox', { name: 'Connect without encryption' }));
    await fireEvent.click(connect());
    expect(sent()).toHaveLength(2);
  });

  it('asks again when the password question that followed is given up', async () => {
    const ask: ConnectOutcome = { kind: 'secretNeeded', reason: null, secret: 'password', wrong: false, other: null };
    const { remote, choose, type, connect } = await open([], [ask]);
    await choose(FTP);
    await type('Host', 'files.example.com');
    await type('User', 'ann');
    await fireEvent.click(screen.getByRole('checkbox', { name: 'Connect without encryption' }));

    await fireEvent.click(connect());
    await waitFor(() => expect(remote.prompt).toBeDefined());

    remote.cancelSecret();

    await waitFor(() => expect(screen.getByRole('checkbox', { name: 'Connect without encryption' })).not.toBeChecked());
    expect(connect()).toBeDisabled();
  });

  it('asks again when the host or the protocol changes', async () => {
    const { choose, type, connect } = await open();
    await choose(FTP);
    await type('Host', 'files.example.com');
    await fireEvent.click(screen.getByRole('checkbox', { name: 'Connect without encryption' }));
    expect(connect()).toBeEnabled();

    await type('Host', 'other.example.com');
    expect(screen.getByRole('checkbox', { name: 'Connect without encryption' })).not.toBeChecked();
    expect(connect()).toBeDisabled();

    await fireEvent.click(screen.getByRole('checkbox', { name: 'Connect without encryption' }));
    await choose(FTPS);
    await choose(FTP);
    expect(screen.getByRole('checkbox', { name: 'Connect without encryption' })).not.toBeChecked();
    expect(connect()).toBeDisabled();
  });

  it('leaves Connect on for SFTP and FTPS', async () => {
    const { choose, connect } = await open();

    expect(connect()).toBeEnabled();
    await choose(FTPS);
    expect(connect()).toBeEnabled();
  });
});

describe('keeping an FTP connection', () => {
  it.each([FTPS, FTP])('is not possible with %s: Save is off and says why, and nothing is sent', async (name) => {
    const { choose, type } = await open();
    await choose(name);
    await type('Host', 'files.example.com');
    await type('User', 'ann');
    await type('Name', 'Files');

    expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled();
    expect(screen.getByText(/FTP connections cannot be saved yet\./)).toBeInTheDocument();
  });

  it('is possible again with SFTP', async () => {
    const { choose } = await open();
    await choose(FTP);
    await choose('SFTP');

    expect(screen.getByRole('button', { name: 'Save' })).toBeEnabled();
    expect(screen.queryByText(/FTP connections cannot be saved yet\./)).toBeNull();
  });

  it('is changed as an SFTP connection: choosing a saved one sets SFTP', async () => {
    const { choose } = await open([saved('Work')]);
    await choose(FTPS);

    await fireEvent.click(screen.getByRole('button', { name: 'Edit' }));

    expect(screen.getByRole('radio', { name: 'SFTP' })).toBeChecked();
    expect(screen.getByLabelText('Key file')).toBeInTheDocument();
  });
});
