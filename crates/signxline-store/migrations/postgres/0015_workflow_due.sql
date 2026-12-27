-- oldest-server: this
ALTER TABLE envelope ADD COLUMN timer_generation BIGINT NOT NULL DEFAULT 0 CHECK (timer_generation >= 0);

CREATE TABLE workflow_due (
    envelope_id TEXT NOT NULL REFERENCES envelope(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('expiry','warning','reminder','dispatch','delay')),
    subject TEXT NOT NULL CHECK (subject <> ''),
    generation BIGINT NOT NULL CHECK (generation > 0),
    occurrence BIGINT NOT NULL CHECK (occurrence >= 0),
    due_at BIGINT NOT NULL,
    retry_at BIGINT NOT NULL CHECK (retry_at >= due_at),
    PRIMARY KEY (envelope_id, kind, subject)
);
CREATE INDEX workflow_eligible ON workflow_due(retry_at, envelope_id, kind, subject);
