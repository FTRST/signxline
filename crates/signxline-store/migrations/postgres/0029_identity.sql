-- oldest-server: this
ALTER TABLE auth_request ADD COLUMN force_login_at TIMESTAMPTZ;
ALTER TABLE console_pending ADD COLUMN force_login_at TIMESTAMPTZ;

CREATE TABLE user_identity (
    issuer TEXT COLLATE "C" NOT NULL CHECK (length(issuer) > 0),
    subject TEXT COLLATE "C" NOT NULL CHECK (length(subject) BETWEEN 1 AND 255),
    user_id TEXT NOT NULL REFERENCES app_user(id) ON DELETE CASCADE,
    linked_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (issuer, subject),
    UNIQUE (issuer, user_id)
);
CREATE INDEX identities_by_user ON user_identity(user_id);

CREATE TABLE identity_permit (
    user_id TEXT PRIMARY KEY NOT NULL REFERENCES app_user(id) ON DELETE CASCADE,
    expires_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE oidc_attempt (
    state_hash BYTEA PRIMARY KEY NOT NULL CHECK (length(state_hash) = 32),
    request_hash BYTEA UNIQUE NOT NULL CHECK (length(request_hash) = 32),
    pre_hash BYTEA NOT NULL CHECK (length(pre_hash) = 32),
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX oidc_attempt_expiry ON oidc_attempt(expires_at);
