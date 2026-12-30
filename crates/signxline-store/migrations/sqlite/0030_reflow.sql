-- oldest-server: this
-- Plan 2.4: a document's reflowed source. An HTML-source document is stored
-- as a converted one (`source_blob_id` the HTML as sent, `blob_id` the PDF
-- laid out from it); these columns hold its resolved document, with the
-- places of its spots, and the settings of `htmlDefinition`. NULL in every
-- column for every other document. An older server that replaced such a
-- document would leave its reflow beside the new bytes.
ALTER TABLE document ADD COLUMN reflow_kind TEXT
    CHECK (reflow_kind IN ('html', 'template'));
-- SQLite cannot add a table constraint: the pair rule is this column's own
-- CHECK, as in 0006 and 0016.
ALTER TABLE document ADD COLUMN reflow_document BLOB
    CHECK ((reflow_kind IS NULL) = (reflow_document IS NULL));
ALTER TABLE document ADD COLUMN reflow_max_screen_width INTEGER
    CHECK (reflow_max_screen_width IS NULL
           OR (reflow_kind IS NOT NULL AND reflow_max_screen_width BETWEEN 1 AND 10000));
-- NULL is true.
ALTER TABLE document ADD COLUMN reflow_toggle INTEGER
    CHECK (reflow_toggle IS NULL OR (reflow_kind IS NOT NULL AND reflow_toggle IN (0, 1)));
ALTER TABLE document ADD COLUMN reflow_header_label TEXT
    CHECK (reflow_header_label IS NULL
           OR (reflow_kind IS NOT NULL AND length(reflow_header_label) BETWEEN 1 AND 200));
ALTER TABLE document ADD COLUMN reflow_remove_empty_tags TEXT
    CHECK (reflow_remove_empty_tags IS NULL OR reflow_kind IS NOT NULL);
