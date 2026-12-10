import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { LanguageProvider } from '../context/LanguageContext';
import AdminUsersPage, { getUserStatus } from '../pages/admin/AdminUsersPage';
import type { AdminUser } from '../types';

const mocks = vi.hoisted(() => ({
  users: vi.fn(),
  resetPassword: vi.fn(),
  setEnabled: vi.fn(),
  deleteUser: vi.fn(),
  resetTraffic: vi.fn(),
  createUser: vi.fn(),
  updateUser: vi.fn(),
}));

vi.mock('../lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/api')>();
  return { ...actual, api: { admin: mocks } };
});

function user(id: string, overrides: Partial<AdminUser> = {}): AdminUser {
  return {
    id,
    username: id,
    role: 'user',
    quota_bytes: 100,
    used_bytes: 0,
    expires_at: '2099-01-01T00:00:00Z',
    enabled: true,
    language: 'en',
    telegram_id: null,
    ...overrides,
  };
}

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((res) => { resolve = res; });
  return { promise, resolve };
}

async function renderUsers() {
  mocks.users.mockResolvedValue([
    user('expired', { enabled: false, expires_at: '2000-01-01T00:00:00Z' }),
    user('exhausted', { enabled: false, used_bytes: 100 }),
    user('normal', { enabled: false }),
    user('other', { enabled: false }),
  ]);
  render(<LanguageProvider><AdminUsersPage/></LanguageProvider>);
  await waitFor(() => expect(screen.getByText('normal')).toBeInTheDocument());
}

describe('administrator user safeguards and dialog races', () => {
  it('does not treat malformed expiry as expired', () => {
    expect(getUserStatus(user('invalid', { expires_at: 'invalid' }), Date.now())).toBe('active');
    expect(getUserStatus(user('expired', { expires_at: '2000-01-01' }), Date.now())).toBe('expired');
  });

  it('disables invalid Enable actions with specific guidance and accepts fractional quota steps', async () => {
    await renderUsers();
    const unavailable = screen.getAllByRole('button', { name: /Enable unavailable:/ });
    expect(unavailable).toHaveLength(2);
    unavailable.forEach((button) => expect(button).toBeDisabled());
    expect(unavailable[0]).toHaveAttribute('title', expect.stringContaining('future expiry'));
    expect(unavailable[1]).toHaveAttribute('title', expect.stringContaining('Increase the quota'));
    fireEvent.click(screen.getByRole('button', { name: 'Create user' }));
    expect(screen.getByLabelText(/Data quota/)).toHaveAttribute('step', 'any');
  });

  it('clears reset passwords on every close and ignores stale completion state', async () => {
    const pending = deferred();
    mocks.resetPassword.mockReturnValueOnce(pending.promise).mockResolvedValue(undefined);
    await renderUsers();
    const userActions = userEvent.setup();
    await userActions.click(screen.getByRole('button', { name: 'Reset password normal' }));
    let input = screen.getByLabelText(/New password for normal/);
    await userActions.type(input, 'first-password');
    await userActions.click(screen.getByRole('button', { name: 'Cancel' }));

    await userActions.click(screen.getByRole('button', { name: 'Reset password normal' }));
    input = screen.getByLabelText(/New password for normal/);
    expect(input).toHaveValue('');
    await userActions.type(input, 'first-password');
    await userActions.click(screen.getByRole('button', { name: /^Reset password$/ }));
    await userActions.click(screen.getByRole('button', { name: 'Cancel' }));

    await userActions.click(screen.getByRole('button', { name: 'Reset password other' }));
    await act(async () => { pending.resolve(); await pending.promise; });
    expect(screen.getByRole('dialog')).toBeInTheDocument();
    expect(screen.getByLabelText(/New password for other/)).toHaveValue('');
    expect(mocks.resetPassword).toHaveBeenCalledTimes(1);
  });
});
