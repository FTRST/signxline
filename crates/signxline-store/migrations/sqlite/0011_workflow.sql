-- oldest-server: this
ALTER TABLE envelope ADD COLUMN policy_version INTEGER NOT NULL DEFAULT 0 CHECK (policy_version >= 0);

CREATE TABLE workflow (
    envelope_id TEXT PRIMARY KEY NOT NULL REFERENCES envelope(id) ON DELETE CASCADE,
    generation INTEGER NOT NULL CHECK (generation > 0),
    definition TEXT NOT NULL,
    phase TEXT NOT NULL CHECK (phase IN ('draft', 'armed', 'routing', 'waiting',
        'delivered', 'sealing', 'completed', 'declined', 'voided')),
    current_step_id TEXT,
    manual_hold INTEGER NOT NULL CHECK (manual_hold IN (0, 1)),
    schedule_ready INTEGER NOT NULL CHECK (schedule_ready IN (0, 1)),
    armed_at INTEGER,
    send_due INTEGER,
    released_at INTEGER,
    expires_at INTEGER,
    notification TEXT,
    visibility_enabled INTEGER NOT NULL CHECK (visibility_enabled IN (0, 1)),
    failure_code TEXT
);
