-- Plan 1.7: Connect configurations, HMAC keys, envelopes' own notifications,
-- and the deliveries to each receiver; and the original of a converted
-- document.
-- Times here are milliseconds since the Unix epoch, as in 0004.

-- Never goes back: a reused connect ID would send a deleted configuration's
-- waiting deliveries to the new one's receiver.
ALTER TABLE account ADD COLUMN next_connect_id INTEGER NOT NULL DEFAULT 1;

-- Set together, once a document was converted: `blob_id` is then the PDF.
ALTER TABLE document ADD COLUMN source_blob_id TEXT REFERENCES blob (id);
ALTER TABLE document ADD COLUMN source_extension TEXT;
CREATE UNIQUE INDEX document_source_blob ON document (source_blob_id);

-- Jobs that share a limit on how many run at once: the webhook messages to
-- one receiver, which must not hold up the others.
ALTER TABLE job ADD COLUMN lane TEXT;

-- `generation` goes up when a configuration is turned off or its users
-- change. A delivery keeps the one it was made under, and is dropped if that
-- is over.
CREATE TABLE connect_config (
    account_id TEXT NOT NULL REFERENCES account (id),
    connect_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    all_users INTEGER NOT NULL,
    users_excluded INTEGER NOT NULL,
    user_ids TEXT NOT NULL,
    settings TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    PRIMARY KEY (account_id, connect_id)
);

-- `seq` orders an account's keys; their API index is the position by it.
CREATE TABLE hmac_key (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account (id),
    seq INTEGER NOT NULL,
    secret TEXT NOT NULL,
    prefix TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (account_id, seq)
);

CREATE TABLE envelope_event_notification (
    envelope_id TEXT PRIMARY KEY REFERENCES envelope (id) ON DELETE CASCADE,
    settings TEXT NOT NULL
);

CREATE TABLE connect_snapshot (
    id TEXT PRIMARY KEY,
    envelope_id TEXT NOT NULL REFERENCES envelope (id) ON DELETE CASCADE,
    summary TEXT NOT NULL
);
CREATE INDEX connect_snapshot_envelope ON connect_snapshot (envelope_id);

-- One row per envelope and receiver. It is locked by whoever adds or
-- finishes a delivery of the two, which is what keeps them in order.
CREATE TABLE connect_stream (
    envelope_id TEXT NOT NULL REFERENCES envelope (id) ON DELETE CASCADE,
    target TEXT NOT NULL,
    next_seq INTEGER NOT NULL,
    PRIMARY KEY (envelope_id, target)
);

CREATE TABLE connect_delivery (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account (id),
    envelope_id TEXT NOT NULL REFERENCES envelope (id) ON DELETE CASCADE,
    target TEXT NOT NULL,
    generation INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    event TEXT NOT NULL,
    recipient_id INTEGER,
    occurred_at INTEGER NOT NULL,
    snapshot_id TEXT REFERENCES connect_snapshot (id),
    status TEXT NOT NULL,
    attempts INTEGER NOT NULL,
    last_status INTEGER,
    last_error TEXT,
    job_id TEXT,
    finished_at INTEGER,
    UNIQUE (envelope_id, target, seq)
);
CREATE INDEX connect_delivery_pending ON connect_delivery (envelope_id, target, seq)
    WHERE status = 'pending';
CREATE INDEX connect_delivery_finished ON connect_delivery (finished_at);
CREATE INDEX connect_delivery_snapshot ON connect_delivery (snapshot_id);
