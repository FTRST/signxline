# Large sends: the completion trial falls back to a job (#83)

Status: agreed; the memory of the job (§5.1.1) is worked out from the
numbers of §9.2 and waits for the maintainer's look. The maintainer agreed the direction on #83 (comment of
2027-01-01 22:23 UTC: fallback to a job, back to a draft on failure, the
whole dispatch held in the `undispatched` state) and answered the four
questions of the first draft on 2027-01-02 08:15 UTC; §12 records the
answers, and each is written into the section it changes. The claim on #83
is confirmed (`claimed` label).

Sources: `main` at 4e7477c2; `crates/signxline-api/src/{envelopes,write,complete,timers,workflow,notices}.rs`,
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
4. The 50 ms per page that the trial adds to a send's deadline is gone for
   sends. Tabs added after the dispatch keep it (§3.4).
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
per possible conditional signer, is no longer added (see §3.4: only sends
ever had it).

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
there is no hold to fall back to.

Settled in the code (Task 3): such an edit has no deadline at all. Only the
two send paths set one (`envelopes.rs` create, `send_once`); every other
write leaves `Change::deadline` at `None`, and `complete::trial` runs
without a timeout then. So the 50 ms per page was only ever added to sends,
and no edit after dispatch could answer `503` for the trial's time. The
maintainer's condition (2027-01-02: don't refuse edits that work today)
holds without keeping `trial_time`, which is removed. Test:
`prepare_completion::a_trial_out_of_time` adds tabs for a later signer
while every trial's deadline has passed, and the edit is stored.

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
- Memory: see §5.1.1. The first draft let the job take the full `TRIALS`
  reservation; the maintainer refused that (2027-01-02), because the
  largest envelope reaches the cap and every other send on the process
  would then fall back and lose its refusals in the response.

#### 5.1.1 What the job keeps in memory

Today's estimate, `trial_weight`, is `1 + 4 × bytes of all documents +
fields / 8` MiB, capped at `TRIAL_MIB` (1024). For the envelope of
`completion_at_every_limit` that is 1 + 400 + 1,250: the cap, and the
field term alone is over it. A send's trial keeps that much because
`Build::files` holds every document's prepared `Part` (its source and its
drawn items) from the first file to the combined ones, and each file
is built twice, in two workers, from a frame that copies its parts.

The job keeps less:

1. **One document at a time.** It reads one document's source from the
   blob store, prepares it, builds and verifies its file, keeps only the
   file's size and hash (as a trial does now), and drops the source, the
   items and the file before it reads the next one. What it holds is then
   the largest single document, not all of them.
2. **Its reservation is what it really holds, at most half of `TRIALS`**
   (512 MiB). It takes the reservation of the largest single stage before
   it starts, never in instalments (the rule of `trial_reservation`), so a
   send's trial always finds the other half.
3. **The combined files** (`combined`, `combined_certificate`) need the
   parts of every document in one worker frame: that is the one stage
   where one document at a time doesn't help. §9.2 measured it: for the
   largest envelope the server process holds about 245 MiB at that stage,
   so it fits in half of `TRIALS` with room to spare, and no change to the
   worker's input is needed.
4. **The job's weight** is its own estimate, not `trial_weight`:
   `job_weight = min(TRIAL_MIB / 2, 1 + 3 × bytes of all documents / MiB
   + fields / 512)`, that is three copies of the documents (the parts,
   the frame and the finished file of the combined stage) and 2 KiB per
   field. For the largest envelope that is 1 + 300 + 19 = 320 MiB against
   the 245 MiB measured. The job takes it once, before its first document,
   for the whole attempt, since the combined stage comes last and needs
   the most.

`trial_weight` itself stays as it is for sends. §9.2 shows that its field
term (1/8 MiB, 128 KiB per field) is far above what a field costs in the
frames (about 1.6 KiB with the longest value); that is why the largest
envelope reaches the cap. Lowering it would let more sends run side by
side, but it is not needed for #83 and it changes how sends share memory,
so we leave it to a ticket of its own if the maintainer wants one.

Test, without depending on speed: while a job's trial is held at a test
seam (after it has taken its reservation), a small send still gets its
answer from its own trial, a refusal included.

### 5.2 Ends and counts

Every attempt starts under the envelope's lock: it compares the workflow
generation and `trial_since` with the payload, drops the job if either
changed (D-0251), and adds one to `trial_runs`.

- Each attempt has a limit of `render.trial_job_secs` (new setting, 1200 s
  by default, 60 to 7200) for each possible outcome: an envelope with a
  conditional recipient runs the trial once per outcome, so its attempt
  may take that many times the limit (maintainer, 2027-01-02). `make test-completion-limits` takes about 7.5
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
budget, so it can fall back too. Agreed by the maintainer (2027-01-02): a
count that says "sent" for a copy that becomes a draft again would be
wrong.

- While a copy's trial runs in the job, the copy is not settled: its batch
  counts it neither as sent nor as failed, and the source draft stays frozen
  as for a queued copy (D-0258).
- The trial job settles it: a pass calls `finish_copy` as sent (the child
  may still wait for a pause); a failure calls it as failed with the trial's
  error code, and the child stays with the sender as a draft, like any
  failed copy today.
- So the copy's send doesn't call `finish_copy` when it falls back; the
  trial job's payload carries the batch.
- **Whoever ends the hold settles the copy.** A void, or a take-back by PUT
  or DELETE of the workflow, while the copy's trial waits makes the job
  stop without writing (§5.3), so the job can't settle it. The void and the
  take-back do: in the same transaction, if the envelope is a bulk copy
  with a pending trial, they call `finish_copy` as failed, with the code
  `COMPLETION_TRIAL_CANCELLED` (our code, D-0006). Otherwise the batch
  never ends and its source draft stays frozen. `finish_copy` locks the
  source after the copy, the order the bulk job already uses.

## 7. Storage and upgrade

One migration, numbered at merge time (0037 is taken twice today by the open
PRs #188 and #189), both databases, first line `-- oldest-server: this`:

    ALTER TABLE workflow ADD COLUMN trial_since BIGINT;
    ALTER TABLE workflow ADD COLUMN trial_runs INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE workflow ADD COLUMN trial_timeouts INTEGER NOT NULL DEFAULT 0;

(PostgreSQL takes `BIGINT` for the two counts, so that both drivers read
them as one 64-bit type; Task 1 of the plan. The store refuses
`trial_since` outside `armed`, so a void or a dispatch clears it in the
same write; the counts stay.)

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

### 9.2 Memory of the largest completion

Measured on 2027-01-02, release build, GitHub `ubuntu-latest` (4 cores,
16 GB), the real worker with `RenderConfig::default()` (each worker limited
to 2,048 MiB of address space), with `completion_at_every_limit`: the four
25 MB, 500-page documents with 2,500 fields each of the longest value, then
the certificate, the combined file and the combined file with the
certificate, each made and verified, one after the other. A scratch copy of
the test printed the process's resident memory and its peak before and
after each stage, and a sampler read every process's resident memory five
times a second. Run https://github.com/FTRST/signxline/actions/runs/53271891847
(fork branch `measure-83b`, deleted afterwards).

| Stage | Frame sent to the worker | Server process, peak resident | Each worker, peak resident | Time (make + verify) |
|---|---|---|---|---|
| One document's file | 29 MiB (25 MiB source, 4 MiB fields) | 108 to 237 MiB, growing as the test keeps each document's parts | 522 MiB | 17 s + 17 s |
| Certificate | 0.1 MiB | 196 to 221 MiB | – | under 0.1 s |
| Combined file (4 parts) | 116 MiB | 314 MiB | 798 to 950 MiB | 68 s + 96 s |
| Combined with certificate (5 parts) | 116 MiB | 314 MiB | 798 to 950 MiB | 70 s + 96 s |

What this says for the job:

- **One document at a time** costs the server process 25 to 60 MiB for
  the largest document (its parts, the frame and the finished file),
  measured as the growth from one document to the next. The test keeps
  every document's parts for the combined files, as `Build::files` does;
  the job would not, until the combined stage.
- **The combined stage** costs the server process about 245 MiB above
  its resting 70 MiB: the parts of all four documents (116 MiB), the
  finished file (101 MiB) and the working space of the frame. It fits in
  half of `TRIALS` (512 MiB).
- **The workers** are separate processes under their own limit of
  2,048 MiB each; the largest, for the combined files, peaks at 950 MiB.
  `TRIALS` doesn't count them, and the job uses one at a time (width 1).
- **Time:** the whole sequence took 7.8 minutes, 5.5 of them for the two
  combined files. A job's attempt adds the trial's per-document work, so
  20 minutes for one outcome leaves room for a busy server.

Not measured: a trial of an envelope with a conditional recipient, which
repeats the same stages for each outcome, one after another, and so needs
no more memory at once; adopted signature images, which are bounded by the
existing image limits and are small beside the documents.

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
   failed with the trial's code; a copy voided, and one taken back, while
   its trial waits: the batch counts it as failed with
   `COMPLETION_TRIAL_CANCELLED`, the batch ends and its source draft is
   free again; the job then writes nothing.
11. Memory: while a job's trial is held at a test seam after taking its
    reservation, a small send gets its answer, a refusal included, from its
    own trial (§5.1.1). The job reserves at most half of `TRIALS`.
9. Store: the validate rules and the columns, on both databases.
10. `make test-completion-limits` sends its envelope and it is accepted (not
    required, as now).

Breaks to replay: the hold (no `Held` for a pending trial), the generation
check, the `schedule_ready` handoff, the budget written before dispatch, the
bulk settle.

## 11. Decisions

| ID | Decision |
|---|---|
| D-0169 (new; Plan 1.6's block, the trial's plan) | A send whose completion trial outruns `api.send_budget_secs` is accepted and held; a job finishes the trial, one document at a time and in at most half of `TRIALS`; a pass dispatches, a failure makes a draft again (§3 to §5). Sends no longer add 50 ms per page; tabs added after the dispatch still do. 20 minutes per outcome and attempt, three timeouts or ten runs. |
| D-0253, D-0254 (amended) | A pending trial is one more reason to wait before the dispatch; with a schedule or a pause, the envelope goes out once all are over. |
| D-0258 (amended) | A copy whose trial falls back is settled by the trial, or as failed with `COMPLETION_TRIAL_CANCELLED` by the void or take-back that ends it (§6). |

## 12. The maintainer's answers (2027-01-02 08:15 UTC)

1. **Bulk copies:** unsettled until the trial ends, then sent or failed with
   the trial's code. Add a test for a copy voided or taken back while its
   trial waits: whoever ends the hold settles the copy (§6, §10 test 8).
2. **Tabs added after dispatch:** keep the 50 ms per page there (§3.4).
3. **Memory:** not enough yet. The job reads one document at a time and
   reserves what it really holds, at most half of `TRIALS`; if the combined
   file makes that impossible, the design gives the numbers and he decides
   (§5.1.1, §9.2). With this worked out, go on to the plan. Worked out:
   the combined stage needs about 245 MiB in the server process, so the
   job reserves `job_weight` (320 MiB for the largest envelope), at most
   half of `TRIALS`, with no change to the worker.
4. **Limits:** 20 minutes for one outcome, not the whole attempt; three
   timeouts and ten runs are fine (§5.2).
