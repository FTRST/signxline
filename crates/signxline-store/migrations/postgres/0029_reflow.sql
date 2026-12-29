-- oldest-server: this
-- Plan 2.4: a document's reflowed source. An HTML-source document is stored
-- as a converted one (`source_blob_id` the HTML as sent, `blob_id` the PDF
-- laid out from it); these columns hold its resolved document, with the
-- places of its spots, and the settings of `htmlDefinition`. NULL in every
-- column for every other document. An older server that replaced such a
-- document would leave its reflow beside the new bytes.
ALTER TABLE document
    ADD COLUMN reflow_kind TEXT,
    ADD COLUMN reflow_document BYTEA,
    ADD COLUMN reflow_max_screen_width INTEGER,
    -- NULL is true.
    ADD COLUMN reflow_toggle BOOLEAN,
    ADD COLUMN reflow_header_label TEXT,
    ADD COLUMN reflow_remove_empty_tags TEXT;
ALTER TABLE document ADD CONSTRAINT document_reflow_kind
    CHECK (reflow_kind IN ('html', 'template'));
ALTER TABLE document ADD CONSTRAINT document_reflow_pair
    CHECK ((reflow_kind IS NULL) = (reflow_document IS NULL));
-- The settings belong to a reflowed source only.
ALTER TABLE document ADD CONSTRAINT document_reflow_settings
    CHECK (reflow_kind IS NOT NULL
           OR (reflow_max_screen_width IS NULL AND reflow_toggle IS NULL
               AND reflow_header_label IS NULL AND reflow_remove_empty_tags IS NULL));
ALTER TABLE document ADD CONSTRAINT document_reflow_max_screen_width
    CHECK (reflow_max_screen_width BETWEEN 1 AND 10000);
ALTER TABLE document ADD CONSTRAINT document_reflow_header_label
    CHECK (char_length(reflow_header_label) BETWEEN 1 AND 200);
