-- oldest-server: 0020
CREATE TABLE console_access (
    event_id TEXT PRIMARY KEY NOT NULL,
    at INTEGER NOT NULL,
    kind TEXT NOT NULL,
    outcome TEXT NOT NULL,
    actor_id TEXT,
    account_id TEXT,
    owner_id TEXT,
    client_id TEXT,
    visit_kind TEXT,
    request_id TEXT,
    envelope_id TEXT,
    affected_ids TEXT NOT NULL,
    version INTEGER
);
CREATE INDEX console_access_scope ON console_access (account_id, actor_id, at);
