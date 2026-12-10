import type {
  AdminOverview,
  AdminUser,
  AiChatResponse,
  AuditEntry,
  AuthResponse,
  Configs,
  DomainUsage,
  Incident,
  Language,
  SessionInfo,
  Tunnel,
  Usage,
  User,
  UserId,
} from '../types';

const API_BASE = (import.meta.env.VITE_API_BASE_URL || '/api/v1').replace(/\/$/, '');
let csrfToken = '';

export class ApiError extends Error {
  status: number;
  payload: unknown;
  code?: string;
  retryAfterSeconds?: number;

  constructor(message: string, status: number, payload: unknown = null, code?: string, retryAfterSeconds?: number) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.payload = payload;
    this.code = code;
    this.retryAfterSeconds = retryAfterSeconds;
  }

  get unavailable() {
    return [405, 501].includes(this.status);
  }
}

interface RequestOptions extends Omit<RequestInit, 'body'> {
  body?: unknown;
}

export function setCsrfToken(token: string) {
  csrfToken = token || '';
}

function retryAfterSeconds(value: string | null): number | undefined {
  if (!value) return undefined;
  const seconds = Number(value);
  if (Number.isFinite(seconds) && seconds >= 0) return Math.ceil(seconds);
  const date = Date.parse(value);
  return Number.isFinite(date) ? Math.max(0, Math.ceil((date - Date.now()) / 1000)) : undefined;
}

function errorDetails(payload: unknown): { message?: string; code?: string } {
  if (!payload || typeof payload !== 'object') return {};
  const data = payload as {
    message?: unknown;
    code?: unknown;
    error?: unknown;
    detail?: unknown;
  };
  const nested = data.error && typeof data.error === 'object'
    ? data.error as { message?: unknown; code?: unknown }
    : null;
  const message = [data.message, nested?.message, typeof data.error === 'string' ? data.error : undefined, data.detail]
    .find((value): value is string => typeof value === 'string' && value.length > 0);
  const code = [nested?.code, data.code]
    .find((value): value is string => typeof value === 'string' && value.length > 0);
  return { message, code };
}

async function request<T>(path: string, options: RequestOptions = {}): Promise<T> {
  const method = (options.method || 'GET').toUpperCase();
  const headers = new Headers(options.headers);
  headers.set('Accept', 'application/json');
  if (options.body !== undefined) headers.set('Content-Type', 'application/json');
  if (!['GET', 'HEAD', 'OPTIONS'].includes(method) && csrfToken) {
    headers.set('X-CSRF-Token', csrfToken);
  }

  let response: Response;
  try {
    response = await fetch(`${API_BASE}${path}`, {
      ...options,
      method,
      headers,
      credentials: 'same-origin',
      body: options.body === undefined ? undefined : JSON.stringify(options.body),
    });
  } catch {
    throw new ApiError('Network request failed. Check your connection and try again.', 0, null, 'network_error');
  }

  const contentType = response.headers.get('content-type') || '';
  const payload = response.status === 204
    ? null
    : contentType.includes('application/json')
      ? await response.json().catch(() => null)
      : await response.text().catch(() => '');

  if (!response.ok) {
    const details = errorDetails(payload);
    const message = details.message || `Request failed (${response.status})`;
    if (response.status === 401 && path !== '/auth/login' && path !== '/auth/me') {
      window.dispatchEvent(new Event('mezd:unauthorized'));
    }
    throw new ApiError(
      message,
      response.status,
      payload,
      details.code || (response.status === 401 ? 'unauthorized' : undefined),
      retryAfterSeconds(response.headers.get('retry-after')),
    );
  }
  return payload as T;
}

export const api = {
  auth: {
    me: () => request<AuthResponse>('/auth/me'),
    login: (username: string, password: string) => request<AuthResponse>('/auth/login', {
      method: 'POST',
      body: { username, password },
    }),
    logout: () => request<void>('/auth/logout', { method: 'POST' }),
    password: (current_password: string, new_password: string) => request<void>('/auth/password', {
      method: 'POST', body: { current_password, new_password },
    }),
  },
  me: {
    usage: () => request<Usage>('/me/usage'),
    configs: () => request<Configs>('/me/configs'),
    domains: async () => {
      const result = await request<{ domains: DomainUsage[] }>('/me/domains');
      return result.domains || [];
    },
    language: (language: Language) => request<void>('/me/language', { method: 'POST', body: { language } }),
    sessions: async () => {
      const result = await request<{ sessions: SessionInfo[] }>('/me/sessions');
      return result.sessions || [];
    },
    revokeSession: (id: string) => request<void>(`/me/sessions/${id}`, { method: 'DELETE' }),
    revokeOtherSessions: () => request<void>('/me/sessions/revoke-others', { method: 'POST' }),
    telegramInfo: () => request<{ available: boolean; bot_username: string; deep_link: string | null }>('/me/telegram/info'),
    linkTelegram: (telegram_id: number) => request<void>('/me/telegram/link', {
      method: 'POST', body: { telegram_id },
    }),
    unlinkTelegram: () => request<void>('/me/telegram/unlink', { method: 'POST' }),
  },
  admin: {
    overview: () => request<AdminOverview>('/admin/overview'),
    users: async () => {
      const result = await request<AdminUser[] | { users: AdminUser[] }>('/admin/users');
      return Array.isArray(result) ? result : result.users || [];
    },
    createUser: async (data: Partial<AdminUser> & { password?: string }) => {
      const result = await request<{ user: AdminUser }>('/admin/users', { method: 'POST', body: data });
      return result.user;
    },
    updateUser: async (id: UserId, data: Partial<AdminUser>) => {
      const result = await request<{ user: AdminUser }>(`/admin/users/${id}`, { method: 'PATCH', body: data });
      return result.user;
    },
    deleteUser: (id: UserId) => request<void>(`/admin/users/${id}`, { method: 'DELETE' }),
    resetPassword: (id: UserId, password: string) => request<void>(`/admin/users/${id}/password`, {
      method: 'POST', body: { new_password: password },
    }),
    setEnabled: (id: UserId, enabled: boolean) => request<void>(`/admin/users/${id}/${enabled ? 'enable' : 'disable'}`, {
      method: 'POST',
    }),
    resetTraffic: (id: UserId) => request<void>(`/admin/users/${id}/reset-traffic`, { method: 'POST' }),
    tunnels: async () => {
      const result = await request<Tunnel[] | { tunnels: Tunnel[] }>('/admin/tunnels');
      return Array.isArray(result) ? result : result.tunnels || [];
    },
    incidents: async () => {
      const result = await request<Incident[] | { incidents: Incident[] }>('/admin/incidents');
      return Array.isArray(result) ? result : result.incidents || [];
    },
    audit: async () => {
      const result = await request<{ audit: AuditEntry[] }>('/admin/audit');
      return result.audit || [];
    },
    chat: (message: string, language: Language, conversation_id?: string) => request<AiChatResponse>('/admin/ai/chat', {
      method: 'POST', body: { message, language, conversation_id },
    }),
  },
};

export function userFromAuth(auth: AuthResponse): User {
  setCsrfToken(auth.csrf_token);
  return auth.user;
}
