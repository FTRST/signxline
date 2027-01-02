-- oldest-server: this
-- A login provider of an account's own (#148). An older server would take a
-- password from people who have to use it.
CREATE TABLE account_provider (
    account_id TEXT PRIMARY KEY NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    issuer TEXT NOT NULL,
    client_id TEXT NOT NULL,
    client_secret BYTEA NOT NULL,
    client_secret_kek TEXT NOT NULL,
    client_auth TEXT NOT NULL CHECK (client_auth IN ('basic', 'post')),
    required BOOLEAN NOT NULL,
    -- New with every change.
    revision TEXT NOT NULL
);
-- Whose addresses it vouches for, in lower case. Each domain has one provider.
CREATE TABLE provider_domain (
    domain TEXT PRIMARY KEY NOT NULL,
    account_id TEXT NOT NULL REFERENCES account_provider (account_id) ON DELETE CASCADE
);
CREATE INDEX provider_domain_account ON provider_domain (account_id);
-- The account provider's revision that was asked. NULL for the server's own.
ALTER TABLE oidc_attempt ADD COLUMN provider_revision TEXT;
