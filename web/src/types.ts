export type Language = 'en' | 'fa';
export type Role = 'admin' | 'user';
export type UserId = string | number;

export interface User {
  id: UserId;
  username: string;
  role: Role;
  quota_bytes: number;
  used_bytes: number;
  expires_at: string | null;
  enabled: boolean;
  language: Language;
  telegram_id: number | string | null;
  has_service_identity?: boolean;
}

export interface AuthResponse {
  user: User;
  csrf_token: string;
}

export interface UsageSample {
  bucket: string;
  upload_bytes: number;
  download_bytes: number;
}

export interface Usage {
  summary: {
    quota_bytes: number;
    used_bytes: number;
    remaining_bytes: number;
    expires_at: string | null;
  };
  samples: UsageSample[];
}

export interface DomainUsage {
  domain: string;
  rank: number;
  category: string | null;
  connections: number;
  observed_bytes: number | null;
}

export type ProxyProtocol = 'vless' | 'vmess' | 'trojan' | 'masterdnsvpn';

export interface ConfigLink {
  name: string;
  uri: string;
  protocol: ProxyProtocol;
  route: 'direct' | 'quick' | 'dns';
  country_code: string;
  city_en: string;
  city_fa: string;
}

export interface Configs {
  subscription_url: string;
  direct: ConfigLink;
  tunnel: ConfigLink | null;
  servers: ConfigLink[];
  generated_at?: string;
}

export interface SessionInfo {
  id: string;
  device_name: string | null;
  auth_method: 'cookie' | 'bearer';
  current: boolean;
  created_at: string;
  last_active: string | null;
  expires_at: string;
}

export interface AdminOverview {
  users_total: number;
  users_active: number;
  users_expired: number;
  users_exhausted: number;
  users_disabled?: number;
  bytes_total: number;
  ai_enabled?: boolean;
  tunnel: { quick_hostname: string; status: string } | null;
  checkpoint: { last_success_at: string; status: string } | null;
}

export interface AdminUser extends User {
  created_at?: string;
  updated_at?: string;
  last_online_at?: string | null;
}

export interface Tunnel {
  id?: UserId;
  quick_hostname: string;
  upstream_hostname?: string;
  status: string;
  created_at?: string;
  activated_at?: string | null;
  retired_at?: string | null;
  last_healthcheck_at?: string | null;
}

export interface Incident {
  id: UserId;
  kind: string;
  sanitized_context?: Record<string, unknown>;
  status: string;
  severity?: string;
  started_at?: string;
  created_at?: string;
  resolved_at?: string | null;
}

export interface AuditEntry {
  id: number;
  actor_user_id: UserId | null;
  action: string;
  target_id: string | null;
  details: Record<string, unknown>;
  created_at: string;
}

export interface AiChatResponse {
  conversation_id?: string;
  message: string;
}
