-- Plan 1.3: envelopes with their documents, recipients and custom fields,
-- each envelope's audit events, and each account's consumer disclosure.
-- Audit events are append-only: the triggers below refuse every UPDATE,
-- DELETE and TRUNCATE, and the table has no foreign key to `envelope`, so a
-- purged draft's events stay. Access codes are stored only as hashes;
-- document bytes are never stored here, only their blob.

CREATE TABLE envelope (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account (id),
    sender_user_id TEXT NOT NULL REFERENCES app_user (id),
    status TEXT NOT NULL,
    version BIGINT NOT NULL,
    folder TEXT NOT NULL,
    deleted_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL,
    sent_at TIMESTAMPTZ,
    delivered_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    declined_at TIMESTAMPTZ,
    voided_at TIMESTAMPTZ,
    last_status_at TIMESTAMPTZ NOT NULL,
    email_subject TEXT NOT NULL,
    email_blurb TEXT NOT NULL,
    current_routing_order INTEGER,
    voided_reason TEXT,
    purge_state TEXT NOT NULL,
    transform_pdf_fields BOOLEAN NOT NULL
);
CREATE INDEX envelope_account_last_status ON envelope (account_id, last_status_at, id);
CREATE INDEX envelope_account_folder ON envelope (account_id, folder);
CREATE INDEX envelope_sender ON envelope (sender_user_id);

CREATE TABLE document (
    envelope_id TEXT NOT NULL REFERENCES envelope (id) ON DELETE CASCADE,
    document_id INTEGER NOT NULL,
    doc_order INTEGER NOT NULL,
    name TEXT NOT NULL,
    file_extension TEXT NOT NULL,
    blob_id TEXT NOT NULL REFERENCES blob (id),
    size BIGINT NOT NULL,
    sha256 BYTEA NOT NULL,
    PRIMARY KEY (envelope_id, document_id)
);
-- One blob backs at most one document.
CREATE UNIQUE INDEX document_blob ON document (blob_id);

CREATE TABLE recipient (
    envelope_id TEXT NOT NULL REFERENCES envelope (id) ON DELETE CASCADE,
    recipient_id INTEGER NOT NULL,
    recipient_id_guid TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    routing_order INTEGER NOT NULL,
    name TEXT NOT NULL,
    email TEXT NOT NULL,
    client_user_id TEXT,
    access_code_hash TEXT,
    note TEXT,
    email_subject TEXT,
    email_body TEXT,
    status TEXT NOT NULL,
    sent_at TIMESTAMPTZ,
    delivered_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    declined_at TIMESTAMPTZ,
    PRIMARY KEY (envelope_id, recipient_id)
);

CREATE TABLE custom_field (
    envelope_id TEXT NOT NULL REFERENCES envelope (id) ON DELETE CASCADE,
    field_id INTEGER NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    value TEXT NOT NULL,
    show BOOLEAN NOT NULL,
    required BOOLEAN NOT NULL,
    list_items JSONB NOT NULL,
    PRIMARY KEY (envelope_id, field_id),
    UNIQUE (envelope_id, name)
);

-- `client_ip` is the text that was hashed, so it is TEXT, not INET (whose
-- text form can differ from it).
CREATE TABLE audit_event (
    account_id TEXT NOT NULL,
    envelope_id TEXT NOT NULL,
    seq BIGINT NOT NULL,
    at TIMESTAMPTZ NOT NULL,
    actor_user_id TEXT,
    actor_name TEXT,
    action TEXT NOT NULL,
    details JSONB NOT NULL,
    client_ip TEXT,
    envelope_status TEXT NOT NULL,
    prev_hash BYTEA NOT NULL,
    hash BYTEA NOT NULL,
    PRIMARY KEY (envelope_id, seq),
    CHECK ((actor_user_id IS NULL) = (actor_name IS NULL))
);
CREATE INDEX audit_event_account ON audit_event (account_id);

-- Raises on every call, so it serves the row triggers and the statement
-- trigger alike and never returns a row.
CREATE FUNCTION audit_event_append_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'audit_event is append-only';
END;
$$;

CREATE TRIGGER audit_event_no_update_delete BEFORE UPDATE OR DELETE ON audit_event
    FOR EACH ROW EXECUTE FUNCTION audit_event_append_only();

CREATE TRIGGER audit_event_no_truncate BEFORE TRUNCATE ON audit_event
    FOR EACH STATEMENT EXECUTE FUNCTION audit_event_append_only();

CREATE TABLE consumer_disclosure (
    account_id TEXT NOT NULL REFERENCES account (id),
    lang TEXT NOT NULL,
    fields JSONB NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (account_id, lang)
);
