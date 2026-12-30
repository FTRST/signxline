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

CREATE TABLE phone_code (
    session_id TEXT PRIMARY KEY,
    recipient_guid TEXT NOT NULL REFERENCES recipient(recipient_id_guid) ON DELETE CASCADE,
    auth_version BIGINT NOT NULL,
    number TEXT NOT NULL,
    channel TEXT NOT NULL,
    encrypted_code TEXT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX phone_code_recipient ON phone_code(recipient_guid);
