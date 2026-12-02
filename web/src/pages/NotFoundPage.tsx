import { Link } from 'react-router-dom';
import { Button, EmptyState } from '../components/ui';
import { useLanguage } from '../context/LanguageContext';

export default function NotFoundPage() {
  const { t } = useLanguage();
  return <div className="not-found"><span className="error-code">404</span><EmptyState icon="link" title={t('notFound.title')} text={t('notFound.text')} action={<Link to="/"><Button>{t('notFound.action')}</Button></Link>}/></div>;
}
