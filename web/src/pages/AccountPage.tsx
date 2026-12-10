import { useCallback, useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { Icon } from '../components/Icon';
import { Badge, Button, Card, ConfirmDialog, EmptyState, ErrorState, FormField, Input, LoadingBlock, Notice, PageHeader, PasswordInput, StatusBadge } from '../components/ui';
import { useAuth } from '../context/AuthContext';
import { useLanguage } from '../context/LanguageContext';
import { api } from '../lib/api';
import { errorMessage, formatDate, normalizeNumericInput } from '../lib/format';
import { useRemoteData } from '../hooks/useRemoteData';
import { useNavigate } from 'react-router-dom';

export default function AccountPage() {
  const { user, refresh, logout, clearSession, updateUser } = useAuth();
  const { t, language } = useLanguage();
  const navigate = useNavigate();
  const bot = useRemoteData(api.me.telegramInfo);
  const sessionData = useRemoteData(api.me.sessions);
  const [sessionPending, setSessionPending] = useState(false);
  const [sessionError, setSessionError] = useState('');
  const [telegramId, setTelegramId] = useState('');
  const [telegramLoading, setTelegramLoading] = useState(false);
  const [telegramError, setTelegramError] = useState('');
  const [telegramRefreshError, setTelegramRefreshError] = useState('');
  const [telegramSuccess, setTelegramSuccess] = useState('');
  const [linkPending, setLinkPending] = useState(false);
  const [confirmUnlink, setConfirmUnlink] = useState(false);
  const [passwords, setPasswords] = useState({ current: '', next: '', confirm: '' });
  const [passwordLoading, setPasswordLoading] = useState(false);
  const [passwordError, setPasswordError] = useState('');
  const [passwordSuccess, setPasswordSuccess] = useState('');
  const telegramOperation = useRef(0);
  const telegramAvailable = bot.data?.available === true;

  const refreshAccount = useCallback(async () => {
    try {
      await refresh();
      setTelegramRefreshError('');
      return true;
    } catch {
      // Link/unlink may already have succeeded; never mislabel that operation as failed.
      setTelegramRefreshError(t('account.refreshFailed'));
      return false;
    }
  }, [refresh, t]);

  useEffect(() => {
    if (!linkPending || user?.telegram_id) { setLinkPending(false); return; }
    let attempts = 0;
    const timer = window.setInterval(() => {
      attempts += 1;
      if (attempts > 60) { setLinkPending(false); return; }
      void refreshAccount();
    }, 10_000);
    return () => window.clearInterval(timer);
  }, [linkPending, refreshAccount, user?.telegram_id]);

  if (!user) return null;

  const linkTelegram = async (event: FormEvent) => {
    event.preventDefault();
    setTelegramError(''); setTelegramSuccess(''); setTelegramRefreshError('');
    if (!telegramAvailable) { setTelegramError(t('account.telegramUnavailable')); return; }
    const normalizedId = normalizeNumericInput(telegramId);
    if (!/^\d+$/.test(normalizedId) || Number(normalizedId) <= 0 || !Number.isSafeInteger(Number(normalizedId))) {
      setTelegramError(t('account.telegramHint')); return;
    }
    const operation = ++telegramOperation.current;
    setTelegramLoading(true);
    try {
      await api.me.linkTelegram(Number(normalizedId));
      if (operation !== telegramOperation.current) return;
      setTelegramId(''); setTelegramSuccess(t('account.telegramLinked')); setLinkPending(true);
      await refreshAccount();
    } catch (reason) {
      if (operation === telegramOperation.current) setTelegramError(errorMessage(reason, t));
    } finally {
      if (operation === telegramOperation.current) setTelegramLoading(false);
    }
  };

  const unlink = async () => {
    const operation = ++telegramOperation.current;
    setTelegramLoading(true); setTelegramError(''); setTelegramSuccess(''); setTelegramRefreshError('');
    try {
      await api.me.unlinkTelegram();
      if (operation !== telegramOperation.current) return;
      // The mutation succeeded. Reconcile immediately, then treat refresh failure separately.
      updateUser((current) => ({ ...current, telegram_id: null }));
      setConfirmUnlink(false); setLinkPending(false); setTelegramSuccess(t('account.telegramUnlinked'));
      await refreshAccount();
    } catch (reason) {
      if (operation === telegramOperation.current) setTelegramError(errorMessage(reason, t));
    } finally {
      if (operation === telegramOperation.current) setTelegramLoading(false);
    }
  };

  const changePassword = async (event: FormEvent) => {
    event.preventDefault(); setPasswordError(''); setPasswordSuccess('');
    if (passwords.next.length < 12) { setPasswordError(t('account.passwordShort')); return; }
    if (passwords.next !== passwords.confirm) { setPasswordError(t('account.passwordMismatch')); return; }
    setPasswordLoading(true);
    try {
      await api.auth.password(passwords.current, passwords.next);
      setPasswords({ current: '', next: '', confirm: '' }); setPasswordSuccess(t('account.passwordChanged'));
      try { await logout(); } catch { /* the server has already revoked every session */ }
      clearSession();
      navigate('/login', { replace: true, state: { message: t('account.passwordChanged') } });
    } catch (reason) { setPasswordError(errorMessage(reason, t)); } finally { setPasswordLoading(false); }
  };

  const revokeSession = async (id: string, current: boolean) => {
    setSessionPending(true); setSessionError('');
    try {
      await api.me.revokeSession(id);
      if (current) {
        clearSession();
        navigate('/login', { replace: true });
      } else {
        sessionData.reload();
      }
    } catch (reason) { setSessionError(errorMessage(reason, t)); } finally { setSessionPending(false); }
  };

  const revokeOthers = async () => {
    setSessionPending(true); setSessionError('');
    try { await api.me.revokeOtherSessions(); sessionData.reload(); }
    catch (reason) { setSessionError(errorMessage(reason, t)); }
    finally { setSessionPending(false); }
  };

  return (
    <div className="page account-page">
      <PageHeader eyebrow={t('account.eyebrow')} title={t('account.title')} subtitle={t('account.subtitle')}/>
      <div className="account-grid">
        <Card className="settings-card">
          <div className="settings-heading"><span className="stat-icon blue"><Icon name="telegram"/></span><div><h2>{t('account.telegram')}</h2><p>{t('account.telegramText')}</p></div>{user.telegram_id && <StatusBadge status="connected"/>}</div>
          {telegramError && <Notice tone="error" onClose={() => setTelegramError('')}>{telegramError}</Notice>}
          {telegramRefreshError && <Notice tone="warning" onClose={() => setTelegramRefreshError('')}>{telegramRefreshError}</Notice>}
          {telegramSuccess && <Notice tone="success" onClose={() => setTelegramSuccess('')}>{telegramSuccess}</Notice>}
          {bot.loading && !bot.data && <LoadingBlock rows={2}/>}
          {Boolean(bot.error) && <Notice tone="warning">{t('account.telegramCheckFailed')} <Button variant="secondary" size="sm" onClick={bot.reload} disabled={bot.loading}>{t('common.retry')}</Button></Notice>}
          {bot.data && !telegramAvailable && <Notice tone="warning">{t('account.telegramUnavailable')}</Notice>}
          {linkPending && <Button variant="secondary" size="sm" icon="refresh" onClick={() => void refreshAccount()}>{t('account.checkConfirmation')}</Button>}
          {bot.data?.deep_link && <a className="button button-secondary button-md bot-link" href={bot.data.deep_link} target="_blank" rel="noreferrer"><Icon name="telegram" size={18}/>{t('account.openBot')}</a>}
          {user.telegram_id ? <div className="linked-account"><span className="linked-avatar"><Icon name="telegram" size={25}/></span><div><strong>{t('account.linked')}</strong><span dir="ltr">{t('account.linkedAs', { id: user.telegram_id })}</span></div><Button variant="secondary" size="sm" onClick={() => { setTelegramError(''); setConfirmUnlink(true); }}>{t('account.unlink')}</Button></div> : <form onSubmit={linkTelegram} className="inline-settings-form"><FormField label={t('account.telegramId')} htmlFor="telegram-id" hint={t('account.telegramHint')} required><Input id="telegram-id" dir="ltr" inputMode="numeric" pattern="[0-9]+" value={telegramId} onChange={(event) => setTelegramId(normalizeNumericInput(event.target.value))} placeholder="123456789" disabled={!telegramAvailable || telegramLoading} required/></FormField><Button type="submit" icon="telegram" loading={telegramLoading} disabled={!telegramAvailable || bot.loading}>{t('account.link')}</Button></form>}
        </Card>
        <Card className="settings-card">
          <div className="settings-heading"><span className="stat-icon violet"><Icon name="key"/></span><div><h2>{t('account.password')}</h2><p>{t('account.passwordText')}</p></div></div>
          {passwordError && <Notice tone="error" onClose={() => setPasswordError('')}>{passwordError}</Notice>}
          {passwordSuccess && <Notice tone="success" onClose={() => setPasswordSuccess('')}>{passwordSuccess}</Notice>}
          <form onSubmit={changePassword} className="password-form">
            <FormField label={t('account.currentPassword')} htmlFor="current-password" required><PasswordInput id="current-password" value={passwords.current} onChange={(event) => setPasswords({ ...passwords, current: event.target.value })} autoComplete="current-password" maxLength={128} required/></FormField>
            <div className="form-row"><FormField label={t('account.newPassword')} htmlFor="new-password" required><PasswordInput id="new-password" value={passwords.next} onChange={(event) => setPasswords({ ...passwords, next: event.target.value })} autoComplete="new-password" minLength={12} maxLength={128} required/></FormField><FormField label={t('account.confirmPassword')} htmlFor="confirm-password" required><PasswordInput id="confirm-password" value={passwords.confirm} onChange={(event) => setPasswords({ ...passwords, confirm: event.target.value })} autoComplete="new-password" minLength={12} maxLength={128} required/></FormField></div>
            <Button type="submit" loading={passwordLoading}>{t('account.updatePassword')}</Button>
          </form>
        </Card>
      </div>
      <Card className="sessions-card">
        <div className="card-header"><div><h2>{t('account.sessions')}</h2><p>{t('account.sessionsText')}</p></div><Button variant="secondary" size="sm" disabled={sessionPending || !sessionData.data?.some((session) => !session.current)} onClick={revokeOthers}>{t('account.revokeOthers')}</Button></div>
        {sessionError && <Notice tone="error">{sessionError}</Notice>}
        {sessionData.error ? <ErrorState error={sessionData.error} onRetry={sessionData.reload}/> : sessionData.loading && !sessionData.data ? <LoadingBlock rows={3}/> : sessionData.data?.length ? <div className="session-list">{sessionData.data.map((session) => <div className="session-row" key={session.id}><span className="stat-icon"><Icon name={session.auth_method === 'bearer' ? 'monitor' : 'globe'}/></span><div><strong>{session.device_name || t('account.webSession')}</strong><small>{session.last_active ? formatDate(session.last_active, language) : formatDate(session.created_at, language)}</small></div>{session.current ? <Badge tone="success">{t('account.currentSession')}</Badge> : <Button variant="secondary" size="sm" disabled={sessionPending} onClick={() => revokeSession(session.id, false)}>{t('account.revokeSession')}</Button>}</div>)}</div> : <EmptyState icon="shield" title={t('account.noSessions')}/>}
      </Card>
      {confirmUnlink && <ConfirmDialog title={t('account.unlinkTitle')} text={t('account.unlinkText')} confirmLabel={t('account.unlink')} loading={telegramLoading} error={telegramError} onClose={() => { telegramOperation.current += 1; setTelegramLoading(false); setConfirmUnlink(false); }} onConfirm={unlink}/>}
    </div>
  );
}
