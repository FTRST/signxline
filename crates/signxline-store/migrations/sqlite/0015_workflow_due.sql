-- oldest-server: this
ALTER TABLE envelope ADD COLUMN timer_generation INTEGER NOT NULL DEFAULT 0 CHECK (timer_generation >= 0);

CREATE TABLE workflow_due (
    envelope_id TEXT NOT NULL REFERENCES envelope(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('expiry','warning','reminder','dispatch','delay')),
    subject TEXT NOT NULL CHECK (subject <> ''),
    generation INTEGER NOT NULL CHECK (generation > 0),
    occurrence INTEGER NOT NULL CHECK (occurrence >= 0),
    due_at INTEGER NOT NULL,
    retry_at INTEGER NOT NULL CHECK (retry_at >= due_at),
    PRIMARY KEY (envelope_id, kind, subject)
);
CREATE INDEX workflow_eligible ON workflow_due(retry_at, envelope_id, kind, subject);
