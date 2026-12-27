-- oldest-server: this
CREATE UNIQUE INDEX recipient_envelope_guid ON recipient(envelope_id, recipient_id_guid);
CREATE TABLE document_access (
    envelope_id TEXT NOT NULL REFERENCES envelope(id) ON DELETE CASCADE,
    recipient_guid TEXT NOT NULL,
    document_id INTEGER NOT NULL,
    explicit_visible INTEGER CHECK (explicit_visible IN (0,1)),
    excluded INTEGER CHECK (excluded IN (0,1)) NOT NULL,
    allowed INTEGER CHECK (allowed IN (0,1)) NOT NULL,
    PRIMARY KEY (envelope_id, recipient_guid, document_id),
    FOREIGN KEY (envelope_id, recipient_guid) REFERENCES recipient(envelope_id, recipient_id_guid) ON DELETE CASCADE,
    FOREIGN KEY (envelope_id, document_id) REFERENCES document(envelope_id, document_id) ON DELETE CASCADE,
    CHECK (NOT excluded OR (NOT allowed AND explicit_visible IS NOT TRUE)),
    CHECK (explicit_visible IS NOT FALSE OR NOT allowed)
);
