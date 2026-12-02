CREATE TABLE users (
    id UUID PRIMARY KEY,
    username TEXT NOT NULL COLLATE "C",
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'user' CHECK (role IN ('admin','user')),
    quota_bytes BIGINT NOT NULL DEFAULT 0 CHECK (quota_bytes >= 0),
    used_bytes BIGINT NOT NULL DEFAULT 0 CHECK (used_bytes >= 0),
    expires_at TIMESTAMPTZ NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    language TEXT NOT NULL DEFAULT 'en' CHECK (language IN ('en','fa')),
    telegram_id BIGINT UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX users_username_ci_unique ON users (lower(username));

CREATE TABLE service_identities (
    user_id UUID PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    vless_uuid UUID NOT NULL UNIQUE,
    subscription_token TEXT NOT NULL UNIQUE,
    ws_path TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_at TIMESTAMPTZ
);

CREATE TABLE sessions (
    id UUID PRIMARY KEY,
    token_hash TEXT NOT NULL UNIQUE,
    csrf_token TEXT NOT NULL,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL,
    last_seen_at TIMESTAMPTZ,
    revoked_at TIMESTAMPTZ
);
CREATE INDEX sessions_user_idx ON sessions(user_id);

CREATE TABLE traffic_state (
    user_id UUID PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    xray_up BIGINT NOT NULL DEFAULT 0,
    xray_down BIGINT NOT NULL DEFAULT 0,
    initialized BOOLEAN NOT NULL DEFAULT FALSE,
    last_sync_at TIMESTAMPTZ,
    last_error TEXT
);

CREATE TABLE traffic_samples (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    bucket TIMESTAMPTZ NOT NULL,
    upload_bytes BIGINT NOT NULL CHECK (upload_bytes >= 0),
    download_bytes BIGINT NOT NULL CHECK (download_bytes >= 0),
    PRIMARY KEY(user_id, bucket)
);
CREATE INDEX traffic_samples_bucket_idx ON traffic_samples(bucket DESC);

CREATE TABLE top_sites (
    rank INTEGER PRIMARY KEY CHECK (rank BETWEEN 1 AND 1000),
    domain TEXT NOT NULL UNIQUE,
    category TEXT,
    enabled BOOLEAN NOT NULL DEFAULT TRUE
);

CREATE TABLE domain_usage_hourly (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    bucket TIMESTAMPTZ NOT NULL,
    domain TEXT NOT NULL,
    connections BIGINT NOT NULL DEFAULT 0 CHECK (connections >= 0),
    observed_bytes BIGINT CHECK (observed_bytes IS NULL OR observed_bytes >= 0),
    PRIMARY KEY(user_id,bucket,domain)
);
CREATE INDEX domain_usage_domain_idx ON domain_usage_hourly(domain,bucket DESC);

CREATE TABLE tunnel_endpoints (
    id UUID PRIMARY KEY,
    quick_hostname TEXT NOT NULL UNIQUE,
    upstream_hostname TEXT NOT NULL,
    action_run_id TEXT,
    status TEXT NOT NULL CHECK (status IN ('probing','active','retired','failed')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    activated_at TIMESTAMPTZ,
    retired_at TIMESTAMPTZ,
    last_healthcheck_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX one_active_tunnel ON tunnel_endpoints(status) WHERE status='active';
CREATE INDEX tunnel_created_idx ON tunnel_endpoints(created_at DESC);

CREATE TABLE checkpoints (
    id UUID PRIMARY KEY,
    kind TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('started','success','failed')),
    snapshot_id TEXT,
    detail TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ
);

CREATE TABLE incidents (
    id UUID PRIMARY KEY,
    kind TEXT NOT NULL,
    severity TEXT NOT NULL CHECK(severity IN ('info','warning','critical')),
    status TEXT NOT NULL CHECK(status IN ('open','resolved','escalated')),
    sanitized_context JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    resolved_at TIMESTAMPTZ
);

CREATE TABLE ai_conversations (
    id UUID PRIMARY KEY,
    admin_user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    language TEXT NOT NULL DEFAULT 'en' CHECK(language IN ('en','fa')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE ai_messages (
    id UUID PRIMARY KEY,
    conversation_id UUID NOT NULL REFERENCES ai_conversations(id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK(role IN ('admin','assistant','system')),
    content TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE action_requests (
    id UUID PRIMARY KEY,
    action_type TEXT NOT NULL,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    status TEXT NOT NULL CHECK(status IN ('proposed','approved','rejected','executing','done','failed')),
    requested_by UUID REFERENCES users(id) ON DELETE SET NULL,
    approved_by UUID REFERENCES users(id) ON DELETE SET NULL,
    result JSONB,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE telegram_link_requests (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    telegram_id BIGINT NOT NULL,
    action TEXT NOT NULL CHECK(action IN ('link','unlink')),
    nonce_hash TEXT NOT NULL UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL,
    consumed_at TIMESTAMPTZ
);
CREATE INDEX telegram_link_nonce_idx ON telegram_link_requests(nonce_hash,action);

CREATE TABLE audit_log (
    id BIGSERIAL PRIMARY KEY,
    actor_user_id UUID REFERENCES users(id) ON DELETE SET NULL,
    action TEXT NOT NULL,
    target_type TEXT,
    target_id TEXT,
    details JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX audit_created_idx ON audit_log(created_at DESC);

CREATE TABLE notifications (
    id UUID PRIMARY KEY,
    user_id UUID REFERENCES users(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    payload JSONB NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','sent','failed')),
    attempts INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    sent_at TIMESTAMPTZ,
    last_error TEXT
);

CREATE OR REPLACE FUNCTION set_updated_at() RETURNS TRIGGER AS $$
BEGIN NEW.updated_at=now(); RETURN NEW; END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER users_updated_at BEFORE UPDATE ON users FOR EACH ROW EXECUTE FUNCTION set_updated_at();
CREATE TRIGGER incidents_updated_at BEFORE UPDATE ON incidents FOR EACH ROW EXECUTE FUNCTION set_updated_at();
CREATE TRIGGER actions_updated_at BEFORE UPDATE ON action_requests FOR EACH ROW EXECUTE FUNCTION set_updated_at();
CREATE TRIGGER conversations_updated_at BEFORE UPDATE ON ai_conversations FOR EACH ROW EXECUTE FUNCTION set_updated_at();
