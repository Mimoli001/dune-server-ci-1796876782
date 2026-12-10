import { useId } from 'react';
import { useLanguage } from '../context/LanguageContext';
import { formatBytes, formatDate } from '../lib/format';
import type { UsageSample } from '../types';

export function DonutChart({ value, label, sublabel, size = 156 }: { value: number; label: string; sublabel?: string; size?: number }) {
  const radius = 54;
  const circumference = 2 * Math.PI * radius;
  const safe = Math.min(100, Math.max(0, value));
  return (
    <div className="donut-chart" style={{ width: size, height: size }}>
      <svg viewBox="0 0 132 132" role="img" aria-label={`${label}${sublabel ? ` ${sublabel}` : ''}`}>
        <circle className="donut-track" cx="66" cy="66" r={radius}/>
        <circle className="donut-value" cx="66" cy="66" r={radius} strokeDasharray={circumference} strokeDashoffset={circumference * (1 - safe / 100)}/>
      </svg>
      <div className="donut-label"><strong>{label}</strong>{sublabel && <span>{sublabel}</span>}</div>
    </div>
  );
}

export function UsageChart({ samples }: { samples: UsageSample[] }) {
  const { t, language } = useLanguage();
  const gradientId = useId().replaceAll(':', '');
  const width = 780;
  const height = 278;
  const padding = { top: 20, right: 20, bottom: 44, left: 66 };
  const plotWidth = width - padding.left - padding.right;
  const plotHeight = height - padding.top - padding.bottom;
  const maxValue = Math.max(1, ...samples.flatMap((sample) => [sample.upload_bytes, sample.download_bytes]));
  const niceMax = maxValue * 1.15;
  const x = (index: number) => padding.left + (samples.length <= 1 ? plotWidth / 2 : (index / (samples.length - 1)) * plotWidth);
  const y = (value: number) => padding.top + plotHeight - (value / niceMax) * plotHeight;
  const points = (key: 'upload_bytes' | 'download_bytes') => samples.map((sample, index) => `${x(index)},${y(sample[key])}`).join(' ');
  const area = `${padding.left},${padding.top + plotHeight} ${points('download_bytes')} ${x(samples.length - 1)},${padding.top + plotHeight}`;
  const labelStep = Math.max(1, Math.ceil(samples.length / 5));

  return (
    <div className="usage-chart" dir="ltr">
      <p className="chart-range" dir={language === 'fa' ? 'rtl' : 'ltr'}>{t('overview.daily30')}</p>
      <svg viewBox={`0 0 ${width} ${height}`} role="img" aria-label={`${t('overview.daily30')}: ${t('overview.upload')}, ${t('overview.download')}`} preserveAspectRatio="xMidYMid meet">
        <defs><linearGradient id={gradientId} x1="0" y1="0" x2="0" y2="1"><stop offset="0" stopColor="#72e6bd" stopOpacity=".22"/><stop offset="1" stopColor="#72e6bd" stopOpacity="0"/></linearGradient></defs>
        {Array.from({ length: 5 }, (_, index) => {
          const lineY = padding.top + (index / 4) * plotHeight;
          const value = niceMax * (1 - index / 4);
          return <g key={index}><line className="chart-grid" x1={padding.left} x2={width - padding.right} y1={lineY} y2={lineY}/><text className="chart-axis-label" x={padding.left - 12} y={lineY + 4} textAnchor="end">{formatBytes(value, 'en', 0)}</text></g>;
        })}
        <polygon points={area} fill={`url(#${gradientId})`}/>
        <polyline className="chart-line chart-download" points={points('download_bytes')}/>
        <polyline className="chart-line chart-upload" points={points('upload_bytes')}/>
        {samples.map((sample, index) => <g key={`${sample.bucket}-${index}`}>
          <circle className="chart-point chart-download-fill" cx={x(index)} cy={y(sample.download_bytes)} r="3.5"><title>{`${formatDate(sample.bucket, language, true)} · ${t('overview.download')}: ${formatBytes(sample.download_bytes, language)}`}</title></circle>
          <circle className="chart-point chart-upload-fill" cx={x(index)} cy={y(sample.upload_bytes)} r="3"><title>{`${formatDate(sample.bucket, language, true)} · ${t('overview.upload')}: ${formatBytes(sample.upload_bytes, language)}`}</title></circle>
          {(index % labelStep === 0 || index === samples.length - 1) && <text className="chart-axis-label" x={x(index)} y={height - 14} textAnchor="middle">{Number.isNaN(new Date(sample.bucket).getTime()) ? t('common.unknown') : new Intl.DateTimeFormat(language === 'fa' ? 'fa-IR' : 'en-US', { month: 'short', day: 'numeric' }).format(new Date(sample.bucket))}</text>}
        </g>)}
      </svg>
      <details className="chart-data" dir={language === 'fa' ? 'rtl' : 'ltr'}>
        <summary>{t('overview.chartData')}</summary>
        <div className="table-scroll">
          <table className="data-table chart-data-table">
            <caption>{t('overview.daily30')}</caption>
            <thead><tr><th scope="col">{t('audit.date')}</th><th scope="col">{t('overview.upload')}</th><th scope="col">{t('overview.download')}</th></tr></thead>
            <tbody>{samples.map((sample, index) => <tr key={`data-${sample.bucket}-${index}`}><th scope="row">{formatDate(sample.bucket, language, true)}</th><td>{formatBytes(sample.upload_bytes, language)}</td><td>{formatBytes(sample.download_bytes, language)}</td></tr>)}</tbody>
          </table>
        </div>
      </details>
    </div>
  );
}

export function HealthDonut({ active, expired, exhausted, disabled, total }: { active: number; expired: number; exhausted: number; disabled: number; total: number }) {
  const { t } = useLanguage();
  const safeTotal = Math.max(total, 1);
  const activeLength = (active / safeTotal) * 100;
  const expiredLength = (expired / safeTotal) * 100;
  const exhaustedLength = (exhausted / safeTotal) * 100;
  const disabledLength = (disabled / safeTotal) * 100;
  return (
    <div className="health-donut">
      <svg viewBox="0 0 42 42" role="img" aria-label={`${active} ${t('common.active')}, ${expired} ${t('common.expired')}, ${exhausted} ${t('common.exhausted')}, ${disabled} ${t('common.disabled')}`}>
        <circle className="health-track" cx="21" cy="21" r="15.915" fill="none" strokeWidth="5"/>
        <circle className="health-active" cx="21" cy="21" r="15.915" fill="none" strokeWidth="5" strokeDasharray={`${activeLength} ${100 - activeLength}`} strokeDashoffset="25"/>
        <circle className="health-expired" cx="21" cy="21" r="15.915" fill="none" strokeWidth="5" strokeDasharray={`${expiredLength} ${100 - expiredLength}`} strokeDashoffset={25 - activeLength}/>
        <circle className="health-exhausted" cx="21" cy="21" r="15.915" fill="none" strokeWidth="5" strokeDasharray={`${exhaustedLength} ${100 - exhaustedLength}`} strokeDashoffset={25 - activeLength - expiredLength}/>
        <circle className="health-disabled" cx="21" cy="21" r="15.915" fill="none" strokeWidth="5" strokeDasharray={`${disabledLength} ${100 - disabledLength}`} strokeDashoffset={25 - activeLength - expiredLength - exhaustedLength}/>
      </svg>
      <div><strong>{total}</strong><span>{t('common.total')}</span></div>
    </div>
  );
}
