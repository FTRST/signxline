-- oldest-server: 0018
-- What an admin sets for an account (Plan 3.5 spec §9). `account.settings`, there
-- since 0001, holds the settings.

-- Counts up only, so that no ID is used again. It starts above the numbers that
-- clients choose on an envelope.
ALTER TABLE account ADD COLUMN next_custom_field_id INTEGER NOT NULL DEFAULT 1000000000;

-- The fields that each new envelope of the account gets, with the columns of
-- `custom_field`.
CREATE TABLE account_custom_field (
    account_id TEXT NOT NULL REFERENCES account (id),
    field_id INTEGER NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    value TEXT NOT NULL,
    show INTEGER NOT NULL,
    required INTEGER NOT NULL,
    list_items TEXT NOT NULL,
    PRIMARY KEY (account_id, field_id),
    UNIQUE (account_id, name)
);

-- Who changed what. Without a user it was the operator.
CREATE TABLE account_change (
    account_id TEXT NOT NULL REFERENCES account (id),
    seq INTEGER NOT NULL,
    at INTEGER NOT NULL,
    actor_user_id TEXT,
    actor_name TEXT,
    client_ip TEXT,
    action TEXT NOT NULL,
    details TEXT NOT NULL,
    PRIMARY KEY (account_id, seq),
    CHECK ((actor_user_id IS NULL) = (actor_name IS NULL))
) WITHOUT ROWID;

CREATE TRIGGER account_change_no_update BEFORE UPDATE ON account_change
BEGIN
    SELECT RAISE(ABORT, 'account_change is append-only');
END;

CREATE TRIGGER account_change_no_delete BEFORE DELETE ON account_change
BEGIN
    SELECT RAISE(ABORT, 'account_change is append-only');
END;

-- `REPLACE` deletes the old row without firing the DELETE trigger, as in 0004.
CREATE TRIGGER account_change_no_replace BEFORE INSERT ON account_change
WHEN EXISTS (SELECT 1 FROM account_change WHERE account_id = NEW.account_id AND seq = NEW.seq)
BEGIN
    SELECT RAISE(ABORT, 'account_change is append-only');
END;
