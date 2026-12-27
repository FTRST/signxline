-- oldest-server: this
-- The member of the account who hands a guest the device. Then `name` and
-- `email` are the guest's, and `email` may be empty.
ALTER TABLE recipient ADD COLUMN host_user_id TEXT REFERENCES app_user (id);
ALTER TABLE recipient ADD COLUMN host_name TEXT CHECK ((host_name IS NULL) = (host_user_id IS NULL));
ALTER TABLE recipient ADD COLUMN host_email TEXT CHECK ((host_email IS NULL) = (host_user_id IS NULL));
-- When the host last handed the device over, and the guest then said who they are.
ALTER TABLE recipient ADD COLUMN handed_at INTEGER CHECK (handed_at IS NULL OR host_user_id IS NOT NULL);
ALTER TABLE recipient ADD COLUMN guest_confirmed_at INTEGER CHECK (guest_confirmed_at IS NULL OR handed_at IS NOT NULL);
-- The session is the host's, before the device is handed over.
ALTER TABLE signing_session ADD COLUMN host INTEGER NOT NULL DEFAULT 0 CHECK (host IN (0, 1));
