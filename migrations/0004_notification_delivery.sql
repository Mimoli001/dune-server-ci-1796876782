ALTER TABLE notifications DROP CONSTRAINT notifications_status_check;
ALTER TABLE notifications ADD CONSTRAINT notifications_status_check CHECK(status IN ('pending','sending','sent','failed'));
ALTER TABLE notifications ADD COLUMN next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now();
ALTER TABLE notifications ADD COLUMN claimed_at TIMESTAMPTZ;
CREATE INDEX notifications_delivery_idx ON notifications(status,next_attempt_at,claimed_at);
