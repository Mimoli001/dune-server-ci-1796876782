import { useState } from 'react';
import type { FormEvent } from 'react';
import { Navigate, useLocation, useNavigate } from 'react-router-dom';
import { Brand, Icon } from '../components/Icon';
import { Button, FormField, Input, Notice, PasswordInput } from '../components/ui';
import { useAuth } from '../context/AuthContext';
import { useLanguage } from '../context/LanguageContext';
import { errorMessage } from '../lib/format';
import { useDocumentTitle } from '../hooks/useDocumentTitle';

export default function LoginPage() {
  const { user, login } = useAuth();
  const { t, language, setLanguage } = useLanguage();
  const [username, setUsername] = useState('');
  const [password, setPassword] = useState('');
  const [error, setError] = useState('');
  const [loading, setLoading] = useState(false);
  const navigate = useNavigate();
  const location = useLocation();
  const successMessage = (location.state as { message?: string } | null)?.message;
  useDocumentTitle(t('login.welcome'));

  if (user) return <Navigate to={user.role === 'admin' ? '/admin' : '/'} replace/>;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setError('');
    setLoading(true);
    try {
      const loggedIn = await login(username.trim(), password);
      const requested = (location.state as { from?: string } | null)?.from;
      navigate(requested || (loggedIn.role === 'admin' ? '/admin' : '/'), { replace: true });
    } catch (reason) {
      setError(errorMessage(reason, t));
    } finally {
      setLoading(false);
    }
  };

  return (
    <main className="login-page">
      <section className="login-showcase">
        <div className="showcase-content">
          <Brand/>
          <div className="showcase-copy">
            <span className="showcase-kicker"><span/>{t('app.tagline')}</span>
            <h1>{t('app.description')}</h1>
          </div>
        </div>
        <p className="showcase-footer">MEZD / SECURE CONNECTIVITY</p>
      </section>
      <section className="login-form-section">
        <div className="login-form-wrap">
          <div className="login-mobile-brand"><Brand/></div>
          <p className="eyebrow">MEZD PANEL</p>
          <h2>{t('login.welcome')}</h2>
          <p className="login-subtitle">{t('login.subtitle')}</p>
          <form onSubmit={submit} className="login-form">
            {successMessage && <Notice tone="success">{successMessage}</Notice>}
            {error && <Notice tone="error">{error}</Notice>}
            <FormField label={t('login.username')} htmlFor="username" required><Input id="username" name="username" value={username} onChange={(event) => setUsername(event.target.value)} placeholder={t('login.usernamePlaceholder')} autoComplete="username" autoFocus required minLength={3} maxLength={32}/></FormField>
            <FormField label={t('login.password')} htmlFor="password" required><PasswordInput id="password" name="password" value={password} onChange={(event) => setPassword(event.target.value)} placeholder={t('login.passwordPlaceholder')} required maxLength={128}/></FormField>
            <Button className="login-submit" type="submit" loading={loading}>{loading ? t('login.signingIn') : t('login.submit')} {!loading && <Icon name="arrow" size={18}/>}</Button>
          </form>
          <p className="login-security"><Icon name="shield" size={16}/>{t('login.secure')}</p>
          <div className="login-language" role="group" aria-label={t('common.language')}>
            <Icon name="globe" size={16}/>
            <button type="button" className={language === 'en' ? 'active' : ''} aria-pressed={language === 'en'} onClick={() => setLanguage('en')}>English</button>
            <span aria-hidden="true">/</span>
            <button type="button" className={language === 'fa' ? 'active' : ''} aria-pressed={language === 'fa'} onClick={() => setLanguage('fa')} lang="fa">فارسی</button>
          </div>
        </div>
      </section>
    </main>
  );
}
