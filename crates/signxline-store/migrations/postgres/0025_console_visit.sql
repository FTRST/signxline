-- oldest-server: 0024
ALTER TABLE integration_key ADD COLUMN disabled BOOLEAN NOT NULL DEFAULT FALSE;

CREATE TABLE console_ticket (
    ticket_hash BYTEA PRIMARY KEY NOT NULL,
    issuer_id TEXT NOT NULL REFERENCES app_user (id) ON DELETE CASCADE,
    client_id TEXT NOT NULL REFERENCES integration_key (id) ON DELETE CASCADE,
    account_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    target_id TEXT,
    settings TEXT NOT NULL,
    return_url TEXT,
    expires_at TIMESTAMPTZ NOT NULL,
    -- They end with the membership, and a new one does not bring them back.
    FOREIGN KEY (issuer_id, account_id) REFERENCES membership (user_id, account_id) ON DELETE CASCADE
);
CREATE INDEX console_ticket_expiry ON console_ticket (expires_at);
CREATE INDEX console_ticket_client ON console_ticket (client_id);

CREATE TABLE console_visit (
    id TEXT PRIMARY KEY NOT NULL,
    secret_hash BYTEA NOT NULL,
    issuer_id TEXT NOT NULL REFERENCES app_user (id) ON DELETE CASCADE,
    client_id TEXT NOT NULL REFERENCES integration_key (id) ON DELETE CASCADE,
    account_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    target_id TEXT,
    settings TEXT NOT NULL,
    return_url TEXT,
    start_step TEXT NOT NULL,
    current_step TEXT NOT NULL,
    started_at TIMESTAMPTZ NOT NULL,
    last_active_at TIMESTAMPTZ NOT NULL,
    -- They end with the membership, and a new one does not bring them back.
    FOREIGN KEY (issuer_id, account_id) REFERENCES membership (user_id, account_id) ON DELETE CASCADE
);
CREATE INDEX console_visit_start ON console_visit (started_at);
CREATE INDEX console_visit_client ON console_visit (client_id);
CREATE INDEX console_ticket_member ON console_ticket (issuer_id, account_id);
CREATE INDEX console_visit_member ON console_visit (issuer_id, account_id);
