import { Link } from 'react-router-dom';
import { UsageChart } from '../components/Charts';
import { Icon } from '../components/Icon';
import { Badge, Button, Card, EmptyState, ErrorState, LoadingBlock, Notice, PageHeader, ProgressBar } from '../components/ui';
import { useAuth } from '../context/AuthContext';
import { useLanguage } from '../context/LanguageContext';
import { useRemoteData } from '../hooks/useRemoteData';
import { api } from '../lib/api';
import { clampPercent, formatBytes, formatDate, formatNumber } from '../lib/format';
import { hasServiceIdentity } from '../lib/access';
import { useMinuteTicker } from '../hooks/useMinuteTicker';

export default function OverviewPage() {
  const { user } = useAuth();
  const { t, language } = useLanguage();
  const { data: usage, error, loading, reload } = useRemoteData(api.me.usage);
  const domains = useRemoteData(api.me.domains);
  const now = useMinuteTicker();
  const reloadAll = () => { reload(); domains.reload(); };
  if (!user) return null;

  const serviceIdentity = hasServiceIdentity(user);
  const summary = usage?.summary;
  const quota = summary?.quota_bytes ?? user.quota_bytes;
  const used = summary?.used_bytes ?? user.used_bytes;
  const remaining = summary?.remaining_bytes ?? Math.max(0, quota - used);
  const expiresAt = summary?.expires_at ?? user.expires_at;
  const percent = clampPercent(used, quota);
  const expiryTime = expiresAt ? new Date(expiresAt).getTime() : null;
  const invalidExpiry = expiryTime !== null && !Number.isFinite(expiryTime);
  const millisecondsLeft = expiryTime === null || invalidExpiry ? null : Math.max(0, expiryTime - now);
  const daysLeft = millisecondsLeft === null ? null : Math.ceil(millisecondsLeft / 86_400_000);
  const expired = !invalidExpiry && millisecondsLeft === 0;
  const exhausted = quota > 0 && used >= quota;
  const serviceStatus = !user.enabled ? 'disabled' : expired ? 'expired' : exhausted ? 'exhausted' : 'active';
  const timeLabel = invalidExpiry ? t('common.unknown') : millisecondsLeft === null ? t('overview.unlimited') : expired
    ? t('overview.expired') : daysLeft && daysLeft >= 2
      ? t('overview.days', { count: formatNumber(daysLeft, language) })
      : t('overview.hours', { count: formatNumber(Math.max(1, Math.ceil((millisecondsLeft || 0) / 3_600_000)), language) });

  return (
    <div className="page overview-page">
      <PageHeader eyebrow={t('overview.eyebrow')} title={t('overview.title', { name: user.username })} subtitle={t('overview.subtitle')} actions={<Button variant="secondary" icon="refresh" onClick={reloadAll} disabled={loading}>{t('common.refresh')}</Button>}/>
      {!user.enabled && <Notice tone="warning">{t('overview.accountDisabled')}</Notice>}
      {error ? <Card><ErrorState error={error} onRetry={reload}/></Card> : loading && !usage ? <div className="stats-grid"><Card><LoadingBlock rows={2}/></Card><Card><LoadingBlock rows={2}/></Card></div> : <>
        <div className="stats-grid overview-stats">
          <Card className="stat-card time-card"><div className="stat-card-top"><span className="stat-icon mint"><Icon name="clock"/></span><Badge tone={serviceStatus === 'active' ? 'success' : 'danger'}>{t(`common.${serviceStatus}`)}</Badge></div><p>{t('overview.remainingTime')}</p><strong className="stat-value">{timeLabel}</strong><span className="stat-meta">{expiresAt ? t('overview.expiresOn', { date: formatDate(expiresAt, language) }) : t('overview.unlimited')}</span><div className="stat-decoration"><Icon name="clock" size={100}/></div></Card>
          <Card className="stat-card quota-card"><div className="stat-card-top"><span className="stat-icon violet"><Icon name="database"/></span><span className="usage-percent">{formatNumber(Math.round(percent), language)}%</span></div><div className="quota-content"><div><p>{t('overview.dataLeft')}</p><strong className="stat-value">{quota > 0 ? formatBytes(remaining, language) : '∞'}</strong><span className="stat-meta">{quota > 0 ? t('overview.of', { total: formatBytes(quota, language) }) : t('overview.unlimitedData')}</span></div><div className="mini-ring" style={{ '--progress': `${percent * 3.6}deg` } as React.CSSProperties}><span>{formatNumber(Math.round(percent), language)}<small>%</small></span></div></div><ProgressBar value={percent} label={t('overview.usage')} tone={percent >= 100 ? 'danger' : percent >= 85 ? 'warning' : undefined}/></Card>
        </div>
        <div className="overview-content-grid">
          <Card className="usage-card"><div className="card-header"><div><h2>{t('overview.usage')}</h2><p>{t('overview.usageSubtitle')}</p></div><div className="chart-legend"><span className="download">{t('overview.download')}</span><span className="upload">{t('overview.upload')}</span></div></div>{usage?.samples.length ? <UsageChart samples={usage.samples}/> : <EmptyState icon="activity" title={t('overview.noUsage')} text={t('overview.noUsageText')}/>}</Card>
          <div className="overview-side">
            {serviceIdentity && <Card className="quick-start-card"><span className="quick-icon"><Icon name="link"/></span><h2>{t('overview.quickStart')}</h2><p>{t('overview.quickStartText')}</p><Link className="button button-secondary button-md" to="/configs">{t('overview.viewConfigs')}<Icon name="arrow" size={17}/></Link></Card>}
            <Card className="total-usage-card"><span className="stat-icon blue"><Icon name="activity"/></span><div><p>{t('overview.totalUsed')}</p><strong>{formatBytes(used, language)}</strong><span>{quota > 0 ? t('overview.used', { percent: formatNumber(Math.round(percent), language) }) : t('overview.unlimitedData')}</span></div></Card>
          </div>
        </div>
        {domains.error && <Notice tone="warning">{t('overview.domainError')} <Button variant="secondary" size="sm" onClick={domains.reload} disabled={domains.loading}>{t('common.retry')}</Button></Notice>}
        {domains.loading && !domains.data && <Card><LoadingBlock rows={3}/></Card>}
        {domains.data && domains.data.length === 0 && <Card><EmptyState icon="activity" title={t('overview.topSites')} text={t('overview.noDomains')}/></Card>}
        {domains.data && domains.data.length > 0 && <Card className="domain-card"><div className="card-header"><div><h2>{t('overview.topSites')}</h2><p>{t('overview.domainNote')}</p></div></div><div className="domain-list">{domains.data.slice(0, 8).map((item) => <div className="domain-row" key={item.domain}><span className="domain-rank">#{item.rank}</span><strong dir="ltr">{item.domain}</strong><div className="domain-bar"><span style={{ width: `${Math.max(4, item.connections / domains.data![0].connections * 100)}%` }}/></div><span>{formatNumber(item.connections, language)} {t('overview.connections')}</span></div>)}</div></Card>}
      </>}
    </div>
  );
}
