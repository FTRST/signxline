-- oldest-server: 0037
-- The users who may open the operator's page (#150). Only the command line writes it.
CREATE TABLE operator (
    user_id TEXT PRIMARY KEY REFERENCES app_user(id) ON DELETE CASCADE,
    added_at TIMESTAMPTZ NOT NULL
);
