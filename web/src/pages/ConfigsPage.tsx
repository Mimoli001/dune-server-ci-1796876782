import { useEffect, useId, useState } from 'react';
import { QRCodeSVG } from 'qrcode.react';
import { Icon } from '../components/Icon';
import type { IconName } from '../components/Icon';
import { Button, Card, CopyButton, EmptyState, ErrorState, LoadingBlock, Notice, PageHeader } from '../components/ui';
import { useLanguage } from '../context/LanguageContext';
import { useRemoteData } from '../hooks/useRemoteData';
import { api } from '../lib/api';
import type { ConfigLink, ProxyProtocol } from '../types';

const protocolNames: Record<ProxyProtocol, string> = {
  vless: 'VLESS',
  vmess: 'VMess',
  trojan: 'Trojan',
  masterdnsvpn: 'MasterDnsVPN',
};

function protocolKey(protocol: ProxyProtocol) {
  return protocol.charAt(0).toUpperCase() + protocol.slice(1);
}

function ConfigCard({ title, text, link, icon, featured = false, subscription = false }: { title: string; text: string; link: ConfigLink; icon: IconName; featured?: boolean; subscription?: boolean }) {
  const { t } = useLanguage();
  const [revealed, setRevealed] = useState(false);
  const secretId = useId();
  useEffect(() => setRevealed(false), [link.uri]);
  const suffix = subscription ? 'Subscription' : protocolKey(link.protocol);
  const clientGuidance = t(`configs.client${suffix}`);
  const qrGuidance = t(`configs.qr${suffix}`);

  return (
    <Card className={`config-card ${featured ? 'featured' : ''}`}>
      <div className="config-info">
        <div className="config-title"><span className={`stat-icon ${featured ? 'mint' : 'violet'}`}><Icon name={icon}/></span><div><h2>{title}</h2><span>{link.name}</span></div></div>
        <p>{text}</p>
        <p className="config-client-guidance"><Icon name="info" size={16}/><span>{clientGuidance}</span></p>
        <div className="config-link-field">
          <label htmlFor={secretId}>{t('configs.link')}</label>
          <div>
            <code id={secretId} dir="ltr">{revealed ? link.uri : t('configs.hiddenSecret')}</code>
            <Button type="button" variant="secondary" size="sm" icon={revealed ? 'eyeOff' : 'eye'} aria-expanded={revealed} aria-controls={secretId} onClick={() => setRevealed((value) => !value)}>{revealed ? t('configs.hide') : t('configs.reveal')}</Button>
            {revealed && <CopyButton value={link.uri} label={t('configs.copyLink')}/>}
          </div>
        </div>
      </div>
      <div className="qr-container">
        {revealed ? <div className="qr-code" dir="ltr" role="img" aria-label={`${t('configs.qr')}: ${qrGuidance}`}><QRCodeSVG value={link.uri} size={featured ? 184 : 156} bgColor="#ffffff" fgColor="#111722" level="M" marginSize={1}/></div> : <div className="qr-hidden"><Icon name="shield" size={28}/><span>{t('configs.qrHidden')}</span></div>}
        <strong>{t('configs.qr')}</strong>
        <span>{revealed ? qrGuidance : t('configs.reveal')}</span>
      </div>
    </Card>
  );
}

export default function ConfigsPage() {
  const { t, language } = useLanguage();
  const { data, error, loading, reload } = useRemoteData(api.me.configs);
  return (
    <div className="page configs-page">
      <PageHeader eyebrow={t('configs.eyebrow')} title={t('configs.title')} subtitle={t('configs.subtitle')} actions={<Button variant="secondary" icon="refresh" onClick={reload} disabled={loading}>{loading ? t('common.refreshing') : t('common.refresh')}</Button>}/>
      <Notice tone="warning"><Icon name="shield" size={18}/>{t('configs.security')}</Notice>
      {error ? <Card><ErrorState error={error} onRetry={reload}/></Card> : loading && !data ? <LoadingBlock rows={6}/> : data && <div className="configs-list">
        <ConfigCard subscription title={t('configs.subscription')} text={t('configs.subscriptionText')} link={{ ...data.direct, name: t('configs.subscription'), uri: data.subscription_url }} icon="refresh" featured/>
        {data.servers.map((link) => <ConfigCard key={`${link.protocol}-${link.route}-${link.name}`} title={`${protocolNames[link.protocol]} · ${t(link.route === 'direct' ? 'configs.direct' : link.route === 'dns' ? 'configs.masterDns' : 'configs.tunnel')} · ${language === 'fa' ? link.city_fa : link.city_en}`} text={t(link.route === 'direct' ? 'configs.directText' : link.route === 'dns' ? 'configs.masterDnsText' : 'configs.tunnelText')} link={link} icon={link.route === 'direct' ? 'link' : 'tunnel'}/>) }
        {data.servers.length === 0 && <Card><EmptyState icon="server" title={t('configs.empty')}/></Card>}
        {!data.tunnel && <Card><EmptyState icon="tunnel" title={t('configs.tunnel')} text={t('configs.noTunnel')}/></Card>}
      </div>}
    </div>
  );
}
