-- Plan 1.1: the durable job queue. 0001's placeholder `job` table never held
-- rows, so it is replaced. Times here are milliseconds since the Unix epoch,
-- which compare as numbers (RFC 3339 text with fractions does not).

DROP TABLE job;

CREATE TABLE job (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    payload TEXT NOT NULL,
    status TEXT NOT NULL,
    attempts INTEGER NOT NULL,
    max_attempts INTEGER NOT NULL,
    run_at INTEGER NOT NULL,
    locked_by TEXT,
    locked_until INTEGER,
    last_error TEXT,
    dedupe_key TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX job_due ON job (status, run_at);
CREATE UNIQUE INDEX job_dedupe ON job (dedupe_key) WHERE status IN ('queued', 'running');
