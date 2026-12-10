import { Link } from 'react-router-dom';
import { EmptyState } from '../components/ui';
import { useLanguage } from '../context/LanguageContext';
import { useDocumentTitle } from '../hooks/useDocumentTitle';

export default function NotFoundPage() {
  const { t } = useLanguage();
  useDocumentTitle(t('notFound.title'));
  return <div className="not-found"><span className="error-code">404</span><EmptyState icon="link" title={t('notFound.title')} text={t('notFound.text')} action={<Link className="button button-primary button-md" to="/">{t('notFound.action')}</Link>}/></div>;
}
