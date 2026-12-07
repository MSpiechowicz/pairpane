import { fireEvent, screen, within } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('$lib/ipc/client', () => ({ ipc: { invoke } }));

import { keymap } from '$lib/shell/keymap.svelte';

import { appShown, key, listbox, pane } from '../tests/app';

const left = () => pane('Left pane');
const option = (name: RegExp) => within(left()).getByRole('option', { name });
const selected = () => within(left()).queryAllByRole('option', { selected: true });

async function choose(menu: string, name: string | RegExp) {
  await fireEvent.click(screen.getByRole('button', { name: menu }));
  await fireEvent.click(screen.getByRole('menuitem', { name }));
}

const notice = () => screen.findByRole('region', { name: 'Notice' });

beforeEach(() => {
  invoke.mockReset();
  window.localStorage.clear();
  keymap.resetAll();
});

describe('the Mark menu', () => {
  it('Select all selects every entry and Unselect all clears them; the menu closes', async () => {
    await appShown(invoke);

    await choose('Mark', /^Select all/);

    expect(screen.queryByRole('menu')).not.toBeInTheDocument();
    expect(selected()).toHaveLength(3);

    await choose('Mark', 'Unselect all');

    expect(selected()).toHaveLength(0);
  });

  it('Invert selection inverts the files and leaves the folders', async () => {
    await appShown(invoke);

    await choose('Mark', /^Invert selection/);

    expect(selected().map((row) => row.textContent)).toEqual([expect.stringContaining('a'), expect.stringContaining('b')]);
    expect(option(/^sub/)).toHaveAttribute('aria-selected', 'false');
  });

  it('Select by pattern… asks for a mask, focused with * selected; the mask picks only b.txt', async () => {
    await appShown(invoke);

    await choose('Mark', /^Select by pattern/);

    const field = within(left()).getByRole('textbox', { name: 'Select:' });
    await vi.waitFor(() => expect(field).toHaveFocus());
    expect((field as HTMLInputElement).selectionStart).toBe(0);
    expect((field as HTMLInputElement).selectionEnd).toBe(1);

    await fireEvent.input(field, { target: { value: '*.txt' } });
    await key(field, 'Enter');

    expect(selected()).toHaveLength(1);
    expect(option(/^b/)).toHaveAttribute('aria-selected', 'true');
  });

  it('Compare folders in Commands does the same as the ⇆ Compare button', async () => {
    await appShown(invoke);

    await choose('Commands', 'Compare folders');

    expect(await notice()).toHaveTextContent('3 only on the left, 1 only on the right.');
    expect(screen.queryByRole('menu')).not.toBeInTheDocument();
  });
});

describe('the palette', () => {
  it('Select by pattern… keeps its prompt open', async () => {
    await appShown(invoke);
    // The palette gives the focus back to the list when it closes: that must not cancel the prompt.
    listbox('Left').focus();
    expect(listbox('Left')).toHaveFocus();
    await key(listbox('Left'), 'k', { ctrlKey: true });
    const field = screen.getByRole('combobox', { name: 'Command, folder or name' });

    await fireEvent.input(field, { target: { value: 'select by pattern' } });
    await fireEvent.keyDown(field, { key: 'Enter' });

    const mask = await within(left()).findByRole('textbox', { name: 'Select:' });
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(mask).toBeInTheDocument();
    expect(mask).toHaveFocus();
  });
});

describe('Σ Sizes and Calculate folder sizes', () => {
  it('Σ Sizes measures the visible folders of the active pane', async () => {
    const backend = await appShown(invoke);

    await fireEvent.click(screen.getByRole('button', { name: 'Σ Sizes' }));

    expect(backend.sent('pane_folder_size')).toMatchObject([{ pane: 'left', path: '/left', name: 'sub' }]);
  });

  it('the Commands menu does the same', async () => {
    const backend = await appShown(invoke);

    await choose('Commands', 'Calculate folder sizes');

    expect(backend.sent('pane_folder_size')).toMatchObject([{ pane: 'left', path: '/left', name: 'sub' }]);
  });
});

describe('the Commands menu', () => {
  it('Transfers toggles the panel', async () => {
    await appShown(invoke);

    await choose('Commands', /^Transfers/);
    expect(screen.getByRole('region', { name: 'Transfers' })).toBeInTheDocument();

    await choose('Commands', /^Transfers/);
    expect(screen.queryByRole('region', { name: 'Transfers' })).not.toBeInTheDocument();
  });
});

describe('the Net menu', () => {
  it('Disconnect from the server on a pane on disk says so', async () => {
    await appShown(invoke);

    await choose('Net', 'Disconnect from the server');

    expect(await notice()).toHaveTextContent('This pane is not on a server.');
  });

  it('Connect to server… opens the connect dialog', async () => {
    await appShown(invoke, { remote_hosts: () => [] });

    await choose('Net', 'Connect to server…');

    expect(await screen.findByRole('dialog', { name: 'Connect to server' })).toBeInTheDocument();
  });
});

describe('the menus as popups', () => {
  it('opening one closes another, and Escape and a click outside close it', async () => {
    await appShown(invoke);
    const mark = screen.getByRole('button', { name: 'Mark' });
    const net = screen.getByRole('button', { name: 'Net' });
    expect(mark).toHaveAttribute('aria-haspopup', 'menu');

    await fireEvent.click(mark);
    expect(mark).toHaveAttribute('aria-expanded', 'true');
    await fireEvent.click(net);
    expect(mark).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getAllByRole('menu')).toHaveLength(1);

    await key(window, 'Escape');
    expect(screen.queryByRole('menu')).not.toBeInTheDocument();

    await fireEvent.click(net);
    await fireEvent.click(document.body);
    expect(screen.queryByRole('menu')).not.toBeInTheDocument();
  });
});
