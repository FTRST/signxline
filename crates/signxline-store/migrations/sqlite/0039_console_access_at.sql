-- oldest-server: 0037
-- The hourly cleanup deletes the console's access rows older than
-- `console.access_retention_days` (#107): it finds them here instead of
-- reading the whole table.
CREATE INDEX console_access_at ON console_access (at);
