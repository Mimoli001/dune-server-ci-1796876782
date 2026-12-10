import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { UsageChart } from '../components/Charts';
import { LanguageProvider } from '../context/LanguageContext';
import ConfigsPage from '../pages/ConfigsPage';
import type { ConfigLink } from '../types';

const links: ConfigLink[] = [{
  name: 'DNS resolver',
  uri: 'masterdnsvpn://user-secret',
  protocol: 'masterdnsvpn',
  route: 'dns',
  country_code: 'US',
  city_en: 'New York',
  city_fa: 'نیویورک',
}];

const mocks = vi.hoisted(() => ({ configs: vi.fn() }));

vi.mock('../lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/api')>();
  return {
    ...actual,
    api: {
      me: {
        configs: mocks.configs,
      },
    },
  };
});

describe('configuration secrecy and protocol guidance', () => {
  it('hides URI and QR secrets until reveal and gives MasterDnsVPN-specific guidance', async () => {
    mocks.configs.mockResolvedValue({
      subscription_url: 'https://subscription-secret',
      direct: { ...links[0], protocol: 'vless', route: 'direct', uri: 'vless://direct-secret' },
      tunnel: null,
      servers: links,
    });
    render(<LanguageProvider><ConfigsPage/></LanguageProvider>);
    await waitFor(() => expect(screen.getByText('DNS resolver')).toBeInTheDocument());
    expect(screen.queryByText('masterdnsvpn://user-secret')).not.toBeInTheDocument();
    expect(screen.queryByText('https://subscription-secret')).not.toBeInTheDocument();
    expect(screen.getByText(/Use the MasterDnsVPN client/)).toBeInTheDocument();

    const revealButtons = screen.getAllByRole('button', { name: 'Reveal connection details' });
    fireEvent.click(revealButtons[1]);
    expect(screen.getByText(/Generic VLESS, VMess and Trojan clients cannot/)).toBeInTheDocument();
    expect(screen.getByText('masterdnsvpn://user-secret')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Copy link' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Hide connection details' }));
    expect(screen.queryByText('masterdnsvpn://user-secret')).not.toBeInTheDocument();
  });

  it('offers a labelled 30-day chart and equivalent accessible data table', () => {
    render(<LanguageProvider><UsageChart samples={[{ bucket: '2026-12-01T00:00:00Z', upload_bytes: 1024, download_bytes: 2048 }]}/></LanguageProvider>);
    expect(screen.getAllByText('Daily upload and download for the last 30 days')).toHaveLength(2);
    fireEvent.click(screen.getByText('View chart data as a table'));
    expect(screen.getByRole('table')).toBeInTheDocument();
    expect(screen.getByRole('columnheader', { name: 'Upload' })).toBeInTheDocument();
    expect(screen.getByRole('columnheader', { name: 'Download' })).toBeInTheDocument();
  });
});
