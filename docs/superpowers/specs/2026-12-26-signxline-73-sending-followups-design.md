# signxline: follow-ups to #67 (sending and tabs), design

Issue: #73, opened by the maintainer on 2026-12-25 with the points the
review of #67 (Plan 1.4b) left open after #68 and #69. Claimed 2026-12-25,
confirmed with the `claimed` label on 2026-12-26. One pull request, one
commit per point, `Closes #73`.

The issue says none of the four loses a document or a field without a
message. So each fix is narrow: it changes the one behaviour the issue
names, and leaves every other answer as Plan 1.4b decided it.

Sources: the Plan 1.4b design
(`docs/superpowers/specs/2026-12-22-signxline-plan-1.4b-pdf-server-design.md`,
"1.4b design" below), D-0006, D-0148, D-0149 in `docs/compat/decisions.md`,
and the code on `main` at 6ff8eed. No DocuSign source is read or needed:
every point is server behaviour that DocuSign's pages leave open, or a
defect in signxline's own code.

## Decision IDs

Plan 1.4b's block (D-0145 to D-0149) is used up. Points 1 and 2 correct the text
of D-0149, which is where 1.4b decided the slots and the answer they
change; points 3 and 4 change no decision of `docs/compat/decisions.md`. So this item takes
no new ID. If the review of this spec finds one is needed, the maintainer
is asked for a block first (`docs/paths/README.md`, "Decision IDs").

## 1. A limit per account on the send slots

**Now.** `render.send_workers` slots (default 2, 1.4b design §10.4) serve
every account's inline work: the preparation of a send, tabs placed after
a send, the completion trial (`complete::trial`, up to `send_workers`
children at once), and in a process with the API role and no job slots
the file work of `flatten`, `make_file` and `verify_file`
(`RenderPool::file_slot`). One account with enough of it in flight holds
every slot; every other account then waits, and a send whose budget ends
meanwhile answers `503` with `Retry-After: 5`.

**The rule.** One account holds at most half of the process's send slots,
rounded up: `send_workers.div_ceil(2)`. This is the rule the
`prepare_envelope` job already has for its lanes (1.4b design §9.2, "The
job's time"). With the default of 2 that is 1; with 1 slot it is 1, so a
server with one slot behaves as now.

- **Where the account comes from.** The pool picks a slot without
  knowing the account. The API names it with a task-local in
  `signxline_api::render` (beside `TRIAL_WIDTH` and `DOWNLOADING`), scoped
  around every piece of work that can take a send slot: the send's
  preparation (`envelopes::prepare`), tabs after the send
  (`tabs::place_after_send`), the completion trial (`complete::trial`) and
  every call of the file work that can fall back to a send slot. The
  trial's children are polled in the task that holds the scope
  (`trial_documents`), so the task-local reaches them. The plan lists
  every such call site from the code.
- **What counts.** The account's permit is kept in the pool's `Held`,
  beside the slot's own permit, so it is free only once the child is gone
  (1.4b design §10.3), also after a request that was cancelled. Each
  child counts on its own: a trial that runs three children holds three.
- **Order of the waits.** The account's share is taken first, then the
  process slot, as `download.rs` does: an account waiting on its own
  share reserves nothing of the process. Both waits are inside
  `render::waiting_for_slot`, so `run_until` reports `NoSlot` when the
  budget ends during either; a wait outside it would report `Working` and
  answer `UNABLE_TO_LOAD_DOCUMENT`.
- **The trial's width** is capped at the account's share as well as at
  `send_workers` and the number of documents, so that `trial_time`, which
  counts on that width, still holds.
- **Fails closed.** The account's share and the check for an account sit
  in the pool's `acquire`, which every request takes its slot through:
  `run`, and `file_worker` for `flatten`, `make_file` and `verify_file`.
  Only a `Send` slot needs an account; `Image` and `Job` slots never do.
  A send slot asked for with no account in scope is refused there, never
  served without the limit, with a `RenderFailure` of its own that every
  caller maps to an internal error (`500`; a `503` would invite a retry
  that can never succeed): preparation's own mapping (as for
  `Unavailable`), the mapping of preparation's `flatten`, and the trial's
  `file_error`, which today send unknown failures to `Busy`, and every
  other exhaustive match of `RenderFailure` (`pages.rs`, `adoption.rs`,
  the pool's own), none of which should ever see it. `hold_slot` takes its
  permit without a request and is unchanged. The pool's tests that run
  requests on send slots (`apps/signxline/tests/render_pool.rs` through
  `fake_request`, and `render_parity.rs` where it does) set an account in
  their setup; none of their assertions changes. Jobs and page operations
  use their own slots and do not change.
- **Memory.** The shares are kept per account only while one of its slots
  is held or awaited (as `download.rs` keeps its map), so the map does
  not grow with the number of accounts that ever sent.
- **Configuration.** No new key: the share follows from `send_workers`.
  The README's section on the render worker, 1.4b design §10.4 and
  D-0149's "Limits and slots" say so (one account's sends and tabs after
  the send take at most half of the send slots, rounded up, as its drafts
  do of the job slots).

**Tests.** With `send_workers = 2`: while account A holds one slot, A's
second send waits and B's send gets the other slot at once; A's second
send whose budget ends while it waits answers `503` with `Retry-After: 5`
and no body; once A's first slot is free, A's second send goes on. With
`send_workers = 1`, one account can still send. A trial with more documents than the share
runs at most the share's number of children at once. A send slot asked
for with no account is a `500` on the preparation path and its
`flatten` in a process with no job slots, tested against a real `RenderPool` in `apps/signxline/tests/`
(an API-role pool with no job slots for `flatten`); the trial always
sets the account, so its mapping is checked by a unit test of
`file_error`. Each bound is
checked by what holds and what waits, not by time (`CONTRIBUTING.md`,
"Tests that depend on speed"): the stand-in blocks on a gate the test
opens.

## 2. Tabs after a send: `503` when no slot came free

**Now.** `tabs.rs` places tabs for a recipient added after the send
(`place_after_send`) with `tokio::time::timeout_at`; running out of the
call's budget gives `UNABLE_TO_LOAD_DOCUMENT` on the first document, also
when the work was only waiting for a slot. That error is the item's: in a
`POST …/tabs` only `ApiError::Internal` ends the call and every other
error becomes that item's result in the summary (`place_posted`); the
`PUT …/tabs` probe (`open_for_put`) keeps it per document the same way,
and so does a recipient added after the send with tabs through `POST` or
`PUT …/recipients` (`recipients.rs`, which also calls
`place_after_send`). A send in the same state
answers `503` (`envelopes.rs`, `prepare`, through `render::run_until`).

**The rule.** Tabs after the send answer as a send does:

- The work runs under `run_until`. Out of time while waiting for a slot
  (or, after point 1, for the account's share) is `ApiError::Busy`; out
  of time while a worker was at work stays `UNABLE_TO_LOAD_DOCUMENT` on
  the first document (D-0006), as an item's error, as now.
- `Busy` is the server's state, not the item's, so like `Internal` it ends
  the whole call at all three callers (`POST …/tabs`, the `PUT …/tabs`
  probe, and `…/recipients`):
  `503`, `Retry-After: 5`, no body, a `warn` log without any value.
  Nothing of the call is stored: `place_after_send` runs with no
  transaction open and keeps what it opens in memory, so items placed
  before it in the same call are simply never written, and neither are
  their pages.
  A caller can send the same request again.
- The check before an item's work starts, when the budget is spent
  already, stays `UNABLE_TO_LOAD_DOCUMENT` on that item: no slot was
  waited for.

D-0149's "Errors" says: "For tabs added after a send, the item still fails
with `UNABLE_TO_LOAD_DOCUMENT`." That sentence is corrected to this rule
(the whole call `503` when waiting for a slot, the item
`UNABLE_TO_LOAD_DOCUMENT` otherwise), and so is any README or reference
text that repeats it.

**Tests.** A stand-in that holds every send slot: a `POST …/tabs` and a
`PUT …/tabs` for a recipient added after the send, and a `POST
…/recipients` that adds a recipient with tabs after the send, each answer `503` with
`Retry-After: 5` and an empty body, and nothing of the call is stored. A
`POST` with two items, whose first is placed and whose second meets
`Busy`: `503`, and the first item's tabs and pages are not stored either.
A stand-in whose worker never ends: still the item's
`UNABLE_TO_LOAD_DOCUMENT` with the first document's ID. The existing tests
of the after-send placement keep every assertion.

## 3. A list whose items change while `fromField` is kept

**Now.** A list tab filled from a PDF form field keeps `fromField` when a
`PUT` sends it back unchanged, so that a later replacement of the PDF may
fill it again from the field (`tabs.rs`, where `from_field` is kept). It
compares the value and the position of the selected item. When the PDF is
replaced, the field's value is taken back and the list selects the first
item of that value (`prepare.rs`, `take_back_value`). So two changes keep
`fromField` although the sender chose: swapping two items of the same
value so that the other one is selected at the same position, and giving
an earlier, unselected item the selected value. A later replacement of
the PDF then clears or moves the sender's choice.

**The rule.** `fromField` stays only when the value and the whole list of
items (text, value and selection of each, in order) are unchanged.
Anything else is a sender's choice, and `fromField` is cleared, as for
any other change. A `PUT` without `listItems` keeps the stored list, so
it compares equal and keeps `fromField`, as today.

**Tests.** A list tab from a form field with two items of the same value
and different text, for each of the two changes above: send it in a
`PUT`, replace the PDF, and the sender's selection is still there, and
the stored row's `fromField` is false (`fromField` is not in the API, so
the test reads the stored row). A new test checks that the echo of a read
keeps `fromField` and a replacement fills the list again from the field;
no test checks that today. No existing assertion changes.

## 4. The preparation state written on a replayed change

**Now.** `write.rs`, `write_once`: a caller's change after the send runs
the completion trial in its first pass, inside that pass's transaction
after the pass wrote `Change::prep`'s row, and replays the change at the
same envelope version with the trial's row (`Pass::Replay`). The replay
computes the row again from what it reads (`Change::prep`, which copies
the stored `completion_budget`), writes it, and then
`complete::save_budget` writes the whole row the trial returned over it.
Today the two rows can differ only in the budget: the replay runs only at
the same version, and every write of the preparation state either raises
the version or creates the envelope. But the second write is blind: it
does not check what it overwrites, so a later writer of the preparation
state that does not raise the version would be lost without a message,
and the first write stores a budget that is already stale.

**The rule.** The replay compares the trial's row with the row it
computed. If any field other than `completion_budget` differs, the replay
ends as `WriteError::Lost`, so the change is tried again from the start
and its trial runs again: the budget depends on the stamp, which the
trial draws from `envelope_id_stamping`, so a budget may never be stored
beside a state it was not computed for. Otherwise the row is written
once, with the trial's budget. `save_budget` takes the budget, not a row.

The send of a new envelope (`envelopes.rs`, `commit_new`) has the same
trial-then-`save_budget` order across two transactions, but nobody else
can write an envelope before the transaction that creates it commits. It
gets the same one-write rule (the row it writes carries the trial's
budget) so that no blind write remains, and no `Lost` case.

**Tests.** A unit test of the comparison: rows equal but for the budget
give one row with the trial's budget; a row that differs in any other
field gives `Lost`. An integration test of a change for which
`Change::prep` gives a row and a trial runs (a draft's `PUT` with
`status=sent` and a new `envelopeIdStamping`): the stored row afterwards
holds the new stamping and the trial's budget, and the committed
transaction writes the preparation state once (a counter in the tests'
`FaultTx`, counting only the transaction that commits; pass 1's is rolled
back). For most other changes after the send `Change::prep` gives no row
and the state is written once today already. No request today can change the
row between the trial and the replay, so the `Lost` branch is tested by
the unit test only; the pull request says so.

## Safety-critical files

Points 1 and 4 touch code that renders and completes (seals) envelopes:
`apps/signxline/src/render/pool.rs`, `crates/signxline-api/src/render.rs`,
`crates/signxline-api/src/complete.rs`, and the write path of
`crates/signxline-api/src/write.rs` and `envelopes.rs`. They get the `.userrules` 1.5
treatment (full read of the diff, every check, a risk review before each
commit), and the pull request says so. No migration, no new crate, no
change to `Cargo.toml`, `.github/` or `scripts/`.

## Out of scope

Any other limit (per user, per envelope), a new configuration key, the
page operations' and jobs' slots, and any answer other than the four
above. A second problem found on the way is noted for the maintainer, not
fixed here. The pull request says that #73 asks for the changes to
D-0149, a decision of a merged item.
