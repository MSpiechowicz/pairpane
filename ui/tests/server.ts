// Test helpers for the whole app with a server connected: the answers of a fake backend for connecting to `work`, and the
// left pane listing its home folder.
import { fireEvent, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { expect, type Mock, vi } from 'vitest';

import { type Answers, appShown, key, listbox } from './app';
import { entry } from './panes';

const field = () => screen.getByRole('combobox', { name: 'Command, folder or name' });

/** Runs a command of the palette by its name. */
export async function command(text: string) {
  await key(listbox('Left'), 'k', { ctrlKey: true });
  await fireEvent.input(field(), { target: { value: text } });
  await fireEvent.keyDown(field(), { key: 'Enter' });
  await tick();
}

/** The answers for connecting to the host `work` (site 3, `ann@work`, home `/home/ann`) with a password. */
export const serverAnswers = {
  remote_hosts: () => [{ alias: 'work', hostName: null, user: null, port: null }],
  remote_connect: ({ secret }: { secret: string | null }) =>
    secret === null
      ? { kind: 'secretNeeded', reason: null, secret: 'password', wrong: false }
      : { kind: 'connected', site: 3, label: 'ann@work', home: '/home/ann' },
  ops_remote_mkdir: () => 'a',
};

/** Answers the Connect dialog (open) for `work` and its password question. */
export async function connectToWork() {
  await fireEvent.input(await screen.findByLabelText('Host'), { target: { value: 'work' } });
  await fireEvent.click(screen.getByRole('button', { name: 'Connect' }));
  const password = await screen.findByLabelText('Password');
  await fireEvent.input(password, { target: { value: 'pw' } });
  await fireEvent.keyDown(password, { key: 'Enter' });
}

/**
 * The left pane lists `/home/ann` (`notes.txt`) on the server `ann@work` (site 3); the right one is `/right` on this
 * computer. `extra` adds to or replaces the answers.
 */
export async function connectedServer(invoke: Mock, extra: Answers = {}) {
  const backend = await appShown(invoke, { ...serverAnswers, ...extra } as never);
  await command('connect to server');
  await connectToWork();
  await vi.waitFor(() => expect(backend.sent('remote_open')).toHaveLength(1));
  backend.listRemote('left', 3, 'ann@work', '/home/ann', [entry('notes.txt')]);
  await tick();

  return backend;
}
