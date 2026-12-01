import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';

import { IpcFailure } from '$lib/ipc/transport';
import type { IpcErrorCode } from '$lib/ipc/bindings/IpcErrorCode';

import { opsBackend } from '../../../tests/ops';
import OpDialog from './OpDialog.svelte';
import type { OpRequest } from './targets';

const REFUSAL = 'This server does not tell the exact size and time of a file, so items cannot be moved to or from it. They can be copied.';

const download = (move: boolean): OpRequest => ({
  kind: 'remote',
  move,
  from: { kind: 'remote', site: 3, dir: '/srv' },
  to: { kind: 'folder', path: '/work' },
  names: ['a.txt', 'b.txt'],
  shown: '/work',
});

/** The dialog for `request`, whose first ops_remote call is refused with `code` and the rest work. */
function open(request: OpRequest, code: IpcErrorCode = 'copyOnly') {
  let refused = false;
  const ops_remote = async () => {
    if (!refused) {
      refused = true;
      throw new IpcFailure({ code, message: code === 'copyOnly' ? REFUSAL : 'The server is busy.' });
    }
  };
  const backend = opsBackend({ ops_remote });
  const onDone = vi.fn();
  render(OpDialog, { request, ipc: backend.ipc, onClose: vi.fn(), onDone });
  return { ...backend, onDone };
}

async function startIt() {
  await fireEvent.click(screen.getByRole('button', { name: /^(Move|Copy)$/ }));
  await screen.findByRole('alert');
}

describe('OpDialog Copy instead', () => {
  it('is offered for a server move refused as copy only, with the refusal', async () => {
    open(download(true));
    expect(screen.queryByRole('button', { name: 'Copy instead' })).not.toBeInTheDocument();

    await startIt();

    expect(screen.getByRole('alert')).toHaveTextContent(REFUSAL);
    expect(screen.getByRole('button', { name: 'Copy instead' })).toBeEnabled();
  });

  it('asks for the same items and target as a copy, keeping the verify choice', async () => {
    const { invoke, onDone } = open(download(true));
    await fireEvent.click(screen.getByRole('checkbox', { name: 'Verify after move' }));
    await startIt();

    await fireEvent.click(screen.getByRole('button', { name: 'Copy instead' }));

    await vi.waitFor(() => expect(onDone).toHaveBeenCalledOnce());
    const calls = invoke.mock.calls.filter(([name]) => name === 'ops_remote').map(([, args]) => args);
    const same = { from: { kind: 'remote', site: 3, dir: '/srv' }, to: { kind: 'folder', path: '/work' }, names: ['a.txt', 'b.txt'], verify: true };
    expect(calls).toEqual([{ kind: 'move', ...same }, { kind: 'copy', ...same }]);
    expect(screen.queryByRole('button', { name: 'Copy instead' })).not.toBeInTheDocument();
  });

  it('is not offered for another refusal of a server move', async () => {
    open(download(true), 'busy');

    await startIt();

    expect(screen.getByRole('alert')).toHaveTextContent('The server is busy.');
    expect(screen.queryByRole('button', { name: 'Copy instead' })).not.toBeInTheDocument();
  });

  it('is not offered for a server copy, which was not a move', async () => {
    open(download(false));

    await startIt();

    expect(screen.queryByRole('button', { name: 'Copy instead' })).not.toBeInTheDocument();
  });

  it('is not offered for a move on this computer, whatever the refusal', async () => {
    const refuse = async () => {
      throw new IpcFailure({ code: 'copyOnly', message: REFUSAL });
    };
    const backend = opsBackend({ ops_start: refuse });
    render(OpDialog, { request: { kind: 'move', from: '/work', names: ['a'], to: '/x' }, ipc: backend.ipc, onClose: vi.fn(), onDone: vi.fn() });

    await startIt();

    expect(screen.queryByRole('button', { name: 'Copy instead' })).not.toBeInTheDocument();
  });
});
