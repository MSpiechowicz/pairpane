import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';

import type { ConnectOutcome } from '$lib/ipc/bindings/ConnectOutcome';
import type { SavedConnectOutcome } from '$lib/ipc/bindings/SavedConnectOutcome';
import type { SavedSite } from '$lib/ipc/bindings/SavedSite';
import type { SavedSiteInput } from '$lib/ipc/bindings/SavedSiteInput';
import { PaneTabs } from '$lib/panes/tabs.svelte';

import { fakeBackend } from '../../../tests/panes';
import { saved } from '../../../tests/saved';
import RemoteDialogs from './RemoteDialogs.svelte';
import { Remote } from './remote.svelte';

const ASK: ConnectOutcome = { kind: 'secretNeeded', reason: null, secret: 'password', wrong: false, other: null };
const CONNECTED: ConnectOutcome = { kind: 'connected', site: 5, label: 'ann@work.example', home: '/home/ann' };

interface Options {
  sites?: SavedSite[];
  problem?: string | null;
  keychain?: boolean;
  /** What `remote_connect_saved` answers, one per try. */
  answers?: SavedConnectOutcome[];
  forget?: () => unknown;
  /** Why the app refuses to keep a connection. */
  refuse?: string;
}

/** The dialogs open on a controller whose app keeps `sites`. */
async function open({ sites = [], problem = null, keychain = true, answers = [], forget = () => null, refuse }: Options = {}) {
  const queue = [...answers];
  const backend = fakeBackend({
    remote_hosts: () => [],
    sites_list: () => ({ sites, problem, keychain }),
    sites_save: ({ site }: { site: SavedSiteInput }) =>
      refuse !== undefined ? Promise.reject({ code: 'invalidInput', message: refuse }) : saved(site.name, { id: site.id ?? 'f'.repeat(32), host: site.host, port: site.port, user: site.user, path: site.path }),
    sites_forget: forget as never,
    remote_connect_saved: () => queue.shift(),
  });
  const panes = { left: new PaneTabs(backend.ipc, 'left'), right: new PaneTabs(backend.ipc, 'right') };
  const remote = new Remote(backend.ipc, panes, () => 'left', vi.fn());
  render(RemoteDialogs, { remote });
  await remote.show();
  await tick();

  const sent = (name: string) => backend.invoke.mock.calls.filter(([command]) => command === name).map(([, args]) => args);
  const type = (label: string, value: string) => fireEvent.input(screen.getByLabelText(label), { target: { value } });
  const press = (name: string) => fireEvent.click(screen.getByRole('button', { name }));

  return { remote, sent, type, press };
}

const WORK = saved('Work');
const withPassword = saved('Work', { hasPassword: true });

describe('the Connect dialog and the saved connections', () => {
  it('shows no list when there are none', async () => {
    await open();

    expect(screen.queryByRole('list', { name: 'Saved connections' })).not.toBeInTheDocument();
  });

  it('shows the list above the fields when there are some, in the order the app gave', async () => {
    await open({ sites: [WORK, saved('Home')] });

    const list = screen.getByRole('list', { name: 'Saved connections' });
    expect(list).toBeInTheDocument();
    expect(within(list).getAllByRole('group').map((row) => row.getAttribute('aria-label'))).toEqual(['Work', 'Home']);
  });

  it('connects to the one that is chosen, by its id', async () => {
    const { sent } = await open({ sites: [WORK], answers: [{ outcome: CONNECTED, site: WORK, note: null }] });

    await fireEvent.click(within(screen.getByRole('group', { name: 'Work' })).getByRole('button', { name: 'Connect' }));

    expect(sent('remote_connect_saved')).toEqual([{ id: WORK.id, secret: null, kind: null, remember: false }]);
  });

  it('keeps what is typed under its name, with the start folder, and says so', async () => {
    const { type, press, sent } = await open();
    await type('Host', ' work.example ');
    await type('Port', '2200');
    await type('Start folder (optional)', '/srv/data');
    await type('Name', ' Work ');

    await press('Save');

    expect(sent('sites_save')).toEqual([
      { site: { id: null, name: 'Work', host: 'work.example', port: 2200, user: null, keyFile: null, path: '/srv/data', keepPassword: true, protocol: 'sftp', acceptPlain: false, keepCertificate: false } },
    ]);
    expect(await screen.findByText('Saved “Work”.')).toBeInTheDocument();
    expect(sent('remote_connect')).toEqual([]);
  });

  it('changes the connection it saved when saved again, not another one', async () => {
    const { type, press, sent } = await open();
    await type('Host', 'work.example');
    await type('Name', 'Work');
    await press('Save');
    await screen.findByText('Saved “Work”.');

    await type('Port', '2200');
    await press('Save');

    const ids = sent('sites_save').map((args) => (args as unknown as { site: SavedSiteInput }).site.id);
    expect(ids).toEqual([null, 'f'.repeat(32)]);
  });

  it('refuses what cannot be kept without asking the app, and says why', async () => {
    const { type, press, sent } = await open();

    await press('Save');
    expect(screen.getByRole('alert')).toHaveTextContent('Enter the host to connect to.');

    await type('Host', 'work.example');
    await press('Save');
    expect(screen.getByRole('alert')).toHaveTextContent('Enter a name for the connection.');

    await type('Name', 'Work');
    await type('Start folder (optional)', 'srv');
    await press('Save');
    expect(screen.getByRole('alert')).toHaveTextContent('The start folder must be an absolute path on the server.');
    expect(sent('sites_save')).toEqual([]);
  });

  it('shows why the connections cannot be changed, and does not try to save', async () => {
    const problem = 'The saved connections could not be read (sites.json in the settings folder is damaged), so they cannot be changed. Move the file away to start again.';
    const { type, press, sent } = await open({ problem });
    await type('Host', 'work.example');
    await type('Name', 'Work');

    expect(screen.getByRole('status')).toHaveTextContent(problem);
    await press('Save');

    expect(screen.getByRole('alert')).toHaveTextContent(problem);
    expect(sent('sites_save')).toEqual([]);
  });

  it('says there is no keychain when there is none', async () => {
    await open({ keychain: false });

    expect(screen.getByRole('status')).toHaveTextContent('There is no system keychain on this computer, so a password cannot be remembered.');
  });

  it('shows what the app refused with', async () => {
    const message = 'A saved connection with this name exists already.';
    const { type, press } = await open({ refuse: message });
    await type('Host', 'work.example');
    await type('Name', 'Work');

    await press('Save');

    expect(await screen.findByRole('alert')).toHaveTextContent(message);
    expect(screen.queryByText('Saved “Work”.')).not.toBeInTheDocument();
  });

  it('fills the fields to change a connection, and offers to keep its saved password, warning what removes it', async () => {
    const { type, press, sent } = await open({ sites: [withPassword] });

    await fireEvent.click(within(screen.getByRole('group', { name: 'Work' })).getByRole('button', { name: 'Edit' }));

    expect(screen.getByLabelText('Host')).toHaveValue('work.example');
    expect(screen.getByLabelText('Port')).toHaveValue('2222');
    expect(screen.getByLabelText('Name')).toHaveValue('Work');
    expect(screen.getByRole('checkbox', { name: 'Keep saved password' })).toBeChecked();
    expect(screen.getByText('Changing the host, port or user removes the saved password.')).toBeInTheDocument();

    await fireEvent.click(screen.getByRole('checkbox', { name: 'Keep saved password' }));
    await type('Name', 'Work 2');
    await press('Save');

    expect(sent('sites_save')).toEqual([
      { site: { id: withPassword.id, name: 'Work 2', host: 'work.example', port: 2222, user: 'ann', keyFile: null, path: null, keepPassword: false, protocol: 'sftp', acceptPlain: false, keepCertificate: false } },
    ]);
  });

  it('offers nothing to keep when the connection has no saved password', async () => {
    await open({ sites: [WORK] });

    await fireEvent.click(within(screen.getByRole('group', { name: 'Work' })).getByRole('button', { name: 'Edit' }));

    expect(screen.queryByRole('checkbox')).not.toBeInTheDocument();
    expect(screen.queryByText(/removes the saved password/)).not.toBeInTheDocument();
  });

  it('saves the fields as a new connection when asked to leave the one that is changed', async () => {
    const { press, sent } = await open({ sites: [WORK] });
    await fireEvent.click(within(screen.getByRole('group', { name: 'Work' })).getByRole('button', { name: 'Edit' }));
    await fireEvent.input(screen.getByLabelText('Name'), { target: { value: 'Copy' } });

    await press('Save as a new connection instead');
    await press('Save');

    expect((sent('sites_save')[0] as unknown as { site: SavedSiteInput }).site).toMatchObject({ id: null, name: 'Copy' });
  });

  it('forgets a connection after asking, and stops changing it', async () => {
    const forget = vi.fn(() => null);
    const { sent } = await open({ sites: [WORK], forget });
    await fireEvent.click(within(screen.getByRole('group', { name: 'Work' })).getByRole('button', { name: 'Edit' }));

    await fireEvent.click(within(screen.getByRole('group', { name: 'Work' })).getByRole('button', { name: 'Forget' }));
    await fireEvent.click(within(screen.getByRole('group', { name: 'Work' })).getByRole('button', { name: 'Forget' }));

    await vi.waitFor(() => expect(screen.queryByRole('group', { name: 'Work' })).not.toBeInTheDocument());
    expect(sent('sites_forget')).toEqual([{ id: WORK.id }]);
    expect(screen.queryByText(/Changing “Work”/)).not.toBeInTheDocument();
  });
});

describe('the password question of a saved connection', () => {
  const connect = async (options: Options) => {
    const world = await open(options);
    await fireEvent.click(within(screen.getByRole('group', { name: 'Work' })).getByRole('button', { name: 'Connect' }));
    await screen.findByRole('dialog', { name: 'Password for “Work”' });

    return world;
  };

  it('is named by the connection, and offers to remember the password, unticked for a connection that has none', async () => {
    await connect({ sites: [WORK], answers: [{ outcome: ASK, site: WORK, note: null }] });

    expect(screen.getByRole('checkbox', { name: 'Remember password (kept in the system keychain)' })).not.toBeChecked();
    expect(screen.getByText('The server asks for a password.')).toBeInTheDocument();
  });

  it('shows where the connection leads, with every odd character written out, with the question', async () => {
    const odd = saved('Work', { user: 'an\u202En' });
    await connect({ sites: [odd], answers: [{ outcome: ASK, site: odd, note: null }] });

    expect(within(screen.getByRole('dialog', { name: 'Password for “Work”' })).getByText('an⟨U+202E⟩n@work.example:2222')).toBeInTheDocument();
  });

  it('has the choice ticked for one that has a password saved, and says its password was not accepted', async () => {
    const refused = { ...ASK, wrong: true } as ConnectOutcome;
    await connect({ sites: [withPassword], answers: [{ outcome: refused, site: withPassword, note: null }] });

    expect(screen.getByRole('checkbox', { name: /Remember password/ })).toBeChecked();
    expect(screen.getByText('The saved password was not accepted. Enter it again.')).toHaveAttribute('role', 'alert');
  });

  it('sends the typed password with the choice made', async () => {
    const { sent } = await connect({
      sites: [WORK],
      answers: [
        { outcome: ASK, site: WORK, note: null },
        { outcome: CONNECTED, site: withPassword, note: 'The password was saved in the system keychain.' },
      ],
    });

    await fireEvent.click(screen.getByRole('checkbox', { name: /Remember password/ }));
    const field = screen.getByLabelText('Password');
    await fireEvent.input(field, { target: { value: 'hunter2' } });
    await fireEvent.keyDown(field, { key: 'Enter' });

    await vi.waitFor(() => expect(sent('remote_connect_saved')).toHaveLength(2));
    expect(sent('remote_connect_saved')[1]).toEqual({ id: WORK.id, secret: 'hunter2', kind: 'password', remember: true });
  });

  it('has no choice where there is no keychain', async () => {
    await connect({ sites: [WORK], keychain: false, answers: [{ outcome: ASK, site: WORK, note: null }] });

    expect(screen.queryByRole('checkbox')).not.toBeInTheDocument();
  });
});
