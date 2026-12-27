-- oldest-server: this
ALTER TABLE connect_delivery ADD COLUMN restricted BOOLEAN NOT NULL DEFAULT FALSE;
