-- oldest-server: this
ALTER TABLE recipient ADD COLUMN delivery TEXT NOT NULL DEFAULT 'email';
ALTER TABLE recipient ADD COLUMN phone TEXT;
ALTER TABLE recipient ADD COLUMN primary_number TEXT;
ALTER TABLE recipient ADD COLUMN additional_phone TEXT;
ALTER TABLE recipient ADD COLUMN phone_check TEXT;
ALTER TABLE recipient ADD COLUMN check_key TEXT;
ALTER TABLE recipient ADD COLUMN phone_failures INTEGER NOT NULL DEFAULT 0;
ALTER TABLE recipient ADD COLUMN phone_locked_until TIMESTAMPTZ;
ALTER TABLE recipient ADD COLUMN phone_requests TEXT NOT NULL DEFAULT '[]';
ALTER TABLE recipient ADD COLUMN access_result TEXT;
ALTER TABLE recipient ADD COLUMN phone_result TEXT;
ALTER TABLE recipient ADD COLUMN final_proof TEXT;
ALTER TABLE envelope ADD COLUMN text_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE email_outbox ADD COLUMN channel TEXT NOT NULL DEFAULT 'email';
ALTER TABLE signing_session ADD COLUMN phone_proved_at TIMESTAMPTZ;
ALTER TABLE download_session ADD COLUMN phone_proved_at TIMESTAMPTZ;

ALTER TABLE signing_session ADD COLUMN phone_proof TEXT;

CREATE TABLE phone_code (
    session_id TEXT PRIMARY KEY,
    recipient_guid TEXT NOT NULL REFERENCES recipient(recipient_id_guid) ON DELETE CASCADE,
    auth_version BIGINT NOT NULL,
    number TEXT NOT NULL,
    channel TEXT NOT NULL,
    encrypted_code TEXT,
    job_id TEXT NOT NULL,
    status TEXT NOT NULL,
    download_hash BYTEA,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX phone_code_recipient ON phone_code(recipient_guid);

ALTER TABLE envelope ADD COLUMN texts_stopped INTEGER NOT NULL DEFAULT 0;
ALTER TABLE email_outbox ADD COLUMN text_reserved INTEGER NOT NULL DEFAULT 0;
ALTER TABLE email_outbox ADD COLUMN contact_version BIGINT;
DROP INDEX member_notice;
CREATE UNIQUE INDEX member_notice ON email_outbox
    (recipient_guid, COALESCE(member_id, ''), channel, kind, generation, occurrence, address_version)
    WHERE generation IS NOT NULL;

CREATE TABLE text_opt_out (
    envelope_id TEXT NOT NULL REFERENCES envelope(id) ON DELETE CASCADE,
    number TEXT NOT NULL,
    PRIMARY KEY (envelope_id, number)
);

-- Before this migration, finishing with an access code required passing it.
UPDATE recipient SET final_proof='{"accessCode":true}'
WHERE access_code_hash IS NOT NULL AND status IN ('completed','declined');

CREATE TABLE phone_send (
    job_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES signing_session(id) ON DELETE CASCADE,
    way TEXT NOT NULL,
    masked TEXT NOT NULL
);

ALTER TABLE signing_link ADD COLUMN by_text INTEGER NOT NULL DEFAULT 0;
ALTER TABLE signing_session ADD COLUMN by_text INTEGER NOT NULL DEFAULT 0;
ALTER TABLE download_link ADD COLUMN by_text INTEGER NOT NULL DEFAULT 0;
ALTER TABLE download_session ADD COLUMN by_text INTEGER NOT NULL DEFAULT 0;
