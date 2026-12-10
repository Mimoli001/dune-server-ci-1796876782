import { Button, Card, EmptyState, ErrorState, LoadingBlock, PageHeader } from '../../components/ui';
import { useLanguage } from '../../context/LanguageContext';
import { useRemoteData } from '../../hooks/useRemoteData';
import { api } from '../../lib/api';
import { formatDate } from '../../lib/format';

export default function AuditPage() {
  const { t, language } = useLanguage();
  const { data, loading, error, reload } = useRemoteData(api.admin.audit);
  return <div className="page audit-page">
    <PageHeader eyebrow={t('audit.eyebrow')} title={t('audit.title')} subtitle={t('audit.subtitle')} actions={<Button variant="secondary" icon="refresh" onClick={reload}>{t('common.refresh')}</Button>}/>
    <Card>{data && data.length >= 200 && <p className="field-hint">{t('audit.latest')}</p>}
      {error ? <ErrorState error={error} onRetry={reload}/> : loading && !data ? <LoadingBlock rows={7}/> : data?.length ? <div className="table-scroll"><table className="data-table"><thead><tr><th>{t('audit.action')}</th><th>{t('audit.actor')}</th><th>{t('audit.target')}</th><th>{t('audit.date')}</th><th>{t('common.details')}</th></tr></thead><tbody>{data.map((entry) => <tr key={entry.id}><td><strong dir="ltr">{entry.action}</strong></td><td dir="ltr">{entry.actor_user_id || t('common.system')}</td><td dir="ltr">{entry.target_id || '—'}</td><td>{formatDate(entry.created_at, language, true)}</td><td><details><summary>{t('common.details')}</summary><pre dir="ltr">{JSON.stringify(entry.details, null, 2)}</pre></details></td></tr>)}</tbody></table></div> : <EmptyState icon="audit" title={t('audit.empty')} text={t('audit.emptyText')}/>}
    </Card>
  </div>;
}
