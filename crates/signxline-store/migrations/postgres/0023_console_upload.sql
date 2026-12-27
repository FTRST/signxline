-- oldest-server: 0022
CREATE TABLE console_upload (
    handle_hash BYTEA PRIMARY KEY,
    actor_id TEXT NOT NULL,
    account_id TEXT NOT NULL,
    scope TEXT NOT NULL,
    envelope_id TEXT,
    blob_id TEXT NOT NULL UNIQUE REFERENCES blob(id),
    name TEXT NOT NULL,
    file_extension TEXT NOT NULL,
    media_type TEXT NOT NULL,
    byte_count BIGINT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX console_upload_expiry ON console_upload(expires_at);
CREATE INDEX console_upload_scope ON console_upload(account_id, actor_id, scope);
