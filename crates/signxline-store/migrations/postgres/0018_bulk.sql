-- oldest-server: this
-- A list belongs to one member of the account. `copies` is JSON.
CREATE TABLE bulk_list (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account (id),
    owner_id TEXT NOT NULL REFERENCES app_user (id),
    revision BIGINT NOT NULL CHECK (revision > 0),
    name TEXT NOT NULL,
    copies TEXT NOT NULL,
    created_at BIGINT NOT NULL
);
CREATE INDEX bulk_list_owner ON bulk_list (account_id, owner_id, created_at, id);

-- Who changed which list or batch. Only ever added to.
CREATE TABLE bulk_audit (
    seq BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account (id),
    owner_id TEXT NOT NULL,
    object_id TEXT NOT NULL,
    action TEXT NOT NULL,
    at BIGINT NOT NULL
);

ALTER TABLE recipient ADD COLUMN role_name TEXT;

-- Lists, sources and children can all be deleted independently.
CREATE TABLE bulk_batch (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account (id),
    owner_id TEXT NOT NULL REFERENCES app_user (id),
    list_id TEXT NOT NULL,
    source_id TEXT NOT NULL,
    name TEXT NOT NULL,
    submitted_at BIGINT NOT NULL,
    UNIQUE (account_id, id)
);
CREATE INDEX bulk_batch_source ON bulk_batch (account_id, source_id, id);

CREATE TABLE bulk_copy (
    batch_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL CHECK (ordinal > 0),
    account_id TEXT NOT NULL,
    child_id TEXT NOT NULL UNIQUE,
    state TEXT NOT NULL CHECK (state IN ('queued', 'sent', 'failed')),
    copy TEXT NOT NULL,
    error_code TEXT,
    settled_at BIGINT,
    PRIMARY KEY (batch_id, ordinal),
    FOREIGN KEY (account_id, batch_id) REFERENCES bulk_batch (account_id, id) ON DELETE CASCADE,
    CHECK ((state = 'queued') = (settled_at IS NULL)),
    CHECK ((state = 'failed') = (error_code IS NOT NULL))
);
CREATE INDEX bulk_copy_queued ON bulk_copy (account_id, batch_id) WHERE state = 'queued';
