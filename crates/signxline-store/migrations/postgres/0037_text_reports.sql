-- oldest-server: this
-- A provider took the text, but said later that it did not arrive (#137).
ALTER TABLE email_outbox ADD COLUMN undelivered BOOLEAN NOT NULL DEFAULT FALSE;
