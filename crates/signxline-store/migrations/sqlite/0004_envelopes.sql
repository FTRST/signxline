-- Plan 1.3: envelopes with their documents, recipients and custom fields,
-- each envelope's audit events, and each account's consumer disclosure.
-- Times here are milliseconds since the Unix epoch, which compare as numbers
-- (RFC 3339 text with fractions does not). Audit events are append-only: the
-- triggers below refuse every UPDATE and DELETE, and the table has no foreign
-- key to `envelope`, so a purged draft's events stay. Access codes are stored
-- only as hashes; document bytes are never stored here, only their blob.

CREATE TABLE envelope (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account (id),
    sender_user_id TEXT NOT NULL REFERENCES app_user (id),
    status TEXT NOT NULL,
    version INTEGER NOT NULL,
    folder TEXT NOT NULL,
    deleted_at INTEGER,
    created_at INTEGER NOT NULL,
    sent_at INTEGER,
    delivered_at INTEGER,
    completed_at INTEGER,
    declined_at INTEGER,
    voided_at INTEGER,
    last_status_at INTEGER NOT NULL,
    email_subject TEXT NOT NULL,
    email_blurb TEXT NOT NULL,
    current_routing_order INTEGER,
    voided_reason TEXT,
    purge_state TEXT NOT NULL,
    transform_pdf_fields INTEGER NOT NULL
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
    size INTEGER NOT NULL,
    sha256 BLOB NOT NULL,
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
    sent_at INTEGER,
    delivered_at INTEGER,
    completed_at INTEGER,
    declined_at INTEGER,
    PRIMARY KEY (envelope_id, recipient_id)
);

CREATE TABLE custom_field (
    envelope_id TEXT NOT NULL REFERENCES envelope (id) ON DELETE CASCADE,
    field_id INTEGER NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    value TEXT NOT NULL,
    show INTEGER NOT NULL,
    required INTEGER NOT NULL,
    list_items TEXT NOT NULL,
    PRIMARY KEY (envelope_id, field_id),
    UNIQUE (envelope_id, name)
);

CREATE TABLE audit_event (
    account_id TEXT NOT NULL,
    envelope_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    at INTEGER NOT NULL,
    actor_user_id TEXT,
    actor_name TEXT,
    action TEXT NOT NULL,
    details TEXT NOT NULL,
    client_ip TEXT,
    envelope_status TEXT NOT NULL,
    prev_hash BLOB NOT NULL,
    hash BLOB NOT NULL,
    PRIMARY KEY (envelope_id, seq),
    CHECK ((actor_user_id IS NULL) = (actor_name IS NULL))
) WITHOUT ROWID;
CREATE INDEX audit_event_account ON audit_event (account_id);

CREATE TRIGGER audit_event_no_update BEFORE UPDATE ON audit_event
BEGIN
    SELECT RAISE(ABORT, 'audit_event is append-only');
END;

CREATE TRIGGER audit_event_no_delete BEFORE DELETE ON audit_event
BEGIN
    SELECT RAISE(ABORT, 'audit_event is append-only');
END;

-- `REPLACE` / `INSERT OR REPLACE` deletes the old row without firing the
-- DELETE trigger, so an insert of an existing (envelope_id, seq) is refused
-- here, before the conflict resolution runs. The table has no rowid
-- (`WITHOUT ROWID`), so the primary key is the only key a REPLACE can
-- clash on.
CREATE TRIGGER audit_event_no_replace BEFORE INSERT ON audit_event
WHEN EXISTS (SELECT 1 FROM audit_event WHERE envelope_id = NEW.envelope_id AND seq = NEW.seq)
BEGIN
    SELECT RAISE(ABORT, 'audit_event is append-only');
END;

CREATE TABLE consumer_disclosure (
    account_id TEXT NOT NULL REFERENCES account (id),
    lang TEXT NOT NULL,
    fields TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, lang)
);
