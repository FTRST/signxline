-- oldest-server: this
-- A provider took the text, but said later that it did not arrive (#137).
ALTER TABLE email_outbox ADD COLUMN undelivered INTEGER NOT NULL DEFAULT 0 CHECK (undelivered IN (0, 1));
