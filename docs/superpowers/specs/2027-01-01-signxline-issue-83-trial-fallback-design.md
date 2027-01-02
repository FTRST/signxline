# Large sends: the completion trial falls back to a job (#83)

Status: draft of 2027-01-01, for review. It builds the direction the maintainer
agreed on #83 (comment of 2027-01-01 22:23 UTC): fallback to a job, back to a
draft on failure, the whole dispatch held in the `undispatched` state. The
choices in §3 to §8 that the comment doesn't settle are the builder's; §12
lists what the maintainer should look at first. The claim on #83 is confirmed
(`claimed` label).

Sources: `main` at c269ff16; `crates/signxline-api/src/{envelopes,write,complete,timers,workflow,notices}.rs`,
`crates/signxline-api/src/bulk/worker.rs`, `crates/signxline-core/src/workflow.rs`,
`crates/signxline-store/src/workflow.rs`, `apps/signxline/src/server.rs`;
decisions D-0156, D-0177, D-0250, D-0251, D-0253, D-0254, D-0258; the
Plan 1.6 design §4.2 (the trial).

## 1. Purpose

Since Plan 1.6 a send tries out the completion before it answers: every
file is made once, with the longest values and the largest signatures, so
that what can't be completed is refused while the sender can still fix it
(Plan 1.6 §4.2). An envelope near the limits (2,000 pages, 10,000 fields)
needs minutes for that, more than the send's budget, and gets `503` on
every attempt although it could be completed.

Parallel documents and the early release of uploads are on `main` already
(fa106d77), and the browser-test servers already set
`api.send_budget_secs: 120`. What is left is the large envelope itself.

### 1.1 Done when

1. A send whose trial doesn't finish within `api.send_budget_secs` is
   accepted (`201` for a create, `200` for a draft's `PUT`), reads as
   `sent`, and nobody is reached until a job has finished the trial.
2. A trial the job passes dispatches the envelope as if the send had just
   passed it, unless a schedule or a pause still holds it. A trial the job
   fails makes the envelope a draft again, with an audit event and a mail to
   the sender that name the document.
3. Small envelopes behave exactly as today: their refusals still come in the
   response.
4. The 50 ms per page that the trial adds to a send's deadline is gone.
5. The required tests of §10 pass on both databases without depending on
   speed; `make test-completion-limits` sends its envelope and it is accepted.

### 1.2 Out of scope

- DocuSign's `Processing` status and `asynchronous` sends with a
  `transactionId` (a ticket of its own, maintainer on #83).
- Making conversion or preparation asynchronous: their errors name a
  document the caller can fix, so they stay in the request. If the
  measurement of §9 shows that preparation near the limits doesn't fit the
  budget, that needs its own answer.
- Tabs added to an envelope after its dispatch: they can't fall back (§3.4).

### 1.3 What would make this a failure

- A signer is reached, by mail, by an embedded view or by a signing link,
  before the trial passed.
- A failed trial after the `201` leaves the envelope `sent` for ever, or a
  busy or restarted server counts against the document.
- The job holds so much memory or so many render slots that ordinary sends
  wait minutes.
- An older server dispatches an envelope whose trial is still running.

## 2. Approaches

1. **Fallback to a job (chosen, agreed).** The send tries within its budget
   as now; if the budget runs out it commits the send as held, and a job
   finishes the trial.
2. Every send with a trial goes through the job. Simple, but small
   envelopes would lose their refusals in the response. Rejected.
3. Keep the `503` and make the trial faster, e.g. without the comparison of
   drawn pages. That comparison catches real faults, and at 2,000 pages even
   a faster trial needs minutes. Rejected.

## 3. The send

### 3.1 When it falls back

The trial keeps the deadline that conversion and preparation used
(`new.deadline` / `change.deadline`: `api.send_budget_secs` plus the
conversion allowance, at most 120 s). `trial_time`, the 50 ms per page and
per possible conditional signer, is no longer added for a send.

When the deadline passes while the trial waits for room in `TRIALS`, for a
render slot, or while it runs, the trial ends with a new internal outcome
`TrialOut` instead of `ApiError::Busy`. Waiting counts too: the document is
not at fault, and the job will wait instead of the caller. An error of the
trial itself (a refusal naming a document) still answers the request as
today.

`TrialOut` is handled in both places that run a send's trial:
`envelopes.rs` (create with `status: sent`) and `write.rs`
(`TrialMode::Required` of a draft's send, which bulk copies use too). Each
writes the send a last time, without a trial budget and with the trial hold
of §4, and commits. The response is the ordinary one: `201`/`200`, status
`sent`, the same body.

The replays of a send (`ATTEMPTS`) are unchanged: a trial that finished but
whose rows changed meanwhile runs again within the same deadline; a deadline
that passes during a replay falls back like the first run.

### 3.2 What the caller sees

Nothing new in the contract. Status `sent`, `sentDateTime` set, the
recipients `created`, as for a scheduled envelope (D-0253). `envelope-sent`
fires now. The audit trail gets `completion_trial_deferred` (no fields). The
documentation we read has no such state; it is our choice (D-0169).

### 3.3 Status and reads while it waits

As for a scheduled envelope: `sent` in reads and listings, in the sender's
Sent folder, no deadline or reminder running, sending views as for a
scheduled envelope, recipient views and signing links refused with the code
a scheduled envelope gets. A void ends the wait (§5.3); PUT or DELETE of the
whole workflow takes the send back (D-0254), which ends the wait too.

### 3.4 Edits after dispatch

Adding tabs to an envelope that is already out runs a trial too
(`TrialMode::Required` on a sent envelope). People may have acted then, so
there is no hold to fall back to: such an edit keeps its `503`. Our proposal
is to keep the 50 ms per page for these edits only, since they can't fall
back (§12, question 2).

## 4. The hold

The workflow row, which every sent envelope has (`notices::start_clocks`),
gets one more reason to wait in the `armed` phase, beside `manual_hold` (a
pause) and `send_due` (a schedule):

- `trial_since`: the millisecond the send fell back, `NULL` when no trial is
  pending.
- `trial_runs` and `trial_timeouts`: the job's counts (§5.2), 0 by default.

`crate::workflow::held` also returns `true` for a pending trial, so
`route_plan` gives `RoutePhase::Held`, `undispatched` is true, and every
rule that already keeps a scheduled envelope from anyone holds for this one:
no invitation, no embedded signing, no clocks (D-0253, D-0254). The store's
`WorkflowRow::validate` accepts `armed` with `trial_since` as its only
reason, and refuses `trial_since` in any other phase.

With a schedule or a pause beside it, the envelope goes out once all of them
are over, in any order:

- The schedule's timer, firing while the trial is pending, sets
  `schedule_ready` and dispatches nothing, as `dispatch_due` does today when
  a pause is on. The job, finishing, dispatches when there was no schedule
  or `schedule_ready` is set, and no pause is left.
- The end of a pause while the trial is pending records `workflow_ready`
  and dispatches nothing; the job dispatches.
- A trial that passes while the schedule is still ahead, or a pause is on,
  clears `trial_since`, stores the budget and leaves the dispatch to them.

The completion budget that the trial computed is written in the same
transaction that clears `trial_since`, before any dispatch (maintainer's
condition; spec §4 of #73 for how it is written).

## 5. The job

### 5.1 Queue and run

- Kind `completion_trial`, payload `{account, envelope, generation}` (and
  the batch for a bulk copy, §6), `dedupe_key`
  `trial:<envelope>:<generation>`, enqueued in the send's transaction, so a
  commit always leaves a job.
- A `WorkerPool` of its own with one worker, in processes of role `worker`
  or `all`: one trial at a time per process (maintainer's condition).
- It runs the same trial as a send (`complete::trial`) without the send's
  deadline, one document at a time, on the job slots in the account's
  lane, not on the send slots.
- `TRIALS`: it takes its reservation like any trial, since the memory is
  real; with one document at a time that is the base weight only, no frame
  per extra document. On a process of role `all` a large job trial can still
  make a send wait for memory; a send that waits past its budget now falls
  back itself instead of answering `503` (§12, question 3).

### 5.2 Ends and counts

Every attempt starts under the envelope's lock: it compares the workflow
generation and `trial_since` with the payload, drops the job if either
changed (D-0251), and adds one to `trial_runs`.

- Each attempt has a limit of `render.trial_job_secs` (new setting, 1200 s
  by default, 60 to 7200). `make test-completion-limits` takes about 7.5
  minutes on a desktop; 20 minutes leaves room for a busy server.
- An attempt that reaches the limit adds one to `trial_timeouts` and is
  tried again after the queue's backoff. The third timeout is a failed trial
  (§5.3), reason `COMPLETION_TRIAL_TIMEOUT` (our code, D-0006).
- A restart, a lost lease or a wait for memory or slots is not a fault of
  the document: only `trial_runs` counts it. So that a trial that kills its
  process can't hold an envelope for ever, the tenth run is a failed trial
  too, with the same reason.
- A trial that passes but whose rows changed meanwhile (`accept_trial`
  false) runs again at once, without counting a timeout.

### 5.3 Pass, fail, void

Under the envelope's lock, after the generation check:

- **Pass:** store the budget, clear `trial_since`, audit
  `completion_trial_passed`; then dispatch if nothing else holds it, as
  `dispatch_due` does: the sender's right to send is checked again
  (`send_refusal`), `limits::reserve` runs, and a refusal there takes the
  send back as in D-0253.
- **Fail:** the trial refused a document, or §5.2 gave up. Take the send
  back with `reset_intent` through `cancel_send`: a draft again, no sent
  date, audit `workflow_cancel` with `reason` (the error code) and
  `documentId` (the document the trial named; none for a timeout),
  visibility restored as `cancel_send` does, and a new mail kind
  `TrialFailed` to the sender: "You sent {what}. Before anyone received it,
  we found that document {document} could not be completed ({reason}).
  Nobody received it. It is a draft again." `envelope-sent` has fired by then
  and fires again with the next send (as in D-0254).
- **Void or take-back while it waits:** the void, or PUT/DELETE of the
  workflow, raises the generation and ends the hold; the job finds the
  mismatch and stops without writing. A running attempt finds it at its
  write.

## 6. Bulk copies

A copy goes through the ordinary send, in the bulk job, with the same
budget, so it can fall back too. Our proposal:

- While a copy's trial runs in the job, the copy is not settled: its batch
  counts it neither as sent nor as failed, and the source draft stays frozen
  as for a queued copy (D-0258).
- The trial job settles it: a pass calls `finish_copy` as sent (the child
  may still wait for a pause); a failure calls it as failed with the trial's
  error code, and the child stays with the sender as a draft, like any
  failed copy today.
- So the copy's send doesn't call `finish_copy` when it falls back; the
  trial job's payload carries the batch.

## 7. Storage and upgrade

One migration, numbered at merge time (0037 is taken twice today by the open
PRs #188 and #189), both databases, first line `-- oldest-server: this`:

    ALTER TABLE workflow ADD COLUMN trial_since BIGINT;
    ALTER TABLE workflow ADD COLUMN trial_runs INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE workflow ADD COLUMN trial_timeouts INTEGER NOT NULL DEFAULT 0;

An older server would read an armed row with no schedule and no pause, and
either dispatch it or refuse it as inconsistent; so no older server may run
after the migration (agreed on #83; `0035` already says so for the next
release). The new mail kind is a new value in `mail.kind`, covered by the
same line.

Every store query that reads or writes the workflow row gets the columns, in
both drivers, with a `storetest` case for the new validate rules.

## 8. Security and limits

- The hold is kept by the envelope's state, not by the mail sender: every
  path that reaches a recipient already checks `undispatched` / `Held`.
- The job dispatches in the sender's name, with the right to send checked
  again at that time (D-0253).
- The job bounds memory (`TRIALS`), time per attempt and attempts, and reads
  no input that the send didn't already check.

## 9. Measurement first

Before the code: time preparation (no conversion) of the
`completion_at_every_limit` envelope (2,000 pages, 10,000 fields, long
texts) in a release build. If it takes longer than `api.send_budget_secs`
(30 s), the send fails in preparation and this design doesn't help it: that
goes back to #83 before building. The numbers go into the PR.

Measured on 2027-01-01, release build, GitHub `ubuntu-latest` (4 cores,
16 GB), the real worker with `RenderConfig::default()`, on the four
documents of `completion_at_every_limit` (25 MB and 500 pages each, pages
of 1900 × 1600 points whose streams hold 51,800 bytes each), with 10,000
fixed tabs (five per page), run
https://github.com/FTRST/signxline/actions/runs/53226918609 :

| What | Time |
|---|---|
| Flattening, each document | 0.17 s |
| Preparation, documents as sent, fixed tabs | 1.62 s |
| Preparation, flattened documents, fixed tabs | 1.64 s |
| The same with one anchor searched in every document | 1.83 s and 1.77 s |

Preparation, flattening included, takes under 2 s of the 30 s budget, so
it stays in the request as the maintainer asked, and this design is what
the largest sends need. Not measured: pages full of text for the anchor
search, and form fields to transform; both are bounded by the same worker
limits (`MAX_MATCHES_TOTAL`, `MAX_FIELDS`). The measurement was a scratch
test on a fork branch, not kept.

## 10. Tests

Required, none depending on speed. The fallback is forced by a test seam,
`Preparer::trial_deadline(&self, deadline) -> Instant` (default: `deadline`):
a test preparer returns a deadline already passed, so the first trial of a
send always falls back. The job runs the trial for real.

1. Fallback then pass: `201`, status `sent`, recipients `created`, no mail
   queued, no recipient view; then the job runs, the invitations go out, and
   the stored budget equals the one a send without fallback stores.
2. Fallback then fail: a document the trial refuses. The envelope is a
   draft, no sent date, `workflow_cancel` names the document, a
   `TrialFailed` mail goes to the sender and none to a recipient; a second
   send of the fixed draft fires `envelope-sent` again.
3. Void while waiting, and PUT of the workflow while waiting: the job writes
   nothing (generation), no mail to anyone.
4. Restart in between: the first claim ends without a result (lease lost);
   the next worker finishes it; `trial_timeouts` stays 0.
5. An embedded signer gets no recipient view, and a signing link doesn't
   open, while the trial is pending.
6. A schedule and a pause beside the trial, in both orders: out once all are
   over.
7. Three timeouts, and ten runs: each ends as a failed trial (the attempt
   limit is set to a few milliseconds through the seam, not waited for).
8. Bulk: a copy that falls back stays unsettled, then counts as sent, or as
   failed with the trial's code.
9. Store: the validate rules and the columns, on both databases.
10. `make test-completion-limits` sends its envelope and it is accepted (not
    required, as now).

Breaks to replay: the hold (no `Held` for a pending trial), the generation
check, the `schedule_ready` handoff, the budget written before dispatch, the
bulk settle.

## 11. Decisions

| ID | Decision |
|---|---|
| D-0169 (new; Plan 1.6's block, the trial's plan) | A send whose completion trial outruns `api.send_budget_secs` is accepted and held; a job finishes the trial; a pass dispatches, a failure makes a draft again (§3 to §5). Sends no longer add 50 ms per page. |
| D-0253, D-0254 (amended) | A pending trial is one more reason to wait before the dispatch; with a schedule or a pause, the envelope goes out once all are over. |
| D-0258 (amended) | A copy whose trial falls back is settled by the trial (§6). |

## 12. For the maintainer first

1. **Bulk copies (§6):** a copy whose trial falls back stays unsettled in its
   batch until the trial ends, then counts as sent or as failed with the
   trial's code. Right, or should it count as sent at once (its envelope
   reads `sent`) and a later failure leave the count alone, like a void?
2. **Edits after dispatch (§3.4):** adding tabs to an envelope that is out
   can't fall back. Keep the 50 ms per page for those edits only (our
   proposal), or drop it there too and let them get `503`?
3. **Memory on one process (§5.1):** the job takes its full `TRIALS`
   reservation, one document at a time. On a process of role `all` a send
   can then wait for memory, and falls back itself once its budget is used
   up. Enough, or should the job take at most half of `TRIALS`?
4. **Limits (§5.2):** 20 minutes per attempt (new setting
   `render.trial_job_secs`), three timeouts or ten runs, then a failed
   trial. Acceptable?
