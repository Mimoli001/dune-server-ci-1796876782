import { useEffect, useState } from 'react';
import type { FormEvent } from 'react';
import { Icon } from '../components/Icon';
import { Button, Card, ConfirmDialog, FormField, Input, Notice, PageHeader, PasswordInput, StatusBadge } from '../components/ui';
import { useAuth } from '../context/AuthContext';
import { useLanguage } from '../context/LanguageContext';
import { api } from '../lib/api';
import { errorMessage } from '../lib/format';
import { useRemoteData } from '../hooks/useRemoteData';
import { useNavigate } from 'react-router-dom';

export default function AccountPage() {
  const { user, refresh, logout } = useAuth();
  const { t } = useLanguage();
  const navigate = useNavigate();
  const bot = useRemoteData(api.me.telegramInfo);
  const [telegramId, setTelegramId] = useState('');
  const [telegramLoading, setTelegramLoading] = useState(false);
  const [telegramError, setTelegramError] = useState('');
  const [telegramSuccess, setTelegramSuccess] = useState('');
  const [linkPending, setLinkPending] = useState(false);
  const [confirmUnlink, setConfirmUnlink] = useState(false);
  const [passwords, setPasswords] = useState({ current: '', next: '', confirm: '' });
  const [passwordLoading, setPasswordLoading] = useState(false);
  const [passwordError, setPasswordError] = useState('');
  const [passwordSuccess, setPasswordSuccess] = useState('');

  useEffect(() => {
    if (!linkPending || user?.telegram_id) { setLinkPending(false); return; }
    let attempts = 0;
    const timer = window.setInterval(() => {
      attempts += 1;
      if (attempts > 60) { setLinkPending(false); return; }
      void refresh();
    }, 10_000);
    return () => window.clearInterval(timer);
  }, [linkPending, refresh, user?.telegram_id]);

  if (!user) return null;

  const linkTelegram = async (event: FormEvent) => {
    event.preventDefault();
    setTelegramError(''); setTelegramSuccess('');
    if (!/^\d+$/.test(telegramId) || Number(telegramId) <= 0 || !Number.isSafeInteger(Number(telegramId))) {
      setTelegramError(t('account.telegramHint')); return;
    }
    setTelegramLoading(true);
    try {
      await api.me.linkTelegram(Number(telegramId));
      await refresh();
      setTelegramId(''); setTelegramSuccess(t('account.telegramLinked')); setLinkPending(true);
    } catch (reason) { setTelegramError(errorMessage(reason)); } finally { setTelegramLoading(false); }
  };

  const unlink = async () => {
    setTelegramLoading(true); setTelegramError(''); setTelegramSuccess('');
    try {
      await api.me.unlinkTelegram(); await refresh(); setConfirmUnlink(false); setTelegramSuccess(t('account.telegramUnlinked'));
    } catch (reason) { setTelegramError(errorMessage(reason)); } finally { setTelegramLoading(false); }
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
      navigate('/login', { replace: true, state: { message: t('account.passwordChanged') } });
    } catch (reason) { setPasswordError(errorMessage(reason)); } finally { setPasswordLoading(false); }
  };

  return (
    <div className="page account-page">
      <PageHeader eyebrow={t('account.eyebrow')} title={t('account.title')} subtitle={t('account.subtitle')}/>
      <div className="account-grid">
        <Card className="settings-card">
          <div className="settings-heading"><span className="stat-icon blue"><Icon name="telegram"/></span><div><h2>{t('account.telegram')}</h2><p>{t('account.telegramText')}</p></div>{user.telegram_id && <StatusBadge status="connected"/>}</div>
          {telegramError && <Notice tone="error" onClose={() => setTelegramError('')}>{telegramError}</Notice>}
          {telegramSuccess && <Notice tone="success" onClose={() => setTelegramSuccess('')}>{telegramSuccess}</Notice>}
          {linkPending && <Button variant="secondary" size="sm" icon="refresh" onClick={() => void refresh()}>{t('account.checkConfirmation')}</Button>}
          {bot.data?.deep_link && <a className="button button-secondary button-md bot-link" href={bot.data.deep_link} target="_blank" rel="noreferrer"><Icon name="telegram" size={18}/>{t('account.openBot')}</a>}
          {user.telegram_id ? <div className="linked-account"><span className="linked-avatar"><Icon name="telegram" size={25}/></span><div><strong>{t('account.linked')}</strong><span dir="ltr">{t('account.linkedAs', { id: user.telegram_id })}</span></div><Button variant="secondary" size="sm" onClick={() => setConfirmUnlink(true)}>{t('account.unlink')}</Button></div> : <form onSubmit={linkTelegram} className="inline-settings-form"><FormField label={t('account.telegramId')} htmlFor="telegram-id" hint={t('account.telegramHint')} required><Input id="telegram-id" dir="ltr" inputMode="numeric" pattern="[0-9]+" value={telegramId} onChange={(event) => setTelegramId(event.target.value.replace(/\D/g, ''))} placeholder="123456789" required/></FormField><Button type="submit" icon="telegram" loading={telegramLoading}>{t('account.link')}</Button></form>}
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
      {confirmUnlink && <ConfirmDialog title={t('account.unlinkTitle')} text={t('account.unlinkText')} confirmLabel={t('account.unlink')} loading={telegramLoading} onClose={() => setConfirmUnlink(false)} onConfirm={unlink}/>}
    </div>
  );
}
