import { lazy, Suspense } from 'react';
import type { ReactNode } from 'react';
import { Navigate, Route, Routes, useLocation } from 'react-router-dom';
import AppShell from './components/AppShell';
import { Brand } from './components/Icon';
import { RouteErrorBoundary } from './components/ErrorBoundary';
import { Button, Card, EmptyState, LoadingBlock, Spinner } from './components/ui';
import { useAuth } from './context/AuthContext';
import { useLanguage } from './context/LanguageContext';
import LoginPage from './pages/LoginPage';
import { hasServiceIdentity } from './lib/access';
import { errorMessage } from './lib/format';

const OverviewPage = lazy(() => import('./pages/OverviewPage'));
const ConfigsPage = lazy(() => import('./pages/ConfigsPage'));
const AccountPage = lazy(() => import('./pages/AccountPage'));
const AdminDashboardPage = lazy(() => import('./pages/admin/AdminDashboardPage'));
const AdminUsersPage = lazy(() => import('./pages/admin/AdminUsersPage'));
const TunnelsPage = lazy(() => import('./pages/admin/TunnelsPage'));
const IncidentsPage = lazy(() => import('./pages/admin/IncidentsPage'));
const AiPage = lazy(() => import('./pages/admin/AiPage'));
const AuditPage = lazy(() => import('./pages/admin/AuditPage'));
const NotFoundPage = lazy(() => import('./pages/NotFoundPage'));

function Protected({ children, admin = false, service = false }: { children: ReactNode; admin?: boolean; service?: boolean }) {
  const { user, loading, sessionExpired } = useAuth();
  const { t } = useLanguage();
  const location = useLocation();
  if (loading) return <div className="app-loading"><Brand/><Spinner size={25} label={t('common.loading')}/></div>;
  if (!user) return <Navigate to="/login" replace state={{ from: location.pathname, message: sessionExpired ? t('auth.sessionExpired') : undefined }}/>;
  if (admin && user.role !== 'admin') return <Navigate to="/" replace/>;
  if (service && !hasServiceIdentity(user)) return <Navigate to="/" replace/>;
  return children;
}

function PageSuspense({ children }: { children: ReactNode }) {
  return <RouteErrorBoundary><Suspense fallback={<LoadingBlock rows={5}/>}>{children}</Suspense></RouteErrorBoundary>;
}

export default function App() {
  const { loading, startupError, retryStartup } = useAuth();
  const { t } = useLanguage();
  const wrap = (page: ReactNode, admin = false, service = false) => <Protected admin={admin} service={service}><PageSuspense>{page}</PageSuspense></Protected>;

  if (loading) return <div className="app-loading"><Brand/><Spinner size={25} label={t('common.loading')}/></div>;
  if (startupError) {
    return <main className="app-loading"><Card><EmptyState icon="alert" title={t('errors.startupTitle')} text={errorMessage(startupError, t)} action={<Button icon="refresh" onClick={() => void retryStartup()}>{t('common.retry')}</Button>}/></Card></main>;
  }

  return (
    <Routes>
      <Route path="/login" element={<LoginPage/>}/>
      <Route element={<Protected><AppShell/></Protected>}>
        <Route index element={wrap(<OverviewPage/>)}/>
        <Route path="configs" element={wrap(<ConfigsPage/>, false, true)}/>
        <Route path="account" element={wrap(<AccountPage/>)}/>
        <Route path="admin" element={wrap(<AdminDashboardPage/>, true)}/>
        <Route path="admin/users" element={wrap(<AdminUsersPage/>, true)}/>
        <Route path="admin/tunnels" element={wrap(<TunnelsPage/>, true)}/>
        <Route path="admin/incidents" element={wrap(<IncidentsPage/>, true)}/>
        <Route path="admin/ai" element={wrap(<AiPage/>, true)}/>
        <Route path="admin/audit" element={wrap(<AuditPage/>, true)}/>
        <Route path="*" element={wrap(<NotFoundPage/>)}/>
      </Route>
    </Routes>
  );
}
