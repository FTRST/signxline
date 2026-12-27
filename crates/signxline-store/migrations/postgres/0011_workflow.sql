-- oldest-server: this
ALTER TABLE envelope ADD COLUMN policy_version BIGINT NOT NULL DEFAULT 0 CHECK (policy_version >= 0);

CREATE TABLE workflow (
    envelope_id TEXT PRIMARY KEY NOT NULL REFERENCES envelope(id) ON DELETE CASCADE,
    generation BIGINT NOT NULL CHECK (generation > 0),
    definition TEXT NOT NULL,
    phase TEXT NOT NULL CHECK (phase IN ('draft', 'armed', 'routing', 'waiting',
        'delivered', 'sealing', 'completed', 'declined', 'voided')),
    current_step_id TEXT,
    manual_hold BOOLEAN NOT NULL,
    schedule_ready BOOLEAN NOT NULL,
    armed_at BIGINT,
    send_due BIGINT,
    released_at BIGINT,
    expires_at BIGINT,
    notification TEXT,
    visibility_enabled BOOLEAN NOT NULL,
    failure_code TEXT
);
