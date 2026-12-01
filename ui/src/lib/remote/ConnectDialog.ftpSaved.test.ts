import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';

import type { SavedSite } from '$lib/ipc/bindings/SavedSite';
import type { SavedSiteInput } from '$lib/ipc/bindings/SavedSiteInput';
import { PaneTabs } from '$lib/panes/tabs.svelte';

import { fakeBackend } from '../../../tests/panes';
import { saved } from '../../../tests/saved';
import RemoteDialogs from './RemoteDialogs.svelte';
import { Remote } from './remote.svelte';

const FTPS = 'FTPS (FTP over TLS)';
const FTP = 'FTP (not encrypted)';
const PRINT = 'ab'.repeat(32);
const SHOWN = Array.from({ length: 32 }, () => 'AB').join(':');

/** The dialogs on a controller whose app keeps `sites`, and answers a save with the record it would keep. */
async function open(sites: SavedSite[] = []) {
  const backend = fakeBackend({
    remote_hosts: () => [],
    sites_list: () => ({ sites, problem: null, keychain: true }),
    sites_save: ({ site }: { site: SavedSiteInput }) =>
      saved(site.name, {
        id: site.id ?? 'f'.repeat(32),
        host: site.host,
        port: site.port,
        user: site.user,
        protocol: site.protocol,
        plainAccepted: site.acceptPlain,
      }),
    remote_connect: () => ({ kind: 'connected', site: 5, label: 'ann@files', home: '/' }),
  });
  const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
  const remote = new Remote(backend.ipc, panes, () => 'left', vi.fn());
  render(RemoteDialogs, { remote });
  await remote.show();
  await tick();

  const sent = (name = 'sites_save') => backend.invoke.mock.calls.filter(([command]) => command === name).map(([, args]) => (args as unknown as { site: SavedSiteInput }).site);
  const type = (label: string, value: string) => fireEvent.input(screen.getByLabelText(label), { target: { value } });
  const choose = (name: string) => fireEvent.click(screen.getByRole('radio', { name }));
  const press = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
  const tick1 = (name: string) => fireEvent.click(screen.getByRole('checkbox', { name }));
  const edit = (name: string) => fireEvent.click(within(screen.getByRole('group', { name })).getByRole('button', { name: 'Edit' }));
  const fill = async () => {
    await type('Host', 'files.example.com');
    await type('User', 'ann');
    await type('Name', 'Files');
  };

  return { sent, type, choose, press, tick1, edit, fill };
}

const PLAIN = saved('Plain', { protocol: 'ftp', plainAccepted: true, host: 'plain.example', user: 'ann', port: null });
const PINNED = saved('Files', { protocol: 'ftps', certificate: PRINT, host: 'files.example', user: 'ann', port: null });

describe('keeping an FTPS connection', () => {
  it('sends it with its protocol, no key file and nothing to accept, and says it was kept', async () => {
    const { sent, choose, press, fill } = await open();
    await choose(FTPS);
    await fill();

    await press('Save');

    expect(sent()).toEqual([
      { id: null, name: 'Files', host: 'files.example.com', port: null, user: 'ann', keyFile: null, path: null, keepPassword: true, protocol: 'ftps', acceptPlain: false, keepCertificate: false },
    ]);
    expect(await screen.findByText('Saved “Files”.')).toBeInTheDocument();
  });

  it('needs the user, as connecting does', async () => {
    const { sent, choose, press, type } = await open();
    await choose(FTPS);
    await type('Host', 'files.example.com');
    await type('Name', 'Files');

    await press('Save');

    expect(screen.getByRole('alert')).toHaveTextContent('Enter the user name; anonymous for a public server.');
    expect(sent()).toEqual([]);
  });

  it('hints that a certificate the system does not trust is checked by saving the connection', async () => {
    const { choose } = await open();
    await choose(FTPS);

    expect(screen.getByText(/Save the connection, then connect to it from the list to check its fingerprint/)).toBeInTheDocument();
  });
});

describe('keeping a plain FTP connection', () => {
  it('is refused until Connect without encryption is ticked, and nothing is sent', async () => {
    const { sent, choose, press, fill } = await open();
    await choose(FTP);
    await fill();

    await press('Save');

    expect(screen.getByRole('alert')).toHaveTextContent('Tick Connect without encryption to save a plain FTP connection.');
    expect(sent()).toEqual([]);
  });

  it('is sent with the acceptance once it is ticked, and the reminder goes with the tick', async () => {
    const { sent, choose, press, tick1, fill } = await open();
    await choose(FTP);
    await fill();
    await press('Save');

    await tick1('Connect without encryption');
    expect(screen.queryByText('Tick Connect without encryption to save a plain FTP connection.')).toBeNull();
    await press('Save');

    expect(sent()).toEqual([
      { id: null, name: 'Files', host: 'files.example.com', port: null, user: 'ann', keyFile: null, path: null, keepPassword: true, protocol: 'ftp', acceptPlain: true, keepCertificate: false },
    ]);
    expect(await screen.findByText('Saved “Files”.')).toBeInTheDocument();
  });

  it('still needs the tick to Connect, which is for one attempt', async () => {
    const { sent, choose, tick1, fill } = await open();
    await choose(FTP);
    await fill();
    await tick1('Connect without encryption');
    await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
    await screen.findByText('Saved “Files”.');

    await fireEvent.input(screen.getByLabelText('Host'), { target: { value: 'other.example.com' } });

    expect(screen.getByRole('checkbox', { name: 'Connect without encryption' })).not.toBeChecked();
    expect(screen.getAllByRole('button', { name: 'Connect' }).at(-1)).toBeDisabled();
    expect(sent('remote_connect')).toEqual([]);
  });

  it('says the password is never kept', async () => {
    const { choose } = await open();
    await choose(FTP);

    expect(screen.getByText('The password of a plain FTP connection is never kept.')).toBeInTheDocument();
  });

  it('keeps its acceptance when changed with the same server and user: no tick is asked again', async () => {
    const { sent, edit, type, press } = await open([PLAIN]);
    await edit('Plain');
    expect(screen.getByRole('checkbox', { name: 'Connect without encryption' })).not.toBeChecked();

    await type('Name', 'Plain 2');
    await press('Save');

    expect(sent()).toEqual([expect.objectContaining({ id: PLAIN.id, name: 'Plain 2', protocol: 'ftp', acceptPlain: false })]);
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it.each([
    ['host', 'Host', 'other.example'],
    ['user', 'User', 'bob'],
    ['port', 'Port', '2121'],
  ])('asks for the tick again when its %s is changed', async (_, label, value) => {
    const { sent, edit, type, press, tick1 } = await open([PLAIN]);
    await edit('Plain');

    await type(label, value);
    await press('Save');
    expect(screen.getByRole('alert')).toHaveTextContent('Tick Connect without encryption to save a plain FTP connection.');
    expect(sent()).toEqual([]);

    await tick1('Connect without encryption');
    await press('Save');
    expect(sent()).toEqual([expect.objectContaining({ id: PLAIN.id, acceptPlain: true })]);
  });

  it('takes the host in any case of letters for the same, as the app does', async () => {
    const { sent, edit, type, press } = await open([PLAIN]);
    await edit('Plain');

    await type('Host', ' PLAIN.example ');
    await press('Save');

    expect(sent()).toHaveLength(1);
  });

  it('takes only the letters A to Z in any case for the same host, as the app does', async () => {
    const { sent, edit, type, press } = await open([saved('Uni', { protocol: 'ftp', plainAccepted: true, host: 'münchen.example', user: 'ann', port: null })]);
    await edit('Uni');

    await type('Host', 'MüNCHEN.example');
    await press('Save');
    expect(sent()).toHaveLength(1);
    expect(sent()[0]).toMatchObject({ acceptPlain: false });

    await type('Host', 'MÜNCHEN.example');
    await press('Save');
    expect(screen.getByRole('alert')).toHaveTextContent('Tick Connect without encryption to save a plain FTP connection.');
    expect(sent()).toHaveLength(1);
  });

  it('asks for the tick again when an SFTP connection is changed to plain FTP', async () => {
    const { sent, edit, choose, press } = await open([saved('Work', { host: 'plain.example', port: null })]);
    await edit('Work');

    await choose(FTP);
    await press('Save');

    expect(screen.getByRole('alert')).toHaveTextContent('Tick Connect without encryption to save a plain FTP connection.');
    expect(sent()).toEqual([]);
  });

  it('has no choice to keep a password and says nothing of one', async () => {
    const { edit } = await open([PLAIN]);

    await edit('Plain');

    expect(screen.queryByRole('checkbox', { name: 'Keep saved password' })).toBeNull();
    expect(screen.queryByRole('checkbox', { name: 'Keep trusted certificate' })).toBeNull();
  });
});

describe('changing a pinned FTPS connection', () => {
  it('shows the fingerprint and offers to keep the certificate, ticked, sending the choice', async () => {
    const { sent, edit, press, type } = await open([PINNED]);

    await edit('Files');

    expect(screen.getByText(SHOWN)).toBeInTheDocument();
    expect(screen.getByRole('checkbox', { name: 'Keep trusted certificate' })).toBeChecked();
    expect(screen.getByText('Changing the protocol, host, port or user removes the trusted certificate.')).toBeInTheDocument();

    await type('Name', 'Files 2');
    await press('Save');

    expect(sent()).toEqual([expect.objectContaining({ id: PINNED.id, protocol: 'ftps', keepCertificate: true, acceptPlain: false })]);
  });

  it('sends the choice off when it is unticked', async () => {
    const { sent, edit, press, tick1 } = await open([PINNED]);
    await edit('Files');

    await tick1('Keep trusted certificate');
    await press('Save');

    expect(sent()).toEqual([expect.objectContaining({ keepCertificate: false })]);
  });

  it('has the choice ticked again when another connection is changed', async () => {
    const { edit, tick1 } = await open([PINNED, saved('Other', { protocol: 'ftps', certificate: 'cd'.repeat(32) })]);
    await edit('Files');
    await tick1('Keep trusted certificate');

    await edit('Other');

    expect(screen.getByRole('checkbox', { name: 'Keep trusted certificate' })).toBeChecked();
    expect(screen.getByText(Array.from({ length: 32 }, () => 'CD').join(':'))).toBeInTheDocument();
  });

  it('offers nothing for an FTPS connection without a certificate, or an SFTP one', async () => {
    const { edit } = await open([saved('Files', { protocol: 'ftps' }), saved('Work')]);

    await edit('Files');
    expect(screen.queryByRole('checkbox', { name: 'Keep trusted certificate' })).toBeNull();
    await edit('Work');
    expect(screen.queryByRole('checkbox', { name: 'Keep trusted certificate' })).toBeNull();
  });
});
