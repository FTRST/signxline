-- oldest-server: 0018
-- What an admin sets for an account (Plan 3.5 spec §9). `account.settings`, there
-- since 0001, holds the settings.

-- This column comes first, so that `account` has the strongest lock from the
-- start. It counts up only, so that no ID is used again. It starts above the
-- numbers that clients choose on an envelope.
ALTER TABLE account ADD COLUMN next_custom_field_id BIGINT NOT NULL DEFAULT 1000000000;

-- The fields that each new envelope of the account gets, with the columns of
-- `custom_field`.
CREATE TABLE account_custom_field (
    account_id TEXT NOT NULL REFERENCES account (id),
    field_id INTEGER NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    value TEXT NOT NULL,
    show BOOLEAN NOT NULL,
    required BOOLEAN NOT NULL,
    list_items JSONB NOT NULL,
    PRIMARY KEY (account_id, field_id),
    UNIQUE (account_id, name)
);

-- Who changed what. Without a user it was the operator.
CREATE TABLE account_change (
    account_id TEXT NOT NULL REFERENCES account (id),
    seq BIGINT NOT NULL,
    at TIMESTAMPTZ NOT NULL,
    actor_user_id TEXT,
    actor_name TEXT,
    client_ip TEXT,
    action TEXT NOT NULL,
    details JSONB NOT NULL,
    PRIMARY KEY (account_id, seq),
    CHECK ((actor_user_id IS NULL) = (actor_name IS NULL))
);

CREATE FUNCTION account_change_append_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'account_change is append-only';
END;
$$;

CREATE TRIGGER account_change_no_update_delete BEFORE UPDATE OR DELETE ON account_change
    FOR EACH ROW EXECUTE FUNCTION account_change_append_only();

CREATE TRIGGER account_change_no_truncate BEFORE TRUNCATE ON account_change
    FOR EACH STATEMENT EXECUTE FUNCTION account_change_append_only();
