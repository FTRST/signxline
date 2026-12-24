-- Plan 1.7: Connect configurations, HMAC keys, envelopes' own notifications,
-- and the deliveries to each receiver; and the original of a converted
-- document.

-- Never goes back: a reused connect ID would send a deleted configuration's
-- waiting deliveries to the new one's receiver.
ALTER TABLE account ADD COLUMN next_connect_id BIGINT NOT NULL DEFAULT 1;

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
    connect_id BIGINT NOT NULL,
    name TEXT NOT NULL,
    enabled BOOLEAN NOT NULL,
    all_users BOOLEAN NOT NULL,
    users_excluded BOOLEAN NOT NULL,
    user_ids JSONB NOT NULL,
    settings JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    generation BIGINT NOT NULL,
    PRIMARY KEY (account_id, connect_id)
);

-- `seq` orders an account's keys; their API index is the position by it.
CREATE TABLE hmac_key (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account (id),
    seq BIGINT NOT NULL,
    secret JSONB NOT NULL,
    prefix TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    UNIQUE (account_id, seq)
);

CREATE TABLE envelope_event_notification (
    envelope_id TEXT PRIMARY KEY REFERENCES envelope (id) ON DELETE CASCADE,
    settings JSONB NOT NULL
);

CREATE TABLE connect_snapshot (
    id TEXT PRIMARY KEY,
    envelope_id TEXT NOT NULL REFERENCES envelope (id) ON DELETE CASCADE,
    summary JSONB NOT NULL
);
CREATE INDEX connect_snapshot_envelope ON connect_snapshot (envelope_id);

-- One row per envelope and receiver. It is locked by whoever adds or
-- finishes a delivery of the two, which is what keeps them in order.
CREATE TABLE connect_stream (
    envelope_id TEXT NOT NULL REFERENCES envelope (id) ON DELETE CASCADE,
    target TEXT NOT NULL,
    next_seq BIGINT NOT NULL,
    PRIMARY KEY (envelope_id, target)
);

CREATE TABLE connect_delivery (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account (id),
    envelope_id TEXT NOT NULL REFERENCES envelope (id) ON DELETE CASCADE,
    target TEXT NOT NULL,
    generation BIGINT NOT NULL,
    seq BIGINT NOT NULL,
    event TEXT NOT NULL,
    recipient_id BIGINT,
    occurred_at TIMESTAMPTZ NOT NULL,
    snapshot_id TEXT REFERENCES connect_snapshot (id),
    status TEXT NOT NULL,
    attempts BIGINT NOT NULL,
    last_status BIGINT,
    last_error TEXT,
    job_id TEXT,
    finished_at TIMESTAMPTZ,
    UNIQUE (envelope_id, target, seq)
);
CREATE INDEX connect_delivery_pending ON connect_delivery (envelope_id, target, seq)
    WHERE status = 'pending';
CREATE INDEX connect_delivery_finished ON connect_delivery (finished_at);
CREATE INDEX connect_delivery_snapshot ON connect_delivery (snapshot_id);
