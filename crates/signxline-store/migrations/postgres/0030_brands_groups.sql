CREATE TABLE brand (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account(id),
    name_key TEXT NOT NULL,
    details JSONB NOT NULL,
    primary_logo TEXT REFERENCES blob(id),
    secondary_logo TEXT REFERENCES blob(id),
    email_logo TEXT REFERENCES blob(id),
    UNIQUE(account_id, name_key)
);
ALTER TABLE account ADD COLUMN signing_brand TEXT REFERENCES brand(id) ON DELETE SET NULL;
ALTER TABLE account ADD COLUMN sending_brand TEXT REFERENCES brand(id) ON DELETE SET NULL;
