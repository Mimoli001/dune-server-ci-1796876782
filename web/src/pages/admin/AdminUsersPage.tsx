import { useMemo, useState } from 'react';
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
type Confirmation = { type: 'delete' | 'disable' | 'enable' | 'reset'; user: AdminUser } | null;

function getStatus(user: AdminUser, now: number): UserStatus {
  if (user.expires_at && new Date(user.expires_at).getTime() <= now) return 'expired';
  if (user.quota_bytes > 0 && user.used_bytes >= user.quota_bytes) return 'exhausted';
  if (!user.enabled) return 'disabled';
  return 'active';
}

function UserForm({ user, onClose, onSaved }: { user?: AdminUser; onClose: () => void; onSaved: (message: string) => void }) {
  const { t } = useLanguage();
  const [username, setUsername] = useState(user?.username || '');
  const [password, setPassword] = useState('');
  const [quotaGb, setQuotaGb] = useState(user ? String(user.quota_bytes / 1024 ** 3) : '50');
  const [expiry, setExpiry] = useState(toDateTimeLocal(user?.expires_at));
  const [language, setLanguage] = useState<Language>(user?.language || 'en');
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');

  const submit = async (event: FormEvent) => {
    event.preventDefault(); setError('');
    const quota = Number(quotaGb);
    if (!Number.isFinite(quota) || quota < 0) { setError(t('users.quotaHint')); return; }
    const payload = { quota_bytes: Math.round(quota * 1024 ** 3), expires_at: fromDateTimeLocal(expiry), language };
    setLoading(true);
    try {
      if (user) {
        await api.admin.updateUser(user.id, payload);
        onSaved(t('users.updated'));
      } else {
        await api.admin.createUser({ ...payload, username: username.trim(), password });
        onSaved(t('users.created'));
      }
    } catch (reason) { setError(errorMessage(reason)); } finally { setLoading(false); }
  };

  return <Modal title={user ? t('users.editTitle', { name: user.username }) : t('users.createTitle')} description={user ? t('users.editText') : t('users.createText')} onClose={onClose} footer={<><Button variant="secondary" onClick={onClose}>{t('common.cancel')}</Button><Button type="submit" form="user-form" loading={loading}>{user ? t('common.save') : t('common.create')}</Button></>}>
    <form id="user-form" onSubmit={submit} className="modal-form">
      {error && <Notice tone="error">{error}</Notice>}
      <FormField label={t('users.username')} htmlFor="user-name" hint={t('users.usernameHint')} required><Input id="user-name" value={username} onChange={(event) => setUsername(event.target.value)} required minLength={3} maxLength={32} pattern="[A-Za-z0-9][A-Za-z0-9_.-]*" disabled={!!user} autoComplete="off"/></FormField>
      {!user && <FormField label={t('users.password')} htmlFor="user-password" required><PasswordInput id="user-password" value={password} onChange={(event) => setPassword(event.target.value)} required minLength={12} maxLength={128} autoComplete="new-password"/></FormField>}
      <div className="form-row"><FormField label={t('users.quota')} htmlFor="user-quota" hint={t('users.quotaHint')} required><Input id="user-quota" type="number" dir="ltr" min="0" step="0.1" value={quotaGb} onChange={(event) => setQuotaGb(event.target.value)} required/></FormField><FormField label={t('users.expiryDate')} htmlFor="user-expiry" hint={t('users.expiryHint')}><Input id="user-expiry" type="datetime-local" value={expiry} onChange={(event) => setExpiry(event.target.value)} required/></FormField></div>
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
  const [form, setForm] = useState<{ user?: AdminUser } | null>(null);
  const [confirmation, setConfirmation] = useState<Confirmation>(null);
  const [passwordUser, setPasswordUser] = useState<AdminUser | null>(null);
  const [newPassword, setNewPassword] = useState('');
  const [actionLoading, setActionLoading] = useState(false);
  const [actionError, setActionError] = useState('');
  const [success, setSuccess] = useState('');

  const filtered = useMemo(() => (users || []).filter((user) => {
    const matchesSearch = user.username.toLowerCase().includes(search.trim().toLowerCase());
    return matchesSearch && (status === 'all' || getStatus(user, now) === status);
  }), [users, search, status, now]);

  const saved = (message: string) => { setForm(null); setSuccess(message); reload(); };
  const confirmAction = async () => {
    if (!confirmation) return;
    setActionLoading(true); setActionError('');
    const { type, user } = confirmation;
    try {
      if (type === 'delete') await api.admin.deleteUser(user.id);
      else if (type === 'reset') await api.admin.resetTraffic(user.id);
      else await api.admin.setEnabled(user.id, type === 'enable');
      setSuccess(t(type === 'delete' ? 'users.deleted' : type === 'reset' ? 'users.trafficReset' : type === 'enable' ? 'users.enabledSuccess' : 'users.disabledSuccess'));
      setConfirmation(null); reload();
    } catch (reason) { setActionError(errorMessage(reason)); } finally { setActionLoading(false); }
  };
  const resetPassword = async (event: FormEvent) => {
    event.preventDefault(); if (!passwordUser) return;
    setActionLoading(true); setActionError('');
    try { await api.admin.resetPassword(passwordUser.id, newPassword); setPasswordUser(null); setNewPassword(''); setSuccess(t('users.passwordUpdated')); }
    catch (reason) { setActionError(errorMessage(reason)); } finally { setActionLoading(false); }
  };
  const openPassword = (user: AdminUser) => { setNewPassword(''); setActionError(''); setPasswordUser(user); };

  const confirmationCopy = confirmation ? {
    delete: { title: t('users.deleteTitle', { name: confirmation.user.username }), text: t('users.deleteText'), label: t('common.delete') },
    disable: { title: t('users.disableTitle', { name: confirmation.user.username }), text: t('users.disableText'), label: t('common.confirm') },
    enable: { title: t('users.enableTitle', { name: confirmation.user.username }), text: t('users.enableText'), label: t('common.confirm') },
    reset: { title: t('users.resetTitle', { name: confirmation.user.username }), text: t('users.resetText'), label: t('users.resetTraffic') },
  }[confirmation.type] : null;

  return <div className="page users-page">
    <PageHeader eyebrow={t('users.eyebrow')} title={t('users.title')} subtitle={t('users.subtitle')} actions={<Button icon="plus" onClick={() => { setActionError(''); setForm({}); }}>{t('common.create')}</Button>}/>
    {success && <Notice tone="success" onClose={() => setSuccess('')}>{success}</Notice>}
    {actionError && !confirmation && !passwordUser && <Notice tone="error" onClose={() => setActionError('')}>{actionError}</Notice>}
    <Card className="users-card">
      <div className="table-toolbar"><div className="search-input"><Icon name="search" size={18}/><Input value={search} onChange={(event) => setSearch(event.target.value)} placeholder={t('users.searchPlaceholder')} aria-label={t('common.search')}/></div><select className="form-input status-filter" value={status} onChange={(event) => setStatus(event.target.value as 'all' | UserStatus)} aria-label={t('common.status')}><option value="all">{t('users.allStatuses')}</option><option value="active">{t('common.active')}</option><option value="disabled">{t('common.disabled')}</option><option value="expired">{t('common.expired')}</option><option value="exhausted">{t('common.exhausted')}</option></select><span className="result-count">{t('users.resultCount', { count: formatNumber(filtered.length, language) })}{(users?.length || 0) >= 1000 ? ` · ${t('users.latestLimit')}` : ''}</span><IconButton icon="refresh" label={t('common.refresh')} onClick={reload}/></div>
      {error ? <ErrorState error={error} onRetry={reload}/> : loading && !users ? <LoadingBlock rows={6}/> : filtered.length === 0 ? <EmptyState icon="users" title={users?.length ? t('common.noResults') : t('users.empty')} text={users?.length ? undefined : t('users.emptyText')}/> : <div className="table-scroll"><table className="data-table users-table"><thead><tr><th>{t('users.username')}</th><th>{t('common.status')}</th><th>{t('users.usage')}</th><th>{t('users.expiry')}</th><th>{t('users.telegram')}</th><th><span className="sr-only">{t('common.actions')}</span></th></tr></thead><tbody>{filtered.map((user) => {
        const userStatus = getStatus(user, now); const percent = clampPercent(user.used_bytes, user.quota_bytes);
        return <tr key={user.id}><td data-label={t('users.username')}><div className="table-user"><span className="avatar small">{user.username.slice(0, 1).toUpperCase()}</span><div><strong>{user.username}</strong><span>{t(user.role === 'admin' ? 'common.admin' : 'common.user')} · ID {user.id}</span></div></div></td><td data-label={t('common.status')}><StatusBadge status={userStatus}/></td><td data-label={t('users.usage')}><div className="table-usage"><div><span>{formatBytes(user.used_bytes, language)}</span><small>{user.quota_bytes > 0 ? `/ ${formatBytes(user.quota_bytes, language)}` : '/ ∞'}</small></div><ProgressBar value={percent} label={`${t('users.usage')} ${user.username}`} tone={percent >= 100 ? 'danger' : percent >= 85 ? 'warning' : undefined}/></div></td><td data-label={t('users.expiry')}><span className={userStatus === 'expired' ? 'text-danger' : ''}>{formatDate(user.expires_at, language)}</span></td><td data-label={t('users.telegram')}>{user.telegram_id ? <span className="telegram-id" dir="ltr"><Icon name="telegram" size={15}/>{user.telegram_id}</span> : <span className="muted">—</span>}</td><td><div className="row-actions"><IconButton icon="edit" label={`${t('common.edit')} ${user.username}`} onClick={() => { setActionError(''); setForm({ user }); }}/><IconButton icon="key" label={`${t('users.resetPassword')} ${user.username}`} onClick={() => openPassword(user)}/><IconButton icon="rotate" label={`${t('users.resetTraffic')} ${user.username}`} onClick={() => setConfirmation({ type: 'reset', user })}/><IconButton icon="power" label={`${t(user.enabled ? 'users.disableTitle' : 'users.enableTitle', { name: user.username })}`} onClick={() => setConfirmation({ type: user.enabled ? 'disable' : 'enable', user })}/><IconButton className="danger-action" icon="trash" label={`${t('common.delete')} ${user.username}`} onClick={() => setConfirmation({ type: 'delete', user })}/></div></td></tr>;
      })}</tbody></table></div>}
    </Card>
    {form && <UserForm user={form.user} onClose={() => setForm(null)} onSaved={saved}/>}
    {confirmation && confirmationCopy && <ConfirmDialog title={confirmationCopy.title} text={confirmationCopy.text} confirmLabel={confirmationCopy.label} tone={confirmation.type === 'enable' ? 'primary' : 'danger'} loading={actionLoading} error={actionError} onClose={() => { setConfirmation(null); setActionError(''); }} onConfirm={confirmAction}/>}
    {passwordUser && <Modal title={t('users.resetPassword')} description={t('users.passwordText')} onClose={() => { setPasswordUser(null); setActionError(''); }} footer={<><Button variant="secondary" onClick={() => setPasswordUser(null)}>{t('common.cancel')}</Button><Button type="submit" form="password-reset-form" loading={actionLoading}>{t('users.resetPassword')}</Button></>}><form id="password-reset-form" onSubmit={resetPassword} className="modal-form">{actionError && <Notice tone="error">{actionError}</Notice>}<FormField label={t('users.newPassword', { name: passwordUser.username })} htmlFor="admin-new-password" required><PasswordInput id="admin-new-password" value={newPassword} onChange={(event) => setNewPassword(event.target.value)} autoComplete="new-password" minLength={12} maxLength={128} required autoFocus/></FormField></form></Modal>}
  </div>;
}
