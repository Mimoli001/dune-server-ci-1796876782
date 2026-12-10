import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router-dom';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { LanguageProvider } from '../context/LanguageContext';
import AccountPage from '../pages/AccountPage';
import { ApiError } from '../lib/api';

const mocks = vi.hoisted(() => ({
  refresh: vi.fn(),
  updateUser: vi.fn(),
  telegramInfo: vi.fn(),
  sessions: vi.fn(),
  unlinkTelegram: vi.fn(),
  linkTelegram: vi.fn(),
}));
const auth = vi.hoisted(() => ({
  value: {
    user: {
      id: '1', username: 'person', role: 'user', quota_bytes: 0, used_bytes: 0,
      expires_at: null, enabled: true, language: 'en' as 'en' | 'fa', telegram_id: 123 as number | null,
    },
    refresh: mocks.refresh,
    updateUser: mocks.updateUser,
    logout: vi.fn(),
    clearSession: vi.fn(),
  },
}));

vi.mock('../context/AuthContext', () => ({ useAuth: () => auth.value }));
vi.mock('../lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/api')>();
  return {
    ...actual,
    api: {
      me: {
        telegramInfo: mocks.telegramInfo,
        sessions: mocks.sessions,
        unlinkTelegram: mocks.unlinkTelegram,
        linkTelegram: mocks.linkTelegram,
      },
      auth: { password: vi.fn() },
    },
  };
});

function renderAccount() {
  return render(<MemoryRouter><LanguageProvider><AccountPage/></LanguageProvider></MemoryRouter>);
}

beforeEach(() => {
  mocks.refresh.mockReset().mockResolvedValue(undefined);
  mocks.updateUser.mockClear();
  mocks.telegramInfo.mockReset().mockResolvedValue({ available: true, bot_username: 'bot', deep_link: null });
  mocks.sessions.mockReset().mockResolvedValue([]);
  mocks.unlinkTelegram.mockReset().mockResolvedValue(undefined);
  mocks.linkTelegram.mockReset().mockResolvedValue(undefined);
  auth.value.user = { ...auth.value.user, telegram_id: 123, language: 'en' };
});

describe('Telegram account workflows', () => {
  it('reports unlink success separately from a failed status refresh', async () => {
    mocks.refresh.mockRejectedValue(new ApiError('offline', 0, null, 'network_error'));
    const actions = userEvent.setup();
    renderAccount();
    await waitFor(() => expect(screen.getByRole('button', { name: 'Unlink Telegram' })).toBeEnabled());
    await actions.click(screen.getByRole('button', { name: 'Unlink Telegram' }));
    const dialog = screen.getByRole('dialog');
    await actions.click(within(dialog).getByRole('button', { name: 'Unlink Telegram' }));

    expect(await screen.findByText('Telegram account unlinked.')).toBeInTheDocument();
    expect(screen.getByText('The change succeeded, but the latest account status could not be loaded.')).toBeInTheDocument();
    expect(mocks.updateUser).toHaveBeenCalledOnce();
    expect(mocks.unlinkTelegram).toHaveBeenCalledOnce();
  });

  it('normalizes Persian digits before submitting a Telegram numeric ID', async () => {
    window.localStorage.setItem('mezd-language', 'fa');
    auth.value.user = { ...auth.value.user, telegram_id: null, language: 'fa' };
    const actions = userEvent.setup();
    renderAccount();
    const input = await screen.findByLabelText(/شناسه عددی تلگرام/);
    await waitFor(() => expect(input).toBeEnabled());
    await actions.type(input, '۱۲۳۴۵۶۷۸۹۰');
    expect(input).toHaveValue('1234567890');
    await actions.click(screen.getByRole('button', { name: 'اتصال تلگرام' }));
    await waitFor(() => expect(mocks.linkTelegram).toHaveBeenCalledWith(1234567890));
  });
});
