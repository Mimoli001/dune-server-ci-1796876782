ALTER TABLE traffic_state ADD COLUMN accounted_up BIGINT NOT NULL DEFAULT 0 CHECK(accounted_up>=0);
ALTER TABLE traffic_state ADD COLUMN accounted_down BIGINT NOT NULL DEFAULT 0 CHECK(accounted_down>=0);

-- Preserve the pre-migration aggregate. Its historical upload/download split is unknown,
-- so it is represented as download while all future deltas retain their real direction.
UPDATE traffic_state SET accounted_down=(SELECT used_bytes FROM users WHERE users.id=traffic_state.user_id) WHERE EXISTS(SELECT 1 FROM users WHERE users.id=traffic_state.user_id);
