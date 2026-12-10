import { act, renderHook, waitFor } from '@testing-library/react';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { AuthProvider, useAuth } from '../context/AuthContext';
import { LanguageProvider } from '../context/LanguageContext';
import { ApiError } from '../lib/api';
import type { AuthResponse, Language } from '../types';

const mocks = vi.hoisted(() => ({
  me: vi.fn(),
  login: vi.fn(),
  logout: vi.fn(),
  language: vi.fn(),
}));

vi.mock('../lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/api')>();
  return {
    ...actual,
    api: {
      auth: { me: mocks.me, login: mocks.login, logout: mocks.logout },
      me: { language: mocks.language },
    },
  };
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function auth(language: Language = 'en', username = 'person'): AuthResponse {
  return {
    csrf_token: `csrf-${username}`,
    user: {
      id: username,
      username,
      role: 'user',
      quota_bytes: 100,
      used_bytes: 0,
      expires_at: null,
      enabled: true,
      language,
      telegram_id: null,
    },
  };
}

function wrapper({ children }: { children: ReactNode }) {
  return <LanguageProvider><AuthProvider>{children}</AuthProvider></LanguageProvider>;
}

async function renderAuthenticated() {
  mocks.me.mockResolvedValueOnce(auth());
  const view = renderHook(() => useAuth(), { wrapper });
  await waitFor(() => expect(view.result.current.loading).toBe(false));
  expect(view.result.current.user?.username).toBe('person');
  return view;
}

beforeEach(() => {
  mocks.me.mockReset();
  mocks.login.mockReset();
  mocks.logout.mockReset();
  mocks.language.mockReset();
  mocks.language.mockResolvedValue(undefined);
});

describe('authentication and language operation ordering', () => {
  it('keeps only the newest overlapping refresh response', async () => {
    const { result } = await renderAuthenticated();
    const older = deferred<AuthResponse>();
    const newer = deferred<AuthResponse>();
    mocks.me.mockImplementationOnce(() => older.promise).mockImplementationOnce(() => newer.promise);
    let olderRefresh!: Promise<void>;
    let newerRefresh!: Promise<void>;
    act(() => {
      olderRefresh = result.current.refresh();
      newerRefresh = result.current.refresh();
    });

    await act(async () => { newer.resolve(auth('en', 'newest')); await newerRefresh; });
    await act(async () => { older.resolve(auth('fa', 'stale')); await olderRefresh; });
    expect(result.current.user?.username).toBe('newest');
    expect(result.current.user?.language).toBe('en');
  });

  it('serializes language writes and reconciles the final optimistic choice', async () => {
    const { result } = await renderAuthenticated();
    const first = deferred<void>();
    const second = deferred<void>();
    mocks.language.mockImplementationOnce(() => first.promise).mockImplementationOnce(() => second.promise);
    let persian!: Promise<void>;
    let english!: Promise<void>;
    act(() => {
      persian = result.current.changeLanguage('fa');
      english = result.current.changeLanguage('en');
      void persian.catch(() => undefined);
      void english.catch(() => undefined);
    });
    expect(result.current.user?.language).toBe('en');
    await waitFor(() => expect(mocks.language).toHaveBeenCalledTimes(1));
    expect(mocks.language).toHaveBeenNthCalledWith(1, 'fa');

    await act(async () => { first.resolve(); await Promise.resolve(); });
    await waitFor(() => expect(mocks.language).toHaveBeenNthCalledWith(2, 'en'));
    await act(async () => { second.resolve(); await Promise.all([persian, english]); });
    expect(result.current.user?.language).toBe('en');
  });

  it('rolls a failed latest preference back to the last server-confirmed value', async () => {
    const { result } = await renderAuthenticated();
    mocks.language.mockRejectedValueOnce(new ApiError('offline', 0, null, 'network_error'));
    let change!: Promise<void>;
    act(() => { change = result.current.changeLanguage('fa'); });
    await act(async () => { await change.catch(() => undefined); });
    expect(result.current.user?.language).toBe('en');
  });

  it('treats startup 401 as signed out but retries a server failure', async () => {
    mocks.me.mockRejectedValueOnce(new ApiError('Authentication is required', 401, null, 'unauthorized'));
    const signedOut = renderHook(() => useAuth(), { wrapper });
    await waitFor(() => expect(signedOut.result.current.loading).toBe(false));
    expect(signedOut.result.current.startupError).toBeNull();
    expect(signedOut.result.current.user).toBeNull();
    signedOut.unmount();

    mocks.me.mockRejectedValueOnce(new ApiError('Internal', 500, null, 'internal_error'));
    const retryable = renderHook(() => useAuth(), { wrapper });
    await waitFor(() => expect(retryable.result.current.startupError).toBeInstanceOf(ApiError));
    expect(retryable.result.current.loading).toBe(false);
    mocks.me.mockResolvedValueOnce(auth());
    await act(async () => { await retryable.result.current.retryStartup(); });
    expect(retryable.result.current.startupError).toBeNull();
    expect(retryable.result.current.user?.username).toBe('person');
  });
});
