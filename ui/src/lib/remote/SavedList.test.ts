import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';

import { saved } from '../../../tests/saved';
import SavedList from './SavedList.svelte';

function open(forget: () => Promise<string | undefined> = () => Promise.resolve(undefined), busy = false) {
  const props = { sites: [saved('Work', { hasPassword: true }), saved('Home', { user: null, port: null })], busy, onConnect: vi.fn(), onEdit: vi.fn(), onForget: vi.fn(forget) };
  render(SavedList, props);

  return props;
}

const row = (name: string) => screen.getByRole('group', { name });

describe('the list of saved connections', () => {
  it('shows each one with where it goes, and a badge for the one that has a password saved', () => {
    open();

    expect(within(row('Work')).getByText('ann@work.example:2222')).toBeInTheDocument();
    expect(within(row('Work')).getByText('password saved')).toBeInTheDocument();
    expect(within(row('Home')).getByText('home.example')).toBeInTheDocument();
    expect(within(row('Home')).queryByText('password saved')).not.toBeInTheDocument();
  });

  it('says where an FTPS or a plain FTP connection goes with its scheme', () => {
    render(SavedList, {
      sites: [saved('Files', { protocol: 'ftps' }), saved('Plain', { protocol: 'ftp', user: null, port: null, plainAccepted: true })],
      busy: false,
      onConnect: vi.fn(),
      onEdit: vi.fn(),
      onForget: vi.fn(),
    });

    expect(within(row('Files')).getByText('ftps://ann@files.example:2222')).toBeInTheDocument();
    expect(within(row('Plain')).getByText('ftp://plain.example')).toBeInTheDocument();
  });

  it('connects and edits the connection of the row', async () => {
    const { onConnect, onEdit, sites } = open();

    await fireEvent.click(within(row('Home')).getByRole('button', { name: 'Connect' }));
    await fireEvent.click(within(row('Work')).getByRole('button', { name: 'Edit' }));

    expect(onConnect).toHaveBeenCalledExactlyOnceWith(sites[1]);
    expect(onEdit).toHaveBeenCalledExactlyOnceWith(sites[0]);
  });

  it('connects with Enter on the row, but not with Enter on one of its buttons (which does its own)', async () => {
    const { onConnect, sites } = open();

    await fireEvent.keyDown(within(row('Work')).getByRole('button', { name: 'Edit' }), { key: 'Enter' });
    expect(onConnect).not.toHaveBeenCalled();

    await fireEvent.keyDown(row('Work'), { key: 'Enter' });
    expect(onConnect).toHaveBeenCalledExactlyOnceWith(sites[0]);
  });

  it('does not connect with Enter while a connection is being made, and turns its buttons off', async () => {
    const { onConnect } = open(undefined, true);

    await fireEvent.keyDown(row('Work'), { key: 'Enter' });

    expect(onConnect).not.toHaveBeenCalled();
    expect(within(row('Work')).getByRole('button', { name: 'Connect' })).toBeDisabled();
  });

  it('asks before it forgets, saying the password goes too, and forgets nothing on Keep', async () => {
    const { onForget } = open();

    await fireEvent.click(within(row('Work')).getByRole('button', { name: 'Forget' }));

    expect(screen.getByRole('alert')).toHaveTextContent('Forget “Work”? Its saved password is removed too.');
    expect(within(row('Work')).queryByRole('button', { name: 'Connect' })).not.toBeInTheDocument();
    await fireEvent.click(within(row('Work')).getByRole('button', { name: 'Keep' }));
    expect(onForget).not.toHaveBeenCalled();
    expect(within(row('Work')).getByRole('button', { name: 'Connect' })).toBeInTheDocument();
  });

  it('does not speak of a password a connection has none of', async () => {
    open();

    await fireEvent.click(within(row('Home')).getByRole('button', { name: 'Forget' }));

    expect(screen.getByRole('alert')).toHaveTextContent(/^Forget “Home”\?$/);
  });

  it('forgets on the second Forget, and shows why it could not and stays asking', async () => {
    const { onForget, sites } = open(() => Promise.resolve('The saved password could not be removed from the system keychain, so the connection was not forgotten.'));

    await fireEvent.click(within(row('Work')).getByRole('button', { name: 'Forget' }));
    await fireEvent.click(within(row('Work')).getByRole('button', { name: 'Forget' }));

    expect(onForget).toHaveBeenCalledExactlyOnceWith(sites[0]);
    expect(await screen.findByText(/so the connection was not forgotten/)).toBeInTheDocument();
    expect(within(row('Work')).getByRole('button', { name: 'Keep' })).toBeEnabled();
  });
});
