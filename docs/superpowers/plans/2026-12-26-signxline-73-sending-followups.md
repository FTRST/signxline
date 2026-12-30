# signxline: follow-ups to #67 (#73), implementation plan

Spec: `docs/superpowers/specs/2026-12-26-signxline-73-sending-followups-design.md`
(commit 80ca578), "the spec" below. Branch `issue-73-sending-followups`,
from `main` at 6ff8eed. One pull request, `Closes #73`; one commit per
task, each signed off (`git commit -s`).

Every task: write the tests first and see them fail for the reason the
task names; then the code; then `make lint` and the task's own tests, and
before the commit every check of the contributor's rules (`make lint`,
`make deny`, `make test`, and `make test-pg` where storage code is
touched). No test may judge time (`CONTRIBUTING.md`, "Tests that depend
on speed"): waits are made by gates the test opens. No existing assertion
changes; a task that would have to change one stops and asks the Director.

Safety-critical (`.userrules` 1.5: code of sealing and of the render
worker): Tasks 3 and 4. They get the full read of the diff and a risk
review before the commit, and the pull request says so.

## Task 1: `fromField` on a list keeps only an unchanged list (spec §3)

**Files:** `crates/signxline-api/src/tabs.rs` (where `from_field` is kept
in the `PUT` of a tab, about line 3555); tests in
`crates/signxline-api/tests/prepare.rs` (beside the tests of form fields
and PDF replacement).

**Code.** Replace the comparison of the selected item's position with a
comparison of the whole `list_items` of the checked tab and the stored one
(`ListItem` derives `PartialEq`): `from_field` stays only when the value
and `tab.props.list_items == shown.props.list_items`. Correct the
`READING` comment above it to say so. A `PUT` without `listItems` already
carries the stored list into `tab.props` (about line 3282): check that,
and keep it so.

**Tests** (each reads the stored tab row for `from_field`, which the API
does not show):
- `list_swap_of_equal_values_clears_from_field`: a draft whose PDF has a
  choice field with two options of the same export value and different
  text; the list tab made from it has `from_field` true. A `PUT` swaps the
  two items so that the other one is selected at the same position: the
  row's `from_field` is false; replacing the PDF leaves the sender's
  selection (the item with its text) selected.
- `list_earlier_item_given_selected_value_clears_from_field`: a `PUT` that
  gives an earlier, unselected item the selected value, position and text
  of the selection unchanged: `from_field` false; after a replacement the
  selection is the one the sender left.
- `list_echo_keeps_from_field`: a `PUT` of the tab exactly as `GET`
  answered it, and one without `listItems`: `from_field` stays true, and a
  replacement of the PDF fills the list again from the field.

## Task 2: tabs after the send answer `503` when no slot came free (spec §2)

**Files:** `crates/signxline-api/src/tabs.rs` (`place_after_send`, about
line 1425; `place_posted`, about line 2738; `open_for_put`, about line
3150); `crates/signxline-api/src/recipients.rs` (the item loop, about
line 910, whose `tabs` call reaches `place_after_send`);
`docs/compat/decisions.md` (D-0149, "Errors"); tests in
`crates/signxline-api/tests/prepare.rs`.

**Code.**
- In `place_after_send`, run `state.preparer.prepare(&work)` under
  `crate::render::run_until(deadline, …)` in place of `timeout_at`:
  `Err(OutOfTime::NoSlot)` logs `warn!("no render slot came free within a
  call's budget")` and returns `ApiError::Busy`; `Err(OutOfTime::Working)`
  returns `UnableToLoadDocument { document_id: first }` as now. The check
  before the work (budget already spent) is unchanged. Fix the `READING`
  comment.
- In `place_posted`, `open_for_put` and the item loop of
  `recipients.rs`, `Busy` ends the call as `Internal` does: `if matches!(placed, Err(ApiError::Internal | ApiError::Busy))
  { return Err(…) }` with the same error, and the same for the probe's
  match. Nothing is written before that point (spec §2); check that no
  blob is put by then and say so in a comment.
- D-0149, "Errors": replace "For tabs added after a send, the item still
  fails with `UNABLE_TO_LOAD_DOCUMENT`." by: tabs added after a send
  (through `…/tabs` or `…/recipients`) answer the same way: the whole
  call `503` while it waited for a slot,
  and the item `UNABLE_TO_LOAD_DOCUMENT` otherwise.

**Tests.** The existing stand-in is `StuckRenderer` (`tests/prepare.rs`,
about line 2075), a renderer under `WorkerPreparer` that either waits for
a slot or never ends. Add beside it a renderer that answers every
request for document 1 and waits for a slot on any other document.
- `after_send_recipients_busy_is_503`: `POST …/recipients` adding a
  recipient with tabs after the send while every send slot is held:
  `503`, `Retry-After: 5`, empty body; the recipient is not added.
- `after_send_tabs_busy_is_503`: a recipient added after the send; the
  stand-in waits for a slot until the budget ends: `POST …/tabs` and
  `PUT …/tabs` each answer `503`, `Retry-After: 5`, an empty body; `GET`
  shows no new tab and the envelope's version is unchanged.
- `after_send_busy_drops_earlier_items`: a `POST` of two items for two
  added recipients, the first placed, the second meeting `Busy`: `503`,
  and neither item's tabs nor pages are stored. The second item needs
  worker work of its own: a tab on document 2, not yet opened (the first
  item's opened pages are kept in `sent`).
- `after_send_working_stays_unable_to_load`: a stand-in at work when the
  budget ends: the item answers `UNABLE_TO_LOAD_DOCUMENT` with the first
  document's ID, as before.

## Task 3: one write of the preparation state on a replay (spec §4)

**Files:** `crates/signxline-api/src/write.rs` (`write_once`, the
`Pass::Replay` path, about lines 1452-1480 and 1625-1632);
`crates/signxline-api/src/complete.rs` (`save_budget`, about line 1395);
`crates/signxline-api/src/envelopes.rs` (`commit_new`, about lines
698-708); tests in `crates/signxline-api/tests/common/mod.rs` (`FaultTx`)
and `crates/signxline-api/tests/prepare_completion.rs`.

**Code.**
- A pure function in `write.rs`, `fn with_budget(computed:
  &EnvelopePrepRow, trial: &EnvelopePrepRow) -> Option<EnvelopePrepRow>`:
  `None` when any field but `completion_budget` differs, else `computed`
  with the trial's budget.
- In the replay pass (`budget` is `Some(trial)`), compute
  `let row = prep.clone().unwrap_or_else(|| fresh.prep.clone())`, then
  `with_budget(&row, &trial)`: `None` returns `Err(WriteError::Lost)`
  before anything is written; `Some(next)` is written once, in the place
  where `prep` is written today (written also when `prep` was `None`, as
  the budget changes). The later `save_budget` call goes away. In the
  first pass nothing changes.
- `save_budget` keeps its signature: `keep_values` (`complete.rs`, about
  line 1391) still calls it with the whole row it read and changed, and
  that path is not part of #73.
- `commit_new`: set the trial's `completion_budget` on `rows.prep` before
  the second `write_rows`, and drop the `save_budget` call there.

**Tests.**
- Unit tests of `with_budget` in `write.rs`: equal but for the budget
  gives `computed` with the trial's budget; each other field differing
  (`envelope_id_stamping`, `preparation_error`, `preparation_blocked`)
  gives `None`.
- `FaultTx` (`tests/common/mod.rs`) counts `set_envelope_prep` per
  transaction: take it out of the `fault_tx!` macro's list and write it by
  hand, add a counter field to `FaultTx`, and add the count to `Faults` in
  `commit` only on `CommitMode::Pass`. Check first that
  `prepare_completion.rs` can build its environment on a `FaultStore`
  with completion on; if not, add that to its setup.
- `replay_writes_preparation_state_once` (`prepare_completion.rs`): a
  draft's `PUT` with `status=sent` and a new `envelopeIdStamping`, with
  completion on: the stored row has the new stamping and the trial's
  budget, and the committed transaction wrote it once.
- The existing completion tests keep every assertion.

## Task 4: a limit per account on the send slots (spec §1)

**Files:** `crates/signxline-api/src/render.rs` (a task-local
`SEND_ACCOUNT: AccountId` beside `TRIAL_WIDTH`, a scope helper, a new
`RenderFailure::NoAccount`); its scopes at `envelopes.rs` (`prepare`),
`tabs.rs` (`place_after_send`) and `complete.rs` (`trial`, its width);
the mappings in `prepare.rs` (both), `complete.rs` (`file_error`),
`pages.rs`, `adoption.rs`; `apps/signxline/src/render/pool.rs`
(`acquire`, `Held`, the per-account map); tests in
`apps/signxline/tests/render_pool.rs`, `render_parity.rs` (setup only),
and `crates/signxline-api/tests/prepare.rs`.

**Code.**
- `render.rs`: `tokio::task_local! { static SEND_ACCOUNT: AccountId }`,
  `pub async fn for_account<F: Future>(account, work: F) -> F::Output`,
  and `pub fn send_account() -> Option<AccountId>`. `RenderFailure` gains
  `NoAccount`, documented as a fault of the server.
- Scopes: wrap the preparer's work in `envelopes::prepare` and
  `place_after_send` in `for_account(account, …)` inside `run_until`, and
  `run_trial` in `complete::trial` likewise, inside `TRIAL_WIDTH`.
- `pool.rs`: a map `AccountId -> Weak<Semaphore>` of
  `send_workers.div_ceil(2)` permits, kept as `download.rs` keeps its own.
  In `acquire`, for `Slot::Send` only, before the fast path
  `try_acquire_owned` (else that path skips the limit): no
  `send_account()` → `Err(RenderFailure::NoAccount)`; else take the
  account's permit, then the process slot, both inside the one
  `waiting_for_slot` wait. `acquire` returns a new type holding the slot's
  permit and the account's (`None` for other slots); `Held` gains a field
  for the account's, and both places that build a `Held` (`exchange` and
  `file_worker`) move it there, so it is freed only when the child is
  gone.
- `complete::trial`: `workers = send_workers().div_ceil(2)`'s share,
  capped by `send_workers()` and the number of documents
  (`min(share, docs)`), so `trial_time` holds.
- Mappings to `Internal` for `NoAccount`: `prepare.rs` (the main mapping,
  as `Unavailable`; and the `flatten` mapping, before its `_ => Busy`),
  `complete.rs` `file_error` (before `_ => Busy`), and each exhaustive
  match the compiler names (`pages.rs`, `pool.rs`; `adoption.rs` ends in
  `_ =>` and uses image slots, so it needs none).

**Tests.**
- `render_pool.rs`: `fake_request` callers on `Slot::Send` run inside
  `for_account` (setup only, no assertion changes). New, with
  `send_workers = 2` and a child held on a gate:
  `send_share_per_account` (A's second request waits while B's starts at
  once; after A's first ends, A's second starts),
  `send_share_wait_is_no_slot` (A's second, run under `run_until` with a
  deadline that has passed while it waits, gives `OutOfTime::NoSlot`),
  `one_slot_one_account_sends` (`send_workers = 1`),
  `send_slot_without_account_refused` (`NoAccount`, for `run` and for a
  file request in an API-role pool with no job slots).
- `trial_width_is_the_share`, with completion on: a trial of three
  documents with `send_workers = 2` (the stand-in overrides
  `send_workers()`, whose default is 1) under a stand-in that blocks each
  request on a gate, on a current-thread runtime, counts at most one
  request in flight (`trial_documents` polls every active job within one
  poll, so the count shows it without waiting for time).
- A unit test of `file_error`: `NoAccount` gives `Internal`. The trial
  always sets the account, so no request reaches it without one.
- A send of account A while A holds its share and the budget ends:
  `503`, `Retry-After: 5`, empty body; B's send in the same state goes
  through.

## Task 5: documents and changelog

**Files:** `README.md` (the render worker's section),
`docs/superpowers/specs/2026-12-22-signxline-plan-1.4b-pdf-server-design.md`
§10.4, `docs/compat/decisions.md` (D-0149, "Limits and slots"),
`CHANGELOG.md` ("Unreleased").

**Text.** One account's sends and tabs after the send take at most half
of the send slots, rounded up; tabs after a send that waited for a slot
answer `503`; nothing about points 3 and 4 beyond one changelog line for
the `fromField` fix. Docs-only checks (`.userrules` 2) if every path is
under `docs/` and `.md`; `README.md` and `CHANGELOG.md` are not, so the
full checks run.

## Done when

All five commits are on the branch with green checks, the risk reviews
of Tasks 3 and 4 have no must-fix, and the pull request text (the
Director's sign-off) names the four points, the D-0149 changes that #73
asks for, the tests and their results, and the risk reviews.
