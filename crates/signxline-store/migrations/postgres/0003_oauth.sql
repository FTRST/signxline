-- Plan 1.2: OAuth and accounts. TOTP on users, integration keys with their
-- client secrets and RSA keys, consents, pending authorisation requests,
-- authorisation codes, refresh tokens, login sessions and signing keys.
-- Secrets, codes, refresh tokens and session IDs are stored only as SHA-256
-- hashes.

ALTER TABLE app_user ADD COLUMN totp_secret JSONB;
ALTER TABLE app_user ADD COLUMN totp_last_step BIGINT;

CREATE TABLE integration_key (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account (id),
    name TEXT NOT NULL,
    redirect_uris JSONB NOT NULL,
    allowed_scopes JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX integration_key_account ON integration_key (account_id);

CREATE TABLE integration_key_secret (
    id TEXT PRIMARY KEY,
    integration_key_id TEXT NOT NULL REFERENCES integration_key (id) ON DELETE CASCADE,
    secret_hash BYTEA NOT NULL UNIQUE,
    created_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX integration_key_secret_key ON integration_key_secret (integration_key_id);

CREATE TABLE integration_key_rsa (
    kid TEXT PRIMARY KEY,
    integration_key_id TEXT NOT NULL REFERENCES integration_key (id) ON DELETE CASCADE,
    public_key BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX integration_key_rsa_key ON integration_key_rsa (integration_key_id);

CREATE TABLE consent (
    user_id TEXT NOT NULL REFERENCES app_user (id),
    integration_key_id TEXT NOT NULL REFERENCES integration_key (id) ON DELETE CASCADE,
    scopes JSONB NOT NULL,
    granted_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (user_id, integration_key_id)
);
CREATE INDEX consent_key ON consent (integration_key_id);

CREATE TABLE auth_request (
    id_hash BYTEA PRIMARY KEY,
    session_hash BYTEA NOT NULL,
    integration_key_id TEXT NOT NULL REFERENCES integration_key (id) ON DELETE CASCADE,
    redirect_uri TEXT NOT NULL,
    scopes JSONB NOT NULL,
    state TEXT,
    code_challenge TEXT,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX auth_request_key ON auth_request (integration_key_id);
CREATE INDEX auth_request_expires ON auth_request (expires_at);

CREATE TABLE auth_code (
    code_hash BYTEA PRIMARY KEY,
    integration_key_id TEXT NOT NULL REFERENCES integration_key (id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES app_user (id),
    redirect_uri TEXT NOT NULL,
    scopes JSONB NOT NULL,
    code_challenge TEXT,
    refresh_family_id TEXT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    used_at TIMESTAMPTZ
);
CREATE INDEX auth_code_key ON auth_code (integration_key_id);
CREATE INDEX auth_code_expires ON auth_code (expires_at);

CREATE TABLE refresh_token (
    token_hash BYTEA PRIMARY KEY,
    family_id TEXT NOT NULL,
    integration_key_id TEXT NOT NULL REFERENCES integration_key (id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES app_user (id),
    scopes JSONB NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    used_at TIMESTAMPTZ,
    revoked_at TIMESTAMPTZ
);
CREATE INDEX refresh_token_family ON refresh_token (family_id);
CREATE INDEX refresh_token_key ON refresh_token (integration_key_id);
CREATE INDEX refresh_token_expires ON refresh_token (expires_at);

CREATE TABLE login_session (
    session_hash BYTEA PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES app_user (id),
    created_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    totp_passed BOOLEAN NOT NULL,
    totp_failures INTEGER NOT NULL
);
CREATE INDEX login_session_expires ON login_session (expires_at);

CREATE TABLE signing_key (
    kid TEXT PRIMARY KEY,
    purpose TEXT NOT NULL,
    alg TEXT NOT NULL,
    private_key JSONB NOT NULL,
    public_key BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    retired_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX signing_key_one_live ON signing_key (purpose) WHERE retired_at IS NULL;
