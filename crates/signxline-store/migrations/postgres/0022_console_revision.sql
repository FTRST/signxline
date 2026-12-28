-- oldest-server: this
ALTER TABLE envelope ADD COLUMN edit_revision BIGINT NOT NULL DEFAULT 1 CHECK (edit_revision > 0);
ALTER TABLE envelope ADD COLUMN edit_changed_at TIMESTAMPTZ;
