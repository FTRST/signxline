-- oldest-server: this
-- Keys that an account's admin makes work for its members, in that account only (#149).
ALTER TABLE integration_key ADD COLUMN members_only BOOLEAN NOT NULL DEFAULT FALSE;
