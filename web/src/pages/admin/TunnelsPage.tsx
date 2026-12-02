import { Icon } from '../../components/Icon';
import { Badge, Button, Card, EmptyState, ErrorState, LoadingBlock, PageHeader, StatusBadge } from '../../components/ui';
import { useLanguage } from '../../context/LanguageContext';
import { useRemoteData } from '../../hooks/useRemoteData';
import { api } from '../../lib/api';
import { formatDate, formatNumber, relativeTime } from '../../lib/format';

export default function TunnelsPage() {
  const { t, language } = useLanguage();
  const tunnels = useRemoteData(api.admin.tunnels);
  const overview = useRemoteData(api.admin.overview);
  const checkpoint = overview.data?.checkpoint;
  return <div className="page tunnels-page">
    <PageHeader eyebrow={t('tunnels.eyebrow')} title={t('tunnels.title')} subtitle={t('tunnels.subtitle')} actions={<Button variant="secondary" icon="refresh" onClick={() => { tunnels.reload(); overview.reload(); }}>{t('common.refresh')}</Button>}/>
    <div className="tunnel-layout">
      <Card className="tunnels-card"><div className="card-header"><div><h2>{t('tunnels.routes')}</h2><p>{t('tunnels.subtitle')}</p></div><span className="stat-icon violet"><Icon name="tunnel"/></span></div>
        {tunnels.error ? <ErrorState error={tunnels.error} onRetry={tunnels.reload}/> : tunnels.loading && !tunnels.data ? <LoadingBlock rows={4}/> : tunnels.data?.length ? <div className="table-scroll"><table className="data-table"><thead><tr><th>{t('tunnels.hostname')}</th><th>{t('common.status')}</th><th>{t('tunnels.protocol')}</th><th>{t('tunnels.latency')}</th><th>{t('tunnels.lastChange')}</th></tr></thead><tbody>{tunnels.data.map((tunnel, index) => <tr key={tunnel.id || tunnel.quick_hostname || index}><td data-label={t('tunnels.hostname')}><div className="hostname"><span className="server-glyph"><Icon name="server" size={17}/></span><div><strong dir="ltr">{tunnel.quick_hostname}</strong>{tunnel.name && <span>{tunnel.name}</span>}</div></div></td><td data-label={t('common.status')}><StatusBadge status={tunnel.status}/></td><td data-label={t('tunnels.protocol')}>{tunnel.protocol || 'VLESS'}</td><td data-label={t('tunnels.latency')}>{tunnel.latency_ms != null ? `${formatNumber(tunnel.latency_ms, language)} ms` : '—'}</td><td data-label={t('tunnels.lastChange')}>{tunnel.last_healthcheck_at || tunnel.activated_at || tunnel.created_at ? relativeTime((tunnel.last_healthcheck_at || tunnel.activated_at || tunnel.created_at)!, language) : '—'}</td></tr>)}</tbody></table></div> : <EmptyState icon="tunnel" title={t('tunnels.empty')}/>} 
      </Card>
      <Card className="checkpoint-card"><div className="checkpoint-visual"><span><Icon name="shield" size={31}/></span><i/><i/><i/></div><Badge tone={checkpoint?.status === 'success' || checkpoint?.status === 'healthy' ? 'success' : 'neutral'}>{checkpoint ? checkpoint.status : t('common.unknown')}</Badge><h2>{t('tunnels.checkpoint')}</h2><p>{t('tunnels.checkpointText')}</p>{overview.error ? <ErrorState error={overview.error} onRetry={overview.reload}/> : overview.loading && !overview.data ? <LoadingBlock rows={2}/> : <div className="checkpoint-time"><span>{t('tunnels.lastSuccess')}</span><strong>{checkpoint ? relativeTime(checkpoint.last_success_at, language) : t('common.never')}</strong><small>{checkpoint ? formatDate(checkpoint.last_success_at, language, true) : t('admin.noCheckpoint')}</small></div>}</Card>
    </div>
  </div>;
}
