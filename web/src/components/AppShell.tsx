import { useEffect, useRef, useState } from 'react';
import type { MouseEvent } from 'react';
import { NavLink, Outlet, useLocation, useNavigate } from 'react-router-dom';
import { useAuth } from '../context/AuthContext';
import { useLanguage } from '../context/LanguageContext';
import { useTheme } from '../context/ThemeContext';
import type { ThemePreference } from '../context/ThemeContext';
import { Brand, Icon } from './Icon';
import type { IconName } from './Icon';
import { IconButton } from './ui';
import { hasServiceIdentity } from '../lib/access';
import { focusableElements, makeInert, restoreFocus, trapTabKey } from '../lib/focus';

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
  const { user, changeLanguage } = useAuth();
  const change = (next: 'en' | 'fa') => {
    if (next === language) return;
    if (!user) { setLanguage(next); return; }
    void changeLanguage(next).catch(() => { /* the provider restores the last confirmed language */ });
  };
  return (
    <div className="language-switch" role="group" aria-label={t('common.language')}>
      <Icon name="globe" size={16}/>
      <button type="button" className={language === 'en' ? 'selected' : ''} onClick={() => change('en')} aria-pressed={language === 'en'}>EN</button>
      <span aria-hidden="true"/>
      <button type="button" className={language === 'fa' ? 'selected' : ''} onClick={() => change('fa')} aria-pressed={language === 'fa'} lang="fa">فا</button>
    </div>
  );
}

function ThemeSwitch() {
  const { t } = useLanguage();
  const { theme, setTheme } = useTheme();
  const groupLabel = t('theme.label');
  const options: Array<{ value: ThemePreference; icon: IconName; label: string }> = [
    { value: 'light', icon: 'sun', label: t('theme.light') },
    { value: 'dark', icon: 'moon', label: t('theme.dark') },
    { value: 'system', icon: 'monitor', label: t('theme.system') },
  ];
  return (
    <div className="theme-switch" role="group" aria-label={groupLabel}>
      {options.map((option) => (
        <button
          type="button"
          key={option.value}
          className={theme === option.value ? 'selected' : ''}
          onClick={() => setTheme(option.value)}
          aria-label={option.label}
          aria-pressed={theme === option.value}
          title={`${groupLabel}: ${option.label}`}
        >
          <Icon name={option.icon} size={16}/>
        </button>
      ))}
    </div>
  );
}

export default function AppShell() {
  const { user, logout } = useAuth();
  const { t } = useLanguage();
  const location = useLocation();
  const navigate = useNavigate();
  const [menuOpen, setMenuOpen] = useState(false);
  const [isMobile, setIsMobile] = useState(() => window.matchMedia('(max-width: 800px)').matches);
  const openerRef = useRef<HTMLButtonElement | null>(null);
  const sidebarRef = useRef<HTMLElement>(null);
  const appContentRef = useRef<HTMLDivElement>(null);
  const mobileNavRef = useRef<HTMLElement>(null);
  const mainRef = useRef<HTMLElement>(null);
  const previousPath = useRef(location.pathname);
  const pendingRouteFocus = useRef(true);
  const [signingOut, setSigningOut] = useState(false);
  const [logoutError, setLogoutError] = useState(false);

  useEffect(() => setMenuOpen(false), [location.pathname]);
  useEffect(() => {
    if (previousPath.current !== location.pathname) {
      previousPath.current = location.pathname;
      pendingRouteFocus.current = true;
    }
    if (!menuOpen && pendingRouteFocus.current) {
      pendingRouteFocus.current = false;
      mainRef.current?.focus({ preventScroll: true });
    }
  }, [location.pathname, menuOpen]);
  useEffect(() => {
    const media = window.matchMedia('(max-width: 800px)');
    const update = () => {
      setIsMobile(media.matches);
      if (!media.matches) setMenuOpen(false);
    };
    update();
    media.addEventListener('change', update);
    return () => media.removeEventListener('change', update);
  }, []);
  useEffect(() => {
    if (!menuOpen || !isMobile || !sidebarRef.current) return;
    const sidebar = sidebarRef.current;
    const opener = openerRef.current;
    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    const release = [appContentRef.current, mobileNavRef.current]
      .filter((element): element is HTMLElement => Boolean(element))
      .map(makeInert);
    (focusableElements(sidebar)[0] || sidebar).focus();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        setMenuOpen(false);
        return;
      }
      trapTabKey(event, sidebar);
    };
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('keydown', onKeyDown);
      release.forEach((releaseElement) => releaseElement());
      document.body.style.overflow = previousOverflow;
      restoreFocus(opener, mainRef.current);
    };
  }, [menuOpen, isMobile]);

  if (!user) return null;
  const openMenu = (event: MouseEvent<HTMLButtonElement>) => {
    openerRef.current = event.currentTarget;
    setMenuOpen(true);
  };
  const closeMenu = () => setMenuOpen(false);
  const handleLogout = async () => {
    if (signingOut) return;
    setSigningOut(true);
    setLogoutError(false);
    try {
      await logout();
      navigate('/login', { replace: true });
    } catch {
      setLogoutError(true);
    } finally {
      setSigningOut(false);
    }
  };

  const availableUserNavigation = userNavigation.filter((item) => item.to !== '/configs' || hasServiceIdentity(user));
  const navigation = (items: typeof userNavigation) => items.map((item) => (
    <NavLink key={item.to} to={item.to} end={item.end} className={({ isActive }) => `nav-link ${isActive ? 'active' : ''}`}>
      <Icon name={item.icon} size={19}/><span>{t(item.key)}</span><i aria-hidden="true"/>
    </NavLink>
  ));
  const mobileNavigation = [...availableUserNavigation, ...(user.role === 'admin' ? adminNavigation.slice(0, 1) : [])];
  const adminSubpageActive = user.role === 'admin' && location.pathname.startsWith('/admin/');

  return (
    <div className="app-shell">
      <a className="skip-link" href="#main-content">{t('common.skipToContent')}</a>
      {menuOpen && <button type="button" tabIndex={-1} aria-hidden="true" className="sidebar-scrim" onClick={closeMenu}/>}
      <aside ref={sidebarRef} className={`sidebar ${menuOpen ? 'open' : ''}`} id="primary-sidebar" aria-label={t('nav.primary')} role={isMobile && menuOpen ? 'dialog' : undefined} aria-modal={isMobile && menuOpen ? true : undefined} tabIndex={-1} inert={isMobile && !menuOpen ? true : undefined} aria-hidden={isMobile && !menuOpen}>
        <div className="sidebar-top"><Brand/><IconButton className="sidebar-close" icon="x" label={t('nav.collapse')} onClick={closeMenu}/></div>
        <nav className="sidebar-nav">
          <p className="nav-section-label">{t('nav.workspace')}</p>
          {navigation(availableUserNavigation)}
          {user.role === 'admin' && <><p className="nav-section-label admin-label">{t('nav.administration')}</p>{navigation(adminNavigation)}</>}
        </nav>
        <div className="sidebar-footer">
          <div className="account-chip"><span className="avatar">{user.username.slice(0, 1).toUpperCase()}</span><div><strong>{user.username}</strong><span>{t(user.role === 'admin' ? 'common.admin' : 'common.user')}</span></div><span className={`presence ${user.enabled ? '' : 'disabled'}`}/></div>
          {logoutError && <div className="logout-error" role="alert"><span>{t('nav.logoutFailed')}</span><button type="button" onClick={handleLogout} disabled={signingOut}>{t('common.retry')}</button></div>}
          <button type="button" className="logout-button" onClick={handleLogout} disabled={signingOut}><Icon name="logout" size={18}/><span>{signingOut ? t('common.loading') : t('nav.logout')}</span></button>
        </div>
      </aside>
      <div className="app-content" ref={appContentRef}>
        <header className="topbar">
          <div className="topbar-leading"><IconButton className="menu-button" icon="menu" label={t('nav.open')} aria-expanded={menuOpen} aria-controls="primary-sidebar" onClick={openMenu}/><div className="mobile-brand"><Brand/></div></div>
          <div className="topbar-context"><span className="topbar-kicker">MEZD / CONNECT</span><span>{t('app.tagline')}</span></div>
          <div className="topbar-actions"><ThemeSwitch/><LanguageSwitch/></div>
        </header>
        <main ref={mainRef} id="main-content" className="main-content" tabIndex={-1}><Outlet/></main>
        <footer className="app-footer"><span>Mezd Panel</span><span>{t('app.footer')}</span></footer>
      </div>
      <nav ref={mobileNavRef} className="mobile-nav" aria-label={t('nav.primary')}>
        {mobileNavigation.map((item) => (
          <NavLink key={item.to} to={item.to} end={item.end} className={({ isActive }) => `mobile-nav-link ${isActive ? 'active' : ''}`}>
            <Icon name={item.icon} size={20}/><span>{t(item.key)}</span>
          </NavLink>
        ))}
        <button type="button" className={`mobile-nav-link ${menuOpen || adminSubpageActive ? 'active' : ''}`} aria-label={t('nav.open')} aria-expanded={menuOpen} aria-controls="primary-sidebar" onClick={openMenu}>
          <Icon name="menu" size={20}/><span>{t('nav.open')}</span>
        </button>
      </nav>
    </div>
  );
}
