import { useEffect, useMemo, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { Icon } from '../../components/Icon';
import { Button, Card, ConfirmDialog, EmptyState, ErrorState, FormField, IconButton, Input, LoadingBlock, Modal, Notice, PageHeader, PasswordInput, ProgressBar, StatusBadge } from '../../components/ui';
import { useLanguage } from '../../context/LanguageContext';
import { useRemoteData } from '../../hooks/useRemoteData';
import { useMinuteTicker } from '../../hooks/useMinuteTicker';
import { api } from '../../lib/api';
import { clampPercent, errorMessage, formatBytes, formatDate, formatNumber, fromDateTimeLocal, toDateTimeLocal } from '../../lib/format';
import type { AdminUser, Language } from '../../types';

type UserStatus = 'active' | 'disabled' | 'expired' | 'exhausted';
type ConfirmationType = 'delete' | 'disable' | 'enable' | 'reset';
type Confirmation = { id: number; type: ConfirmationType; user: AdminUser; loading: boolean; error: string } | null;
type PasswordDialog = { id: number; user: AdminUser; value: string; loading: boolean; error: string } | null;

export function getUserStatus(user: AdminUser, now: number): UserStatus {
  const expiry = user.expires_at ? new Date(user.expires_at).getTime() : null;
  if (expiry !== null && Number.isFinite(expiry) && expiry <= now) return 'expired';
  if (user.quota_bytes > 0 && user.used_bytes >= user.quota_bytes) return 'exhausted';
  if (!user.enabled) return 'disabled';
  return 'active';
}

function enableGuidance(user: AdminUser, now: number, t: (key: string) => string) {
  if (user.enabled) return '';
  const status = getUserStatus(user, now);
  if (status === 'expired') return t('users.enableExpiredHint');
  if (status === 'exhausted') return t('users.enableExhaustedHint');
  return '';
}

function UserForm({ formId, user, onClose, onSaved }: { formId: number; user?: AdminUser; onClose: () => void; onSaved: (formId: number, message: string) => void }) {
  const { t } = useLanguage();
  const [username, setUsername] = useState(user?.username || '');
  const [password, setPassword] = useState('');
  const [quotaGb, setQuotaGb] = useState(user ? String(user.quota_bytes / 1024 ** 3) : '50');
  const [expiry, setExpiry] = useState(toDateTimeLocal(user?.expires_at));
  const [language, setLanguage] = useState<Language>(user?.language || 'en');
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  const mounted = useRef(true);
  useEffect(() => () => { mounted.current = false; }, []);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setError('');
    const quota = Number(quotaGb);
    if (!Number.isFinite(quota) || quota < 0) { setError(t('users.quotaHint')); return; }
    const payload = { quota_bytes: Math.round(quota * 1024 ** 3), expires_at: fromDateTimeLocal(expiry), language };
    setLoading(true);
    try {
      if (user) await api.admin.updateUser(user.id, payload);
      else await api.admin.createUser({ ...payload, username: username.trim(), password });
      if (mounted.current) onSaved(formId, t(user ? 'users.updated' : 'users.created'));
    } catch (reason) {
      if (mounted.current) setError(errorMessage(reason, t));
    } finally {
      if (mounted.current) setLoading(false);
    }
  };

  return <Modal title={user ? t('users.editTitle', { name: user.username }) : t('users.createTitle')} description={user ? t('users.editText') : t('users.createText')} onClose={onClose} footer={<><Button variant="secondary" onClick={onClose}>{t('common.cancel')}</Button><Button type="submit" form="user-form" loading={loading}>{user ? t('common.save') : t('common.create')}</Button></>}>
    <form id="user-form" onSubmit={submit} className="modal-form">
      {error && <Notice tone="error">{error}</Notice>}
      <FormField label={t('users.username')} htmlFor="user-name" hint={t('users.usernameHint')} required><Input id="user-name" value={username} onChange={(event) => setUsername(event.target.value)} required minLength={3} maxLength={32} pattern="[A-Za-z0-9][A-Za-z0-9_.-]*" disabled={!!user} autoComplete="off"/></FormField>
      {!user && <FormField label={t('users.password')} htmlFor="user-password" required><PasswordInput id="user-password" value={password} onChange={(event) => setPassword(event.target.value)} required minLength={12} maxLength={128} autoComplete="new-password"/></FormField>}
      <div className="form-row"><FormField label={t('users.quota')} htmlFor="user-quota" hint={t('users.quotaHint')} required><Input id="user-quota" type="number" dir="ltr" min="0" step="any" value={quotaGb} onChange={(event) => setQuotaGb(event.target.value)} required/></FormField><FormField label={t('users.expiryDate')} htmlFor="user-expiry" hint={t('users.expiryHint')}><Input id="user-expiry" type="datetime-local" value={expiry} onChange={(event) => setExpiry(event.target.value)} required/></FormField></div>
      <FormField label={t('users.language')} htmlFor="user-language"><select id="user-language" className="form-input" value={language} onChange={(event) => setLanguage(event.target.value as Language)}><option value="en">{t('users.english')}</option><option value="fa">{t('users.persian')}</option></select></FormField>
    </form>
  </Modal>;
}

export default function AdminUsersPage() {
  const { t, language } = useLanguage();
  const { data: users, loading, error, reload } = useRemoteData(api.admin.users);
  const now = useMinuteTicker();
  const [search, setSearch] = useState('');
  const [status, setStatus] = useState<'all' | UserStatus>('all');
  const [form, setForm] = useState<{ id: number; user?: AdminUser } | null>(null);
  const [confirmation, setConfirmation] = useState<Confirmation>(null);
  const [passwordDialog, setPasswordDialog] = useState<PasswordDialog>(null);
  const [success, setSuccess] = useState('');
  const dialogId = useRef(0);

  const filtered = useMemo(() => (users || []).filter((user) => {
    const matchesSearch = user.username.toLowerCase().includes(search.trim().toLowerCase());
    return matchesSearch && (status === 'all' || getUserStatus(user, now) === status);
  }), [users, search, status, now]);

  const openConfirmation = (type: ConfirmationType, user: AdminUser) => {
    if (type === 'enable' && enableGuidance(user, now, t)) return;
    setConfirmation({ id: ++dialogId.current, type, user, loading: false, error: '' });
  };
  const saved = (completedFormId: number, message: string) => {
    setForm((current) => current?.id === completedFormId ? null : current);
    setSuccess(message);
    reload();
  };
  const confirmAction = async () => {
    const operation = confirmation;
    if (!operation || operation.loading) return;
    const guidance = operation.type === 'enable' ? enableGuidance(operation.user, now, t) : '';
    if (guidance) {
      setConfirmation((current) => current?.id === operation.id ? { ...current, error: guidance } : current);
      return;
    }
    setConfirmation((current) => current?.id === operation.id ? { ...current, loading: true, error: '' } : current);
    const { id, type, user } = operation;
    try {
      if (type === 'delete') await api.admin.deleteUser(user.id);
      else if (type === 'reset') await api.admin.resetTraffic(user.id);
      else await api.admin.setEnabled(user.id, type === 'enable');
      setConfirmation((current) => {
        if (current?.id !== id) return current;
        setSuccess(t(type === 'delete' ? 'users.deleted' : type === 'reset' ? 'users.trafficReset' : type === 'enable' ? 'users.enabledSuccess' : 'users.disabledSuccess'));
        return null;
      });
      reload();
    } catch (reason) {
      setConfirmation((current) => current?.id === id ? { ...current, loading: false, error: errorMessage(reason, t) } : current);
    }
  };
  const closePassword = () => setPasswordDialog(null);
  const resetPassword = async (event: FormEvent) => {
    event.preventDefault();
    const operation = passwordDialog;
    if (!operation || operation.loading) return;
    setPasswordDialog((current) => current?.id === operation.id ? { ...current, loading: true, error: '' } : current);
    const { id, user, value } = operation;
    try {
      await api.admin.resetPassword(user.id, value);
      setPasswordDialog((current) => {
        if (current?.id !== id) return current;
        setSuccess(t('users.passwordUpdated'));
        return null;
      });
    } catch (reason) {
      setPasswordDialog((current) => current?.id === id ? { ...current, loading: false, error: errorMessage(reason, t) } : current);
    }
  };
  const openPassword = (user: AdminUser) => {
    setPasswordDialog({ id: ++dialogId.current, user, value: '', loading: false, error: '' });
  };

  const confirmationCopy = confirmation ? {
    delete: { title: t('users.deleteTitle', { name: confirmation.user.username }), text: t('users.deleteText'), label: t('common.delete') },
    disable: { title: t('users.disableTitle', { name: confirmation.user.username }), text: t('users.disableText'), label: t('common.confirm') },
    enable: { title: t('users.enableTitle', { name: confirmation.user.username }), text: t('users.enableText'), label: t('common.confirm') },
    reset: { title: t('users.resetTitle', { name: confirmation.user.username }), text: t('users.resetText'), label: t('users.resetTraffic') },
  }[confirmation.type] : null;

  return <div className="page users-page">
    <PageHeader eyebrow={t('users.eyebrow')} title={t('users.title')} subtitle={t('users.subtitle')} actions={<Button icon="plus" onClick={() => setForm({ id: ++dialogId.current })}>{t('common.create')}</Button>}/>
    {success && <Notice tone="success" onClose={() => setSuccess('')}>{success}</Notice>}
    <Card className="users-card">
      <div className="table-toolbar"><div className="search-input"><Icon name="search" size={18}/><Input value={search} onChange={(event) => setSearch(event.target.value)} placeholder={t('users.searchPlaceholder')} aria-label={t('common.search')}/></div><select className="form-input status-filter" value={status} onChange={(event) => setStatus(event.target.value as 'all' | UserStatus)} aria-label={t('common.status')}><option value="all">{t('users.allStatuses')}</option><option value="active">{t('common.active')}</option><option value="disabled">{t('common.disabled')}</option><option value="expired">{t('common.expired')}</option><option value="exhausted">{t('common.exhausted')}</option></select><span className="result-count">{t('users.resultCount', { count: formatNumber(filtered.length, language) })}{(users?.length || 0) >= 1000 ? ` · ${t('users.latestLimit')}` : ''}</span><IconButton icon="refresh" label={loading ? t('common.refreshing') : t('common.refresh')} onClick={reload} disabled={loading}/></div>
      {error ? <ErrorState error={error} onRetry={reload}/> : loading && !users ? <LoadingBlock rows={6}/> : filtered.length === 0 ? <EmptyState icon="users" title={users?.length ? t('common.noResults') : t('users.empty')} text={users?.length ? undefined : t('users.emptyText')}/> : <div className="table-scroll"><table className="data-table users-table"><thead><tr><th>{t('users.username')}</th><th>{t('common.status')}</th><th>{t('users.usage')}</th><th>{t('users.expiry')}</th><th>{t('users.telegram')}</th><th><span className="sr-only">{t('common.actions')}</span></th></tr></thead><tbody>{filtered.map((user) => {
        const userStatus = getUserStatus(user, now);
        const percent = clampPercent(user.used_bytes, user.quota_bytes);
        const guidance = enableGuidance(user, now, t);
        const enableReason = userStatus === 'expired' ? t('common.expired') : t('common.exhausted');
        return <tr key={user.id}><td data-label={t('users.username')}><div className="table-user"><span className="avatar small">{user.username.slice(0, 1).toUpperCase()}</span><div><strong>{user.username}</strong><span>{t(user.role === 'admin' ? 'common.admin' : 'common.user')} · {t('common.id')} {user.id}</span></div></div></td><td data-label={t('common.status')}><StatusBadge status={userStatus}/></td><td data-label={t('users.usage')}><div className="table-usage"><div><span>{formatBytes(user.used_bytes, language)}</span><small>{user.quota_bytes > 0 ? `/ ${formatBytes(user.quota_bytes, language)}` : '/ ∞'}</small></div><ProgressBar value={percent} label={`${t('users.usage')} ${user.username}`} tone={percent >= 100 ? 'danger' : percent >= 85 ? 'warning' : undefined}/></div></td><td data-label={t('users.expiry')}><span className={userStatus === 'expired' ? 'text-danger' : ''}>{formatDate(user.expires_at, language)}</span></td><td data-label={t('users.telegram')}>{user.telegram_id ? <span className="telegram-id" dir="ltr"><Icon name="telegram" size={15}/>{user.telegram_id}</span> : <span className="muted">—</span>}</td><td><div className="row-actions"><IconButton icon="edit" label={`${t('common.edit')} ${user.username}`} onClick={() => setForm({ id: ++dialogId.current, user })}/><IconButton icon="key" label={`${t('users.resetPassword')} ${user.username}`} onClick={() => openPassword(user)}/><IconButton icon="rotate" label={`${t('users.resetTraffic')} ${user.username}`} onClick={() => openConfirmation('reset', user)}/><IconButton icon="power" disabled={Boolean(guidance)} title={guidance || undefined} label={guidance ? `${t('users.enableUnavailable', { reason: enableReason })} ${guidance}` : t(user.enabled ? 'users.disableTitle' : 'users.enableTitle', { name: user.username })} onClick={() => openConfirmation(user.enabled ? 'disable' : 'enable', user)}/><IconButton className="danger-action" icon="trash" label={`${t('common.delete')} ${user.username}`} onClick={() => openConfirmation('delete', user)}/></div></td></tr>;
      })}</tbody></table></div>}
    </Card>
    {form && <UserForm formId={form.id} user={form.user} onClose={() => setForm((current) => current?.id === form.id ? null : current)} onSaved={saved}/>}
    {confirmation && confirmationCopy && <ConfirmDialog title={confirmationCopy.title} text={confirmationCopy.text} confirmLabel={confirmationCopy.label} tone={confirmation.type === 'enable' ? 'primary' : 'danger'} loading={confirmation.loading} error={confirmation.error} onClose={() => setConfirmation((current) => current?.id === confirmation.id ? null : current)} onConfirm={confirmAction}/>}
    {passwordDialog && <Modal title={t('users.resetPassword')} description={t('users.passwordText')} onClose={closePassword} footer={<><Button variant="secondary" onClick={closePassword}>{t('common.cancel')}</Button><Button type="submit" form="password-reset-form" loading={passwordDialog.loading}>{t('users.resetPassword')}</Button></>}><form id="password-reset-form" onSubmit={resetPassword} className="modal-form">{passwordDialog.error && <Notice tone="error">{passwordDialog.error}</Notice>}<FormField label={t('users.newPassword', { name: passwordDialog.user.username })} htmlFor="admin-new-password" required><PasswordInput id="admin-new-password" value={passwordDialog.value} onChange={(event) => setPasswordDialog((current) => current?.id === passwordDialog.id ? { ...current, value: event.target.value } : current)} autoComplete="new-password" minLength={12} maxLength={128} required autoFocus/></FormField></form></Modal>}
  </div>;
}
