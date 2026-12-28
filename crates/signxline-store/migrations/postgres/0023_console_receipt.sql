-- oldest-server: 0022
CREATE TABLE console_receipt (
    actor_id TEXT NOT NULL,
    account_id TEXT NOT NULL,
    scope TEXT NOT NULL,
    request_id TEXT NOT NULL,
    digest BYTEA NOT NULL,
    result_kind TEXT NOT NULL,
    result_id TEXT NOT NULL,
    revision TEXT,
    expires_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (actor_id, account_id, scope, request_id)
);
CREATE INDEX console_receipt_expiry ON console_receipt (expires_at);
