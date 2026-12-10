import { Component } from 'react';
import type { ErrorInfo, ReactNode } from 'react';
import { Link, useLocation } from 'react-router-dom';
import { useLanguage } from '../context/LanguageContext';
import { Button, Card, EmptyState } from './ui';

interface BoundaryProps {
  children: ReactNode;
  fallback: ReactNode;
}

class Boundary extends Component<BoundaryProps, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidCatch(_error: Error, _info: ErrorInfo) {
    // Rendering a localized, secret-free fallback is sufficient; do not leak payloads to logs.
  }

  render() {
    return this.state.failed ? this.props.fallback : this.props.children;
  }
}

function Fallback({ root = false }: { root?: boolean }) {
  const { t } = useLanguage();
  const content = (
    <Card>
      <EmptyState
        icon="alert"
        title={t('errors.boundaryTitle')}
        text={t('errors.boundaryText')}
        action={<div className="page-actions">
          <Button onClick={() => window.location.reload()}>{t('errors.reloadView')}</Button>
          {!root && <Link className="button button-secondary button-md" to="/">{t('notFound.action')}</Link>}
        </div>}
      />
    </Card>
  );
  return root ? <main className="app-loading error-boundary-root">{content}</main> : content;
}

export function RootErrorBoundary({ children }: { children: ReactNode }) {
  return <Boundary fallback={<Fallback root/>}>{children}</Boundary>;
}

export function RouteErrorBoundary({ children }: { children: ReactNode }) {
  const location = useLocation();
  return <Boundary key={location.pathname} fallback={<Fallback/>}>{children}</Boundary>;
}
