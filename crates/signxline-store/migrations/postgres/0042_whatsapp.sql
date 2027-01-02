-- oldest-server: this
-- A number for WhatsApp is stored as `whatsapp:+…` in primary_number and
-- additional_phone. An older server would send a text to it.
ALTER TABLE email_outbox ADD COLUMN whatsapp BOOLEAN NOT NULL DEFAULT FALSE;
