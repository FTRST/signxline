-- oldest-server: this
-- Plan 3.3: brands, and the brand of an envelope or template.
CREATE TABLE brand (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account(id),
    name_key TEXT NOT NULL,
    details TEXT NOT NULL,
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

CREATE TABLE signing_group (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id TEXT NOT NULL REFERENCES account(id),
    name_key TEXT NOT NULL,
    details TEXT NOT NULL,
    UNIQUE(account_id, name_key)
);
CREATE TABLE signing_group_member (
    id TEXT PRIMARY KEY,
    group_id INTEGER NOT NULL REFERENCES signing_group(id) ON DELETE CASCADE,
    email_key TEXT NOT NULL,
    details TEXT NOT NULL,
    UNIQUE(group_id, email_key)
);

-- Copies survive deletion of the group or the member.
ALTER TABLE recipient ADD COLUMN signing_group_id INTEGER;
ALTER TABLE recipient ADD COLUMN signing_group_name TEXT;
ALTER TABLE recipient ADD COLUMN hold INTEGER NOT NULL DEFAULT 0;
ALTER TABLE recipient ADD COLUMN hold_active INTEGER NOT NULL DEFAULT FALSE;
ALTER TABLE recipient ADD COLUMN holder_id TEXT;
ALTER TABLE recipient ADD COLUMN holder_name TEXT;
ALTER TABLE recipient ADD COLUMN holder_email TEXT;
ALTER TABLE recipient ADD COLUMN signing_group_users TEXT;
CREATE INDEX recipient_signing_group ON recipient(signing_group_id)
    WHERE signing_group_id IS NOT NULL;

ALTER TABLE signing_link ADD COLUMN member_id TEXT;
ALTER TABLE signing_session ADD COLUMN member_id TEXT;
ALTER TABLE signing_session ADD COLUMN hold INTEGER;
CREATE INDEX signing_session_hold ON signing_session(recipient_guid, hold)
    WHERE hold IS NOT NULL AND ended_at IS NULL;

ALTER TABLE email_outbox ADD COLUMN member_id TEXT;
CREATE UNIQUE INDEX member_notice ON email_outbox
    (recipient_guid, member_id, kind, generation, occurrence)
    WHERE member_id IS NOT NULL AND generation IS NOT NULL;
ALTER TABLE download_link ADD COLUMN member_id TEXT;
ALTER TABLE download_session ADD COLUMN member_id TEXT;
