import type { Language } from '../types';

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
  if (Number.isNaN(date.getTime())) return value;
  return new Intl.DateTimeFormat(language === 'fa' ? 'fa-IR' : 'en-US', {
    year: 'numeric', month: 'short', day: 'numeric',
    ...(withTime ? { hour: '2-digit', minute: '2-digit' } : {}),
  }).format(date);
}

export function relativeTime(value: string | null | undefined, language: Language = 'en') {
  if (!value) return '—';
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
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

export function errorMessage(error: unknown) {
  return error instanceof Error ? error.message : 'Something went wrong. Please try again.';
}
