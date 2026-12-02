import { QRCodeSVG } from 'qrcode.react';
import { Icon } from '../components/Icon';
import type { IconName } from '../components/Icon';
import { Button, Card, CopyButton, EmptyState, ErrorState, LoadingBlock, Notice, PageHeader } from '../components/ui';
import { useLanguage } from '../context/LanguageContext';
import { useRemoteData } from '../hooks/useRemoteData';
import { api } from '../lib/api';
import type { ConfigLink } from '../types';

function ConfigCard({ title, text, link, icon, featured = false }: { title: string; text: string; link: ConfigLink; icon: IconName; featured?: boolean }) {
  const { t } = useLanguage();
  return (
    <Card className={`config-card ${featured ? 'featured' : ''}`}>
      <div className="config-info"><div className="config-title"><span className={`stat-icon ${featured ? 'mint' : 'violet'}`}><Icon name={icon}/></span><div><h2>{title}</h2><span>{link.name}</span></div></div><p>{text}</p><div className="config-link-field"><label>{t('configs.link')}</label><div><code dir="ltr">{link.uri}</code><CopyButton value={link.uri} label={t('configs.copyLink')}/></div></div></div>
      <div className="qr-container"><div className="qr-code" dir="ltr"><QRCodeSVG value={link.uri} size={featured ? 184 : 156} bgColor="#ffffff" fgColor="#111722" level="M" marginSize={1}/></div><strong>{t('configs.qr')}</strong><span>{t('configs.qrHint')}</span></div>
    </Card>
  );
}

export default function ConfigsPage() {
  const { t } = useLanguage();
  const { data, error, loading, reload } = useRemoteData(api.me.configs);
  return (
    <div className="page configs-page">
      <PageHeader eyebrow={t('configs.eyebrow')} title={t('configs.title')} subtitle={t('configs.subtitle')} actions={<Button variant="secondary" icon="refresh" onClick={reload} disabled={loading}>{t('common.refresh')}</Button>}/>
      <Notice tone="warning"><Icon name="shield" size={18}/>{t('configs.security')}</Notice>
      {error ? <Card><ErrorState error={error} onRetry={reload}/></Card> : loading && !data ? <LoadingBlock rows={6}/> : data && <div className="configs-list">
        <ConfigCard title={t('configs.subscription')} text={t('configs.subscriptionText')} link={{ name: t('configs.subscription'), uri: data.subscription_url }} icon="refresh" featured/>
        <ConfigCard title={t('configs.direct')} text={t('configs.directText')} link={data.direct} icon="link"/>
        {data.tunnel ? <ConfigCard title={t('configs.tunnel')} text={t('configs.tunnelText')} link={data.tunnel} icon="tunnel"/> : <Card><EmptyState icon="tunnel" title={t('configs.tunnel')} text={t('configs.noTunnel')}/></Card>}
      </div>}
    </div>
  );
}
