-- oldest-server: this
-- A send whose completion trial outran its budget waits for a job (#83).
-- An older server would read an armed row with no schedule and no pause.
ALTER TABLE workflow ADD COLUMN trial_since BIGINT;
ALTER TABLE workflow ADD COLUMN trial_runs INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workflow ADD COLUMN trial_timeouts INTEGER NOT NULL DEFAULT 0;
