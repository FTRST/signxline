-- oldest-server: this
CREATE TABLE notice_cursor (
    envelope_id TEXT NOT NULL REFERENCES envelope(id) ON DELETE CASCADE,
    recipient_guid TEXT NOT NULL,
    activated_at INTEGER NOT NULL,
    next_index INTEGER NOT NULL CHECK (next_index >= 0),
    warned_at INTEGER,
    address_version INTEGER NOT NULL CHECK (address_version > 0),
    generation INTEGER NOT NULL CHECK (generation > 0),
    reminder_generation INTEGER NOT NULL CHECK (reminder_generation > 0),
    warning_generation INTEGER CHECK (warning_generation > 0),
    PRIMARY KEY (envelope_id, recipient_guid),
    FOREIGN KEY (envelope_id, recipient_guid) REFERENCES recipient(envelope_id, recipient_id_guid) ON DELETE CASCADE
);

ALTER TABLE email_outbox ADD COLUMN generation INTEGER CHECK (generation > 0);
ALTER TABLE email_outbox ADD COLUMN occurrence INTEGER CHECK (occurrence >= 0);
ALTER TABLE email_outbox ADD COLUMN address_version INTEGER CHECK (
    (kind IN ('reminder','warning') AND recipient_guid IS NOT NULL AND generation IS NOT NULL
        AND occurrence IS NOT NULL AND address_version IS NOT NULL AND address_version > 0)
    OR (kind NOT IN ('reminder','warning') AND generation IS NULL AND occurrence IS NULL AND address_version IS NULL)
);
ALTER TABLE email_outbox ADD COLUMN carries_warning INTEGER NOT NULL DEFAULT 0 CHECK (carries_warning IN (0, 1) AND (carries_warning = 0 OR kind = 'invitation'));
