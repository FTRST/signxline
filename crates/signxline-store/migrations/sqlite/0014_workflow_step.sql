-- oldest-server: this
CREATE TABLE workflow_step (
    envelope_id TEXT NOT NULL REFERENCES workflow(envelope_id) ON DELETE CASCADE,
    step_id TEXT NOT NULL CHECK (step_id <> ''),
    routing_order INTEGER NOT NULL CHECK (routing_order > 0),
    rule TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending','waiting','released','skipped')),
    triggered_at INTEGER,
    resume_at INTEGER,
    completed_at INTEGER,
    selected_rule_order INTEGER CHECK (selected_rule_order >= 0),
    selected_label TEXT,
    PRIMARY KEY (envelope_id, step_id),
    UNIQUE (envelope_id, routing_order),
    CHECK ((selected_rule_order IS NULL) = (selected_label IS NULL)),
    CHECK ((triggered_at IS NULL) = (status = 'pending')),
    CHECK ((completed_at IS NOT NULL) = (status IN ('released','skipped')))
);
