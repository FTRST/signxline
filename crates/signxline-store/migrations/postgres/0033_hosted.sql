-- oldest-server: this
CREATE TABLE account_month (
    account_id TEXT NOT NULL REFERENCES account(id),
    month TEXT NOT NULL,
    envelopes BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (account_id, month)
);
CREATE TABLE account_day (
    account_id TEXT NOT NULL REFERENCES account(id),
    day TEXT NOT NULL,
    recipients BIGINT NOT NULL,
    PRIMARY KEY (account_id, day)
);
CREATE INDEX blob_account_size ON blob(account_id, size);

-- A held envelope can have a send time before any recipient does.
ALTER TABLE envelope ADD COLUMN counted_at TIMESTAMPTZ;
UPDATE envelope AS e SET counted_at = first_send.at
FROM (SELECT envelope_id, min(sent_at) AS at FROM recipient
      WHERE sent_at IS NOT NULL GROUP BY envelope_id) AS first_send
WHERE e.id = first_send.envelope_id AND e.kind = 'envelope';

INSERT INTO account_month (account_id, month, envelopes)
SELECT e.account_id, to_char(e.counted_at AT TIME ZONE 'UTC', 'YYYY-MM'), count(*)
FROM envelope e WHERE e.counted_at IS NOT NULL GROUP BY 1, 2;

-- Only recipients still on the envelope can be counted.
INSERT INTO account_day (account_id, day, recipients)
SELECT e.account_id, to_char(e.counted_at AT TIME ZONE 'UTC', 'YYYY-MM-DD'), count(*)
FROM envelope e JOIN recipient r ON r.envelope_id = e.id
WHERE e.counted_at IS NOT NULL GROUP BY 1, 2;

CREATE TABLE account_quota (
    account_id TEXT NOT NULL REFERENCES account(id),
    field TEXT NOT NULL,
    value BIGINT CHECK (value >= 0),
    PRIMARY KEY (account_id, field)
);
CREATE TABLE account_suspension (
    account_id TEXT PRIMARY KEY REFERENCES account(id),
    level TEXT NOT NULL CHECK (level IN ('sending', 'all')),
    reason TEXT NOT NULL,
    since TIMESTAMPTZ NOT NULL
);

CREATE TABLE signup (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL,
    token_hash BYTEA NOT NULL UNIQUE,
    created_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    used_at TIMESTAMPTZ,
    issuer TEXT,
    subject TEXT,
    binding BYTEA,
    provider_expires_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX signup_pending ON signup(lower(email)) WHERE used_at IS NULL;
CREATE INDEX signup_created ON signup(created_at);
CREATE TABLE signup_day (
    day TEXT NOT NULL,
    kind TEXT NOT NULL,
    key BYTEA NOT NULL,
    count BIGINT NOT NULL,
    PRIMARY KEY (day, kind, key)
);
