import type { Language } from '../types';
import { ApiError } from './api';

export type Translate = (key: string, values?: Record<string, string | number>) => string;

const fallbackTranslations: Record<string, string> = {
  'errors.network': 'Network request failed. Check your connection and try again.',
  'errors.sessionExpired': 'Your session has expired. Sign in again.',
  'errors.forbidden': 'You do not have permission to perform this action.',
  'errors.notFound': 'The requested resource was not found.',
  'errors.rateLimited': 'Too many attempts. Try again in {seconds} seconds.',
  'errors.server': 'The server could not complete the request. Try again.',
  'errors.unknown': 'Something went wrong. Please try again.',
};

export function formatBytes(value: number | null | undefined, language: Language = 'en', precision = 1) {
  const bytes = Math.max(0, Number(value) || 0);
  if (bytes === 0) return `0 ${language === 'fa' ? 'بایت' : 'B'}`;
  const units = language === 'fa'
    ? ['بایت', 'کیلوبایت', 'مگابایت', 'گیگابایت', 'ترابایت', 'پتابایت']
    : ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  const index = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
  const amount = bytes / 1024 ** index;
  return `${new Intl.NumberFormat(language === 'fa' ? 'fa-IR' : 'en-US', {
    maximumFractionDigits: index === 0 ? 0 : precision,
  }).format(amount)} ${units[index]}`;
}

export function formatNumber(value: number, language: Language = 'en') {
  return new Intl.NumberFormat(language === 'fa' ? 'fa-IR' : 'en-US').format(value || 0);
}

export function formatDate(value: string | null | undefined, language: Language = 'en', withTime = false) {
  if (!value) return language === 'fa' ? 'بدون محدودیت' : 'No expiry';
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return language === 'fa' ? 'نامشخص' : 'Unknown';
  return new Intl.DateTimeFormat(language === 'fa' ? 'fa-IR' : 'en-US', {
    year: 'numeric', month: 'short', day: 'numeric',
    ...(withTime ? { hour: '2-digit', minute: '2-digit' } : {}),
  }).format(date);
}

export function relativeTime(value: string | null | undefined, language: Language = 'en') {
  if (!value) return '—';
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return language === 'fa' ? 'نامشخص' : 'Unknown';
  const diff = date.getTime() - Date.now();
  const abs = Math.abs(diff);
  const unit = abs > 86_400_000 ? 'day' : abs > 3_600_000 ? 'hour' : 'minute';
  const divisor = unit === 'day' ? 86_400_000 : unit === 'hour' ? 3_600_000 : 60_000;
  return new Intl.RelativeTimeFormat(language === 'fa' ? 'fa' : 'en', { numeric: 'auto' })
    .format(Math.round(diff / divisor), unit);
}

export function clampPercent(used: number, total: number) {
  if (!total || total <= 0) return 0;
  return Math.min(100, Math.max(0, (used / total) * 100));
}

export function toDateTimeLocal(value?: string | null) {
  if (!value) return '';
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return '';
  const offset = date.getTimezoneOffset() * 60_000;
  return new Date(date.getTime() - offset).toISOString().slice(0, 16);
}

export function fromDateTimeLocal(value: string) {
  return value ? new Date(value).toISOString() : null;
}

export function errorMessage(error: unknown, translate?: Translate) {
  const t: Translate = translate || ((key, values) => {
    let text = fallbackTranslations[key] || fallbackTranslations['errors.unknown'];
    Object.entries(values || {}).forEach(([name, value]) => {
      text = text.replaceAll(`{${name}}`, String(value));
    });
    return text;
  });
  if (error instanceof ApiError) {
    if (error.status === 0 || error.code === 'network_error') return t('errors.network');
    if (error.status === 401 || error.code === 'unauthorized') return t('errors.sessionExpired');
    if (error.code === 'rate_limited' || error.status === 429) {
      return t('errors.rateLimited', { seconds: error.retryAfterSeconds ?? 1 });
    }
    if (error.code === 'forbidden' || error.status === 403) return t('errors.forbidden');
    if (error.code === 'not_found' || error.status === 404) return t('errors.notFound');
    if (error.status >= 500 || ['internal_error', 'upstream_error'].includes(error.code || '')) return t('errors.server');
    if (error.message) return error.message;
  }
  if (error instanceof Error && error.message) return error.message;
  return t('errors.unknown');
}

/** Convert Persian and Arabic-Indic digits before validating numeric identifiers. */
export function normalizeNumericInput(value: string) {
  return value
    .replace(/[۰-۹]/g, (digit) => String('۰۱۲۳۴۵۶۷۸۹'.indexOf(digit)))
    .replace(/[٠-٩]/g, (digit) => String('٠١٢٣٤٥٦٧٨٩'.indexOf(digit)))
    .replace(/\D/g, '');
}
