import { Icon } from '../../components/Icon';
import { Badge, Button, Card, EmptyState, ErrorState, LoadingBlock, PageHeader } from '../../components/ui';
import { useLanguage } from '../../context/LanguageContext';
import { useRemoteData } from '../../hooks/useRemoteData';
import { api } from '../../lib/api';
import { formatDate, relativeTime } from '../../lib/format';

export default function IncidentsPage() {
  const { t, language } = useLanguage();
  const { data, loading, error, reload } = useRemoteData(api.admin.incidents);
  const open = data?.filter((incident) => !['resolved', 'closed'].includes(incident.status.toLowerCase())).length || 0;
  return <div className="page incidents-page">
    <PageHeader eyebrow={t('incidents.eyebrow')} title={t('incidents.title')} subtitle={t('incidents.subtitle')} actions={<Button variant="secondary" icon="refresh" onClick={reload}>{t('common.refresh')}</Button>}/>
    {data && data.length > 0 && <div className="incident-summary"><div><span className={`status-dot ${open ? 'warning' : ''}`}/><strong>{open ? `${open} ${t('incidents.open')}` : t('incidents.empty')}</strong></div><span>{data.length >= 100 ? t('incidents.latest') : t('incidents.total', { count: data.length })}</span></div>}
    {error ? <Card><ErrorState error={error} onRetry={reload}/></Card> : loading && !data ? <Card><LoadingBlock rows={6}/></Card> : data?.length ? <div className="incident-timeline">{data.map((incident) => {
      const resolved = ['resolved', 'closed'].includes(incident.status.toLowerCase());
      return <Card className={`incident-card ${resolved ? 'resolved' : ''}`} key={incident.id}><div className="incident-marker"><span><Icon name={resolved ? 'check' : 'alert'} size={18}/></span><i/></div><div className="incident-content"><div className="incident-top"><div><div className="incident-badges"><Badge tone={resolved ? 'success' : incident.severity === 'critical' ? 'danger' : 'warning'}>{incident.status}</Badge>{incident.severity && <Badge dot={false}>{incident.severity}</Badge>}</div><h2>{incident.kind.replaceAll('_', ' ')}</h2></div><time>{relativeTime(incident.started_at || incident.created_at, language)}</time></div><div className="incident-context">{typeof incident.sanitized_context?.hostname === 'string' && <code dir="ltr">{incident.sanitized_context.hostname}</code>}{typeof incident.sanitized_context?.upstream === 'string' && <span>{t('tunnels.upstream')}: <code dir="ltr">{incident.sanitized_context.upstream}</code></span>}{typeof incident.sanitized_context?.last_ai_message === 'string' && <p>{incident.sanitized_context.last_ai_message}</p>}</div><div className="incident-times"><span><Icon name="clock" size={15}/>{formatDate(incident.started_at || incident.created_at, language, true)}</span>{incident.resolved_at && <span><Icon name="check" size={15}/>{t('incidents.resolved')} {formatDate(incident.resolved_at, language, true)}</span>}</div></div></Card>;
    })}</div> : <Card><EmptyState icon="shield" title={t('incidents.empty')} text={t('incidents.emptyText')}/></Card>}
  </div>;
}
