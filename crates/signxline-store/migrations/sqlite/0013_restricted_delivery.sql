-- oldest-server: this
ALTER TABLE connect_delivery ADD COLUMN restricted INTEGER NOT NULL DEFAULT 0 CHECK (restricted IN (0,1));
