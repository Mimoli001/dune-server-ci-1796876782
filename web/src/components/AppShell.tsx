import { useEffect, useState } from 'react';
import { NavLink, Outlet, useLocation, useNavigate } from 'react-router-dom';
import { useAuth } from '../context/AuthContext';
import { useLanguage } from '../context/LanguageContext';
import { Brand, Icon } from './Icon';
import type { IconName } from './Icon';
import { IconButton } from './ui';
import { api } from '../lib/api';

const userNavigation: Array<{ to: string; key: string; icon: IconName; end?: boolean }> = [
  { to: '/', key: 'nav.overview', icon: 'grid', end: true },
  { to: '/configs', key: 'nav.configs', icon: 'link' },
  { to: '/account', key: 'nav.account', icon: 'shield' },
];

const adminNavigation: Array<{ to: string; key: string; icon: IconName; end?: boolean }> = [
  { to: '/admin', key: 'nav.dashboard', icon: 'activity', end: true },
  { to: '/admin/users', key: 'nav.users', icon: 'users' },
  { to: '/admin/tunnels', key: 'nav.tunnels', icon: 'tunnel' },
  { to: '/admin/incidents', key: 'nav.incidents', icon: 'alert' },
  { to: '/admin/ai', key: 'nav.ai', icon: 'spark' },
  { to: '/admin/audit', key: 'nav.audit', icon: 'audit' },
];

function LanguageSwitch() {
  const { language, setLanguage, t } = useLanguage();
  const { user } = useAuth();
  const change = (next: 'en' | 'fa') => {
    setLanguage(next);
    if (user) void api.me.language(next).catch(() => undefined);
  };
  return (
    <div className="language-switch" role="group" aria-label={t('common.language')}>
      <Icon name="globe" size={17}/>
      <button type="button" className={language === 'en' ? 'selected' : ''} onClick={() => change('en')} aria-pressed={language === 'en'}>EN</button>
      <span aria-hidden="true"/>
      <button type="button" className={language === 'fa' ? 'selected' : ''} onClick={() => change('fa')} aria-pressed={language === 'fa'} lang="fa">فا</button>
    </div>
  );
}

export default function AppShell() {
  const { user, logout } = useAuth();
  const { t } = useLanguage();
  const [menuOpen, setMenuOpen] = useState(false);
  const [signingOut, setSigningOut] = useState(false);
  const location = useLocation();
  const navigate = useNavigate();

  useEffect(() => setMenuOpen(false), [location.pathname]);
  useEffect(() => {
    if (!menuOpen) return;
    const close = (event: KeyboardEvent) => { if (event.key === 'Escape') setMenuOpen(false); };
    document.addEventListener('keydown', close);
    return () => document.removeEventListener('keydown', close);
  }, [menuOpen]);

  if (!user) return null;
  const handleLogout = async () => {
    setSigningOut(true);
    try { await logout(); navigate('/login', { replace: true }); } finally { setSigningOut(false); }
  };

  const navigation = (items: typeof userNavigation) => items.map((item) => (
    <NavLink key={item.to} to={item.to} end={item.end} className={({ isActive }) => `nav-link ${isActive ? 'active' : ''}`}>
      <Icon name={item.icon} size={19}/><span>{t(item.key)}</span><i aria-hidden="true"/>
    </NavLink>
  ));

  return (
    <div className="app-shell">
      <a className="skip-link" href="#main-content">Skip to content</a>
      {menuOpen && <button className="sidebar-scrim" aria-label={t('nav.collapse')} onClick={() => setMenuOpen(false)}/>}
      <aside className={`sidebar ${menuOpen ? 'open' : ''}`} aria-label="Primary navigation">
        <div className="sidebar-top"><Brand/><IconButton className="sidebar-close" icon="x" label={t('nav.collapse')} onClick={() => setMenuOpen(false)}/></div>
        <nav className="sidebar-nav">
          <p className="nav-section-label">{t('nav.workspace')}</p>
          {navigation(userNavigation)}
          {user.role === 'admin' && <><p className="nav-section-label admin-label">{t('nav.administration')}</p>{navigation(adminNavigation)}</>}
        </nav>
        <div className="sidebar-footer">
          <div className="account-chip"><span className="avatar">{user.username.slice(0, 1).toUpperCase()}</span><div><strong>{user.username}</strong><span>{t(user.role === 'admin' ? 'common.admin' : 'common.user')}</span></div><span className={`presence ${user.enabled ? '' : 'disabled'}`}/></div>
          <button className="logout-button" onClick={handleLogout} disabled={signingOut}><Icon name="logout" size={18}/><span>{signingOut ? t('common.loading') : t('nav.logout')}</span></button>
        </div>
      </aside>
      <div className="app-content">
        <header className="topbar">
          <div className="topbar-leading"><IconButton className="menu-button" icon="menu" label={t('nav.open')} onClick={() => setMenuOpen(true)}/><div className="mobile-brand"><Brand/></div></div>
          <div className="topbar-context"><span className="status-dot"/><span>{t('common.healthy')}</span></div>
          <LanguageSwitch/>
        </header>
        <main id="main-content" className="main-content" tabIndex={-1}><Outlet/></main>
        <footer className="app-footer"><span>Mezd Panel</span><span>VLESS management, made simple.</span></footer>
      </div>
    </div>
  );
}
