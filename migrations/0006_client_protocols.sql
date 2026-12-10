-- Native application sessions are separate from browser-cookie sessions. The
-- opaque token itself is never stored; sessions.token_hash remains the lookup key.
ALTER TABLE sessions ADD COLUMN auth_method TEXT NOT NULL DEFAULT 'cookie'
    CHECK (auth_method IN ('cookie','bearer'));
ALTER TABLE sessions ADD COLUMN device_name TEXT;

-- Keep independent baselines for every enabled protocol. A reset on one
-- protocol must never be mistaken for a reset on another protocol.
CREATE TABLE protocol_traffic_state (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    protocol TEXT NOT NULL CHECK (protocol IN ('vless','vmess','trojan','masterdnsvpn')),
    xray_up BIGINT NOT NULL DEFAULT 0 CHECK (xray_up >= 0),
    xray_down BIGINT NOT NULL DEFAULT 0 CHECK (xray_down >= 0),
    initialized BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (user_id, protocol)
);
INSERT INTO protocol_traffic_state (user_id,protocol,xray_up,xray_down,initialized)
SELECT user_id,'vless',xray_up,xray_down,initialized FROM traffic_state;

-- Managed inbound IDs are immutable. Changing or removing one requires a
-- reviewed offline decommission; silently abandoning clients/counters is unsafe.
CREATE TABLE managed_xray_inbounds (
    protocol TEXT PRIMARY KEY CHECK (protocol IN ('vless','vmess','trojan')),
    inbound_id BIGINT NOT NULL UNIQUE CHECK (inbound_id > 0),
    first_seen_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_seen_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- MasterDnsVPN uses direct per-user resolver ports, not a shared encryption key.
-- These values are assigned exactly once and remain stable across every account
-- mutation. A direct resolver deployment does not require NS delegation.
DO $$
BEGIN
    IF (SELECT count(*) FROM service_identities) > 41000 THEN
        RAISE EXCEPTION 'MasterDnsVPN port capacity exceeded; migrate with a reviewed larger-port design';
    END IF;
END
$$;
ALTER TABLE service_identities ADD COLUMN masterdnsvpn_key TEXT;
ALTER TABLE service_identities ADD COLUMN masterdnsvpn_port INTEGER;
WITH numbered AS (
    SELECT user_id,row_number() OVER (ORDER BY created_at,user_id) AS sequence
    FROM service_identities
)
UPDATE service_identities AS identity
SET masterdnsvpn_key=lower(replace(gen_random_uuid()::text,'-','')),
    masterdnsvpn_port=19999+numbered.sequence
FROM numbered
WHERE identity.user_id=numbered.user_id;
ALTER TABLE service_identities ALTER COLUMN masterdnsvpn_key SET NOT NULL;
ALTER TABLE service_identities ALTER COLUMN masterdnsvpn_port SET NOT NULL;
ALTER TABLE service_identities ADD CONSTRAINT service_identities_masterdnsvpn_key_unique UNIQUE(masterdnsvpn_key);
ALTER TABLE service_identities ADD CONSTRAINT service_identities_masterdnsvpn_port_unique UNIQUE(masterdnsvpn_port);
ALTER TABLE service_identities ADD CONSTRAINT service_identities_masterdnsvpn_port_check
    CHECK(masterdnsvpn_port BETWEEN 20000 AND 60999);
ALTER TABLE service_identities ADD CONSTRAINT service_identities_masterdnsvpn_key_check
    CHECK(masterdnsvpn_key ~ '^[A-Za-z0-9_-]{32}$');

-- Never reuse a port (and therefore its resolver UID) after account deletion.
CREATE TABLE masterdnsvpn_port_allocator (
    singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK(singleton),
    next_port INTEGER NOT NULL CHECK(next_port BETWEEN 20000 AND 61000)
);
INSERT INTO masterdnsvpn_port_allocator(singleton,next_port)
SELECT true,COALESCE(MAX(masterdnsvpn_port),19999)+1 FROM service_identities;
