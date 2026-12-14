-- Plan 1.1: instance, accounts, users, memberships, blobs, and the job table
-- that 0002 fills in. `schema_migration` is created by the migration runner.

CREATE TABLE instance (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    master_key_id TEXT NOT NULL
);

CREATE TABLE account (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    wrapped_key JSONB NOT NULL,
    settings JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE app_user (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL,
    name TEXT NOT NULL,
    password_hash TEXT,
    status TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);
CREATE UNIQUE INDEX app_user_email ON app_user (lower(email));

CREATE TABLE membership (
    user_id TEXT NOT NULL REFERENCES app_user (id),
    account_id TEXT NOT NULL REFERENCES account (id),
    is_default BOOLEAN NOT NULL,
    role TEXT NOT NULL,
    PRIMARY KEY (user_id, account_id)
);
CREATE UNIQUE INDEX membership_one_default ON membership (user_id) WHERE is_default;

CREATE TABLE blob (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account (id),
    sha256 BYTEA NOT NULL,
    size BIGINT NOT NULL,
    content_type TEXT NOT NULL,
    wrapped_dek JSONB NOT NULL,
    storage_key TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX blob_account ON blob (account_id);

CREATE TABLE job (
    id TEXT PRIMARY KEY
);
