import { HealthDonut } from '../../components/Charts';
import { Icon } from '../../components/Icon';
import type { IconName } from '../../components/Icon';
import { Badge, Button, Card, ErrorState, LoadingBlock, PageHeader, StatusBadge } from '../../components/ui';
import { useLanguage } from '../../context/LanguageContext';
import { useRemoteData } from '../../hooks/useRemoteData';
import { api } from '../../lib/api';
import { formatBytes, formatDate, formatNumber, relativeTime } from '../../lib/format';

function StatCard({ label, value, icon, tone, meta }: { label: string; value: string; icon: IconName; tone: string; meta?: string }) {
  return <Card className="admin-stat-card"><div className="admin-stat-heading"><span className={`stat-icon ${tone}`}><Icon name={icon}/></span>{meta && <span className="stat-meta">{meta}</span>}</div><p>{label}</p><strong>{value}</strong></Card>;
}

export default function AdminDashboardPage() {
  const { t, language } = useLanguage();
  const { data, loading, error, reload } = useRemoteData(api.admin.overview);
  const usersDisabled = data?.users_disabled ?? 0;
  const attention = (data?.users_expired ?? 0) + (data?.users_exhausted ?? 0) + usersDisabled;
  return (
    <div className="page admin-dashboard-page">
      <PageHeader eyebrow={t('admin.eyebrow')} title={t('admin.title')} subtitle={t('admin.subtitle')} actions={<Button variant="secondary" icon="refresh" onClick={reload} disabled={loading}>{t('common.refresh')}</Button>}/>
      {error ? <Card><ErrorState error={error} onRetry={reload}/></Card> : loading && !data ? <LoadingBlock rows={7}/> : data && <>
        <div className="admin-stats-grid">
          <StatCard label={t('admin.totalUsers')} value={formatNumber(data.users_total, language)} icon="users" tone="blue"/>
          <StatCard label={t('admin.activeUsers')} value={formatNumber(data.users_active, language)} icon="activity" tone="mint"/>
          <StatCard label={t('admin.expiredUsers')} value={formatNumber(data.users_expired, language)} icon="clock" tone="amber"/>
          <StatCard label={t('admin.exhaustedUsers')} value={formatNumber(data.users_exhausted, language)} icon="database" tone="rose"/>
          <StatCard label={t('admin.disabledUsers')} value={formatNumber(usersDisabled, language)} icon="power" tone="amber"/>
        </div>
        <div className="admin-overview-grid">
          <Card className="health-card"><div className="card-header"><div><h2>{t('admin.accountHealth')}</h2><p>{t('admin.accountHealthText')}</p></div><Badge tone={attention > 0 ? 'warning' : 'success'}>{attention > 0 ? t('admin.needsAttention', { count: formatNumber(attention, language) }) : t('admin.allHealthy')}</Badge></div><div className="health-card-body"><HealthDonut active={data.users_active} expired={data.users_expired} exhausted={data.users_exhausted} disabled={usersDisabled} total={data.users_total}/><div className="health-legend"><div><span className="legend-dot active"/><p>{t('common.active')}</p><strong>{formatNumber(data.users_active, language)}</strong><small>{formatNumber(data.users_total ? Math.round(data.users_active / data.users_total * 100) : 0, language)}%</small></div><div><span className="legend-dot expired"/><p>{t('common.expired')}</p><strong>{formatNumber(data.users_expired, language)}</strong><small>{formatNumber(data.users_total ? Math.round(data.users_expired / data.users_total * 100) : 0, language)}%</small></div><div><span className="legend-dot exhausted"/><p>{t('common.exhausted')}</p><strong>{formatNumber(data.users_exhausted, language)}</strong><small>{formatNumber(data.users_total ? Math.round(data.users_exhausted / data.users_total * 100) : 0, language)}%</small></div><div><span className="legend-dot disabled"/><p>{t('common.disabled')}</p><strong>{formatNumber(usersDisabled, language)}</strong><small>{formatNumber(data.users_total ? Math.round(usersDisabled / data.users_total * 100) : 0, language)}%</small></div></div></div></Card>
          <div className="infrastructure-column">
            <Card className="traffic-total-card"><span className="stat-icon violet"><Icon name="database"/></span><div><p>{t('admin.totalTraffic')}</p><strong>{formatBytes(data.bytes_total, language)}</strong><span>{t('admin.totalUsers')}: {formatNumber(data.users_total, language)}</span></div><Icon className="traffic-watermark" name="activity" size={96}/></Card>
            <Card className="infrastructure-card"><div className="card-header"><div><h2>{t('admin.infrastructure')}</h2></div><Icon name="server"/></div><div className="infrastructure-row"><span className="infra-icon"><Icon name="tunnel"/></span><div><p>{t('admin.tunnel')}</p><strong dir="ltr">{data.tunnel?.quick_hostname || '—'}</strong></div>{data.tunnel ? <StatusBadge status={data.tunnel.status}/> : <Badge>{t('common.none')}</Badge>}</div><div className="infrastructure-row"><span className="infra-icon"><Icon name="shield"/></span><div><p>{t('admin.checkpoint')}</p><strong>{data.checkpoint ? relativeTime(data.checkpoint.last_success_at, language) : t('admin.noCheckpoint')}</strong><span>{data.checkpoint && formatDate(data.checkpoint.last_success_at, language, true)}</span></div>{data.checkpoint && <StatusBadge status={data.checkpoint.status}/>}</div></Card>
          </div>
        </div>
      </>}
    </div>
  );
}
