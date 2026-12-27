-- oldest-server: 0024
CREATE TABLE console_exit (
    visit_id TEXT PRIMARY KEY NOT NULL,
    secret_hash BYTEA NOT NULL,
    deadline TIMESTAMPTZ NOT NULL,
    redirect TEXT NOT NULL
);
CREATE INDEX console_exit_deadline ON console_exit (deadline);
