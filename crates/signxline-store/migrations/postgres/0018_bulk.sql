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
