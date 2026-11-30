import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';

import PasswordDialog from './PasswordDialog.svelte';

function open(extra: Partial<Parameters<typeof PasswordDialog>[1]> = {}) {
  const onSubmit = vi.fn();
  render(PasswordDialog, { title: 'Password for “Work”', message: 'The server asks for a password.', busy: false, onSubmit, onCancel: vi.fn(), ...extra });

  return { onSubmit, box: () => screen.queryByRole('checkbox', { name: 'Remember password (kept in the system keychain)' }) as HTMLInputElement | null };
}

describe('PasswordDialog: remembering the password', () => {
  it('has no such choice unless it is asked to (an archive’s password is not kept)', () => {
    const { box } = open();

    expect(box()).toBeNull();
    expect(screen.queryByRole('checkbox')).toBeNull();
  });

  it('shows the choice as it is given, and the box can be ticked', async () => {
    const { box } = open({ remember: false });

    expect(box()).not.toBeChecked();
    await fireEvent.click(box()!);
    expect(box()).toBeChecked();
  });

  it('shows a choice that is already made as ticked, in the words it is given', () => {
    open({ remember: true, rememberLabel: 'Keep it' });

    expect(screen.getByRole('checkbox', { name: 'Keep it' })).toBeChecked();
  });

  it('is off while the password is checked', () => {
    open({ remember: true, busy: true });
    expect(screen.getByRole('checkbox')).toBeDisabled();
  });

  it('keeps the choice when the password is sent', async () => {
    const { box, onSubmit } = open({ remember: true });

    await fireEvent.input(screen.getByLabelText('Password'), { target: { value: 'pw' } });
    await fireEvent.keyDown(screen.getByLabelText('Password'), { key: 'Enter' });

    expect(onSubmit).toHaveBeenCalledExactlyOnceWith('pw');
    expect(box()).toBeChecked();
  });
});
