import { afterEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError } from '../lib/api';
import { errorMessage, formatDate, normalizeNumericInput } from '../lib/format';

const translations: Record<string, string> = {
  'errors.rateLimited': 'بعد از {seconds} ثانیه تلاش کنید',
  'errors.network': 'خطای شبکه',
  'errors.unknown': 'خطای نامشخص',
};
const t = (key: string, values?: Record<string, string | number>) => Object.entries(values || {})
  .reduce((text, [name, value]) => text.replaceAll(`{${name}}`, String(value)), translations[key] || key);

afterEach(() => vi.unstubAllGlobals());

describe('localized formatting and API errors', () => {
  it('normalizes Persian and Arabic-Indic Telegram digits', () => {
    expect(normalizeNumericInput(' ۱۲۳۴۵۶۷۸۹۰ ')).toBe('1234567890');
    expect(normalizeNumericInput('١٢٣-٤٥٦')).toBe('123456');
  });

  it('uses Unknown rather than displaying an invalid expiry', () => {
    expect(formatDate('not-a-date', 'en')).toBe('Unknown');
    expect(formatDate('not-a-date', 'fa')).toBe('نامشخص');
  });

  it('preserves nested error.code and Retry-After seconds', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response(JSON.stringify({
      error: { code: 'rate_limited', message: 'Too many attempts' },
    }), { status: 429, headers: { 'content-type': 'application/json', 'retry-after': '17' } })));

    const error = await api.me.usage().catch((reason: unknown) => reason);
    expect(error).toBeInstanceOf(ApiError);
    expect(error).toMatchObject({ code: 'rate_limited', status: 429, retryAfterSeconds: 17 });
    expect(errorMessage(error, t)).toBe('بعد از 17 ثانیه تلاش کنید');
  });

  it('distinguishes network failures and localizes their fallback', async () => {
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new TypeError('offline')));
    const error = await api.auth.me().catch((reason: unknown) => reason);
    expect(error).toMatchObject({ code: 'network_error', status: 0 });
    expect(errorMessage(error, t)).toBe('خطای شبکه');
    expect(errorMessage(null, t)).toBe('خطای نامشخص');
  });
});
