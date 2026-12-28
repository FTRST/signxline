-- oldest-server: this
-- A template is a row of `envelope` with a kind. An older server reads no kind
-- and would take a template for a draft and could send it.
ALTER TABLE envelope ADD COLUMN kind TEXT NOT NULL DEFAULT 'envelope'
    CHECK (kind IN ('envelope', 'template') AND (kind <> 'template' OR status = 'created'));

-- Whether a role of a template must be filled when it is used (spec 5.1).
ALTER TABLE recipient ADD COLUMN template_required BOOLEAN;

-- One row per template: what the list shows, who changed it last and when, and
-- when it was last used. Using a template writes only `last_used_at` here.
CREATE TABLE template (
    envelope_id TEXT PRIMARY KEY REFERENCES envelope (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    changed_by TEXT NOT NULL REFERENCES app_user (id),
    changed_at TIMESTAMPTZ NOT NULL,
    last_used_at TIMESTAMPTZ
);
