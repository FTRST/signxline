-- oldest-server: 0018
CREATE TABLE console_pending (
    id_hash BYTEA PRIMARY KEY NOT NULL,
    session_hash BYTEA NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    destination TEXT NOT NULL CHECK (destination = 'console')
);
CREATE INDEX console_pending_expiry ON console_pending (expires_at);

CREATE TABLE console_grant (
    secret_hash BYTEA PRIMARY KEY NOT NULL,
    scope TEXT NOT NULL UNIQUE,
    session_hash BYTEA NOT NULL REFERENCES login_session (session_hash) ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    account_id TEXT,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX console_grant_login ON console_grant (session_hash);
CREATE INDEX console_grant_expiry ON console_grant (expires_at);
