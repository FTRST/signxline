-- oldest-server: this
-- Plan 3.3: brands, and the brand of an envelope or template.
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
ALTER TABLE envelope ADD COLUMN brand_id TEXT REFERENCES brand(id) ON DELETE SET NULL;
ALTER TABLE envelope ADD COLUMN brand_lock BOOLEAN NOT NULL DEFAULT FALSE;
-- Deleting a brand looks for its envelopes.
CREATE INDEX envelope_brand ON envelope(brand_id) WHERE brand_id IS NOT NULL;
