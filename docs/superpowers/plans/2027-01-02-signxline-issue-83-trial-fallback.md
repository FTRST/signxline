# #83 — Large Sends: the Completion Trial Falls Back to a Job: Implementation Plan

> **For agentic workers:** work task by task, in order. Each task is one
> commit (`git commit -s`) with its tests, written before the code. All of
> it is one pull request, which says `Closes #83`. Never split it.

**Goal:** a send whose completion trial doesn't finish within
`api.send_budget_secs` is accepted and held; a job finishes the trial and
then dispatches the envelope, or makes it a draft again with a mail to the
sender naming the document. Small envelopes behave as today.

**Spec:** `docs/superpowers/specs/2027-01-01-signxline-issue-83-trial-fallback-design.md`.
"§n" below refers to it. The spec wins where this plan and it differ.

**Architecture:** the workflow row gains a third reason to wait before the
dispatch (`trial_since`, beside `manual_hold` and `send_due`), so every
existing `Held`/`undispatched` rule keeps recipients out. `complete::trial`
ends with a new outcome `TrialOut` when the send's deadline passes; the two
send paths (`envelopes.rs` create, `write.rs` `TrialMode::Required`) commit
the send as held and enqueue a `completion_trial` job in the same
transaction. The job runs in a worker pool of its own (one worker), one
document at a time, reserving `job_weight` (at most half of `TRIALS`), and
ends in pass (budget stored, then dispatch as `dispatch_due` does), fail
(`cancel_send` + `TrialFailed` mail) or stop (generation changed).

**Tech stack:** Rust, sqlx (SQLite and PostgreSQL), the existing job queue
(`WorkerPool`, `JobHandler`). No new package in `Cargo.lock`.

## Global constraints

- Clean room: only the sources on the spec's Sources line. The fallback and
  its codes are our choices (D-0169, D-0006).
- No recipient is reached (mail, embedded view, signing link) while
  `trial_since` is set. The hold lives in the envelope's state, never in the
  mail sender.
- Both store drivers change together, each new store method with a
  `storetest` case; a new `Tx` method is forwarded in the API tests'
  `FaultTx`.
- Migration numbered at merge time (next free after `upstream/main`), same
  number in sqlite/ and postgres/, first line `-- oldest-server: this`.
- No test depends on speed: the fallback is forced through the
  `Preparer::trial_deadline` seam, the attempt limit through a setting.
- After each task: `make lint` and the task's own tests (SQLite, and
  PostgreSQL in a throwaway database when store code changed; no line may say
  `skipped: SIGNXLINE_TEST_PG_URL`). Each guard is broken once on purpose to
  see its test fail. The full suites run on GitHub.

## Review focus

- §4 the hold: `held()` and `validate()` for a pending trial; the handoff
  with a schedule (`schedule_ready`) and a pause (`workflow_ready`).
- §5.2 the generation check under the envelope's lock before every write of
  the job, and the counts (3 timeouts, 10 runs).
- §5.1.1 memory: the job's reservation taken once, at most `TRIAL_MIB / 2`.
- §6 bulk: whoever ends the hold settles the copy, lock order copy → source.

## Tasks

### Task 1: the workflow columns — built (777f4eec)

Files: `crates/signxline-store/migrations/{sqlite,postgres}/00NN_trial_hold.sql`,
`crates/signxline-store/src/workflow.rs`, `crates/signxline-store/src/{sqlite,postgres}/*.rs`
(every query reading or writing `workflow`), `crates/signxline-store/src/storetest.rs`,
`crates/signxline-store/src/{sqlite,postgres}/mod.rs` (migration list).

Interfaces — Produces: `WorkflowRow { trial_since: Option<i64>, trial_runs: u32, trial_timeouts: u32, .. }`.

- [x] Migration (§7): three `ALTER TABLE workflow ADD COLUMN`, `-- oldest-server: this`.
- [x] `WorkflowRow` fields read and written by every workflow query in both drivers (list them with the regex scan of the workflow skill; attribute each to its `fn`).
- [x] `validate`: `armed` with `trial_since` as its only reason is valid; `trial_since` in any other phase is refused.
- [x] storetest `workflow_trial_hold` (both DBs); `hosted_upgrade` seeds its old-schema policies with raw SQL.
- [x] `scripts/check-migrations.sh upstream/main HEAD` after committing.

### Task 2: the hold in the core and the API

Files: `crates/signxline-api/src/workflow.rs` (`held`, `route_plan`),
`crates/signxline-api/src/write.rs` (`dispatch_due`, end of pause),
`crates/signxline-api/src/timers.rs`.

- [x] `held()` is already true for a pending trial: the row is `armed` with `armed_at` set, so `route_plan` gives `RoutePhase::Held` with no change.
- [x] Schedule timer firing during a trial sets `schedule_ready` and dispatches nothing (`dispatch_due`); the end of a pause waits too (`resume_current`); `set_phase` clears `trial_since` when the phase leaves `armed` (void), `disarm` clears it (take-back).
- [x] API test `scheduled_send::a_pending_trial_holds_the_dispatch` (both DBs, with and without a pause); three breaks replayed and caught.
- [x] Console: `waits` gains `"trial"` (`console/workflow.rs`, `apps/console/src/api.ts`, `Progress.vue` stage text) so the sender sees why it waits.
- [ ] Recipient view and signing link refused while the trial is pending: covered by the Held rules; test it end to end in Task 4 (spec §10 test 5).

### Task 3: `TrialOut` and the fallback in both send paths

Files: `crates/signxline-api/src/complete.rs` (`trial`, `trial_time`),
`crates/signxline-api/src/prepare.rs` (`Preparer::trial_deadline`),
`crates/signxline-api/src/envelopes.rs`, `crates/signxline-api/src/write.rs`,
`crates/signxline-api/src/jobs.rs` (enqueue), audit event names.

Interfaces — Produces: `enum TrialEnd { Passed(..), Out }` (name settled in code),
`Preparer::trial_deadline(&self, deadline: Instant) -> Instant` (default `deadline`),
job kind `completion_trial`, payload `{account, envelope, generation, batch?}`,
dedupe `trial:<envelope>:<generation>`.

- [x] Sends stop adding `trial_time`. Edits after dispatch never had a deadline, so `trial_time` is removed (spec §3.4 updated).
- [x] Deadline passing while waiting for `TRIALS`, a slot, or running → `TrialEnd::Out`, not `ApiError::Busy` (both callers still answer `503` on `Out` until the fallback below); seam `Preparer::trial_deadline`; test `prepare_completion::a_trial_out_of_time`.
- [x] Create: on `TrialEnd::Out` the send is written again held (`envelopes::hold_for_trial`: route `Held`, workflow armed, `trial_since = now`), audit `completion_trial_deferred`, job enqueued in the same transaction (`complete::enqueue_trial`, lane `trial:<account>`); answers `201` as today. Tests: `prepare_completion::a_trial_out_of_time` (create part), `prepare::trial_width_is_the_share` now expects the held send.
- [x] Draft send (`write.rs`): `TrialEnd::Out` while `sending` gives `Pass::Hold(version)`; the next pass makes the request's change on a state whose route is held (the fresh workflow carries `trial_since` only while the change is made, then the policy is armed with it), skips the trial, audits `completion_trial_deferred` and enqueues the job. `workflow::held` counts `trial_since`. Replays (`ATTEMPTS`) unchanged. Test: `prepare_completion::a_trial_out_of_time` (draft part).
- [ ] A bulk copy's send does not call `finish_copy` on fallback; payload carries the batch. (Code done in `write_once`; test still to write: a copy that falls back leaves the batch unsettled and the job's payload names the batch.)
- [ ] Tests (test preparer with a passed deadline): create and PUT both answer `sent`, recipients `created`, no mail queued, one job queued; post-dispatch tab edit still `503` on a passed deadline.

### Task 4: the job — pass

Files: `crates/signxline-api/src/complete.rs` (job trial, `job_weight`),
`crates/signxline-api/src/trial_job.rs` (new handler), `apps/signxline/src/worker.rs`
(`trial_handlers`), `apps/signxline/src/server.rs` (own `WorkerPool`, width 1,
roles `worker`/`all`), `apps/signxline/src/config.rs` (`render.trial_job_secs`,
1200, 60..7200).

- [ ] Under the envelope's lock: compare generation and `trial_since`, drop on mismatch, `trial_runs += 1`.
- [ ] Trial one document at a time on job slots; reservation `job_weight = min(TRIAL_MIB/2, 1 + 3*docMiB + fields/512)`, taken once.
- [ ] Pass: store budget, clear `trial_since`, audit `completion_trial_passed`, then dispatch if nothing else holds (`send_refusal`, `limits::reserve`; refusal takes the send back as D-0253).
- [ ] Tests: spec §10 test 1 (budget equals the no-fallback send's), test 6 (schedule and pause, both orders), test 11 (job held at a seam after reserving; a small send gets its own refusal); unit test of `job_weight` incl. the cap.
- [ ] App test: `serve` starts the pool and passes a non-default `trial_job_secs`.

### Task 5: the job — fail, timeouts, restarts, void

Files: `crates/signxline-api/src/trial_job.rs`, `crates/signxline-api/src/write.rs`
(`cancel_send`), `crates/signxline-core/src/mail.rs` (`MailKind::TrialFailed`),
`crates/signxline-mail/src/templates.rs`.

- [ ] Fail: `cancel_send` with reason and `documentId`, `TrialFailed` mail to the sender (§5.3 text).
- [ ] Attempt limit per outcome; timeout → `trial_timeouts += 1`, retry with backoff; 3rd timeout or 10th run → fail `COMPLETION_TRIAL_TIMEOUT`.
- [ ] Void / workflow PUT or DELETE raise the generation; the job writes nothing.
- [ ] Tests: §10 tests 2, 3, 4, 7 on both DBs.

### Task 6: bulk copies

Files: `crates/signxline-api/src/bulk/worker.rs`, void and workflow take-back in `write.rs`.

- [ ] Job pass/fail calls `finish_copy` as sent / failed with the trial's code.
- [ ] Void or take-back of a copy with a pending trial calls `finish_copy` failed with `COMPLETION_TRIAL_CANCELLED` in the same tx (copy locked before source).
- [ ] Tests: §10 test 8 (batch ends, source draft free, job writes nothing), on PostgreSQL too.

### Task 7: decisions, matrix and docs

- [ ] D-0169 new; D-0253, D-0254, D-0258 amended; D-0006 codes `COMPLETION_TRIAL_TIMEOUT`, `COMPLETION_TRIAL_CANCELLED`.
- [ ] README/examples `render.trial_job_secs`; changelog line; spec updated where the code settled things.

### Task 8: rebase, review rounds and the pull request

- [ ] Rebase on `upstream/main`, renumber the migration, `check-migrations`.
- [ ] Review rounds (security; correctness/concurrency on PG; API; docs; whole change with a break round). Replay the breaks of §10.
- [ ] Push; fork CI on a `plan-check-83` copy if needed; PR with `Closes #83`, the measurements of §9, own choices and limits.
