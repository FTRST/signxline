# Plan 1.7 — Connect and conversion Implementation Plan

> **For agentic workers:** implement this plan task by task, as
> CONTRIBUTING §4 describes. Steps use checkbox (`- [ ]`) syntax.

**Goal:** Accounts and envelopes can register webhooks; every envelope and
recipient event of design §11 reaches them as a signed JSON SIM message, in
order and retried. Non-PDF documents are converted through a Gotenberg
sidecar, and refused without one.

**Architecture:** `signxline-core` emits Connect effects.
`signxline-api` turns them into delivery rows and jobs in the transaction of
the change. New crate `signxline-connect` builds, signs and posts messages.
New crate `signxline-convert` talks to Gotenberg. `apps/signxline` runs
Connect jobs in a worker pool of their own.

**Tech Stack:** as Plan 1.3. `reqwest` 0.13 becomes a direct dependency
(already in `Cargo.lock` through `object_store`), with
`default-features = false` and `rustls`, never `multipart`.

**Spec:** [`2026-12-22-signxline-plan-1.7-connect-conversion-design.md`](../specs/2026-12-22-signxline-plan-1.7-connect-conversion-design.md)
("the spec"). Where the two differ, the spec wins and the plan is corrected.

**How this was written:** with Claude Opus 5.6, without the Superpowers
plugin, from the spec and the code on upstream `main` at `2f6c2f4`, then
reviewed by a separate Opus 5.6 pass, whose findings are worked in.

## Global Constraints

- The Global Constraints of the Plan 1.3 plan hold here too: account and
  `Viewer` filters in SQL, one transaction per write with its audit event,
  slow work outside transactions, `storetest` on both drivers, times from the
  `Clock`, licences, clean room, signed-off commits.
- `Cargo.lock` gains `signxline-connect` and `signxline-convert` and no other
  package. Check with `git diff upstream/main -- Cargo.lock` in every task
  that touches a `Cargo.toml`.
- No HMAC secret, document byte, message body or receiver URL query reaches a
  log, an error or `Debug`. Types holding them implement `Debug` by hand.
- No network call while a `Tx` is open.
- Decisions use D-0170 to D-0178. The migration takes its number at merge.
- Each task is test first: write the test, see it fail for the stated reason,
  implement, see it pass. It ends with `make lint`, `make deny`, `make test`,
  and `make test-pg` when the store changed, then one signed-off commit.

## Delivery

One pull request, `Closes #9`, one commit or more per task. Legacy Connect
messages are not part of it (spec §13).

## Review Focus

- Can an event be committed and never sent? (Tasks 3, 5, 7)
- Can a request reach a private address? (Task 6)
- Can a conversion lose the original document? (Tasks 3, 10)

---

### Task 1: Core: Connect effects

**Files:** modify `crates/signxline-core/src/{envelope,lib}.rs`,
`crates/signxline-core/tests/envelope.rs`,
`crates/signxline-api/src/{write,envelopes,audit}.rs`; create
`crates/signxline-core/src/connect.rs`, `crates/signxline-core/tests/connect.rs`.

- [ ] In `connect.rs`, add `ConnectEvent` with the ten events of design §11,
  `as_str` and `parse` as `EnvelopeStatus` has them.
- [ ] Add `Effect::Connect { event: ConnectEvent, recipient_id: Option<u32> }`
  and `Action::AuthenticationFailed { recipient_id: u32 }`.
- [ ] Write one failing table test, `connect_effects_of_each_action`, with a
  row for every line of spec §7.1's table and every case below it: certified
  delivery, last signer with an unreached carbon copy, add, change and remove
  of a recipient on an open envelope, a recipient sent twice, a move to the
  bin, void, decline. Each row compares the full ordered event list.
- [ ] Emit the effects at the end of `apply`, by comparing the state before and
  after it, so no branch can leave one out. Sort by the order spec §7.1 gives.
- [ ] Add a test that `AuthenticationFailed` changes no state, yields one audit
  and one Connect effect, and is refused for a carbon copy or a closed envelope.
- [ ] `write.rs` and `envelopes.rs` don't handle the new effect yet, and
  `audit_rows` refuses it. Until Task 5, both drop `Effect::Connect` before
  `audit_rows`, marked `// Task 5`, so the existing tests stay green.
- [ ] Run `cargo test -p signxline-core -p signxline-api`. Commit
  `feat(core): Connect effects of envelope transitions`.

### Task 2: Event matching, HMAC key purpose and the address guard

**Files:** modify `crates/signxline-core/src/{connect,crypto}.rs`, the root
`Cargo.toml`; create `crates/signxline-connect/` (`Cargo.toml`, `src/lib.rs`,
`config.rs`, `guard.rs`).

- [ ] Add `UserFilter { all, users, excluded }` with `matches(sender)`, and
  `Subscription { events, .. }` with `wants(event)`. Unknown event names are
  kept as text and never match.
- [ ] Test the filter: all users; listed; not listed; excluded and listed;
  excluded and not listed.
- [ ] Add `SecretPurpose::ConnectHmac` (`"connect-hmac"`). Extend the existing
  purpose tests so a secret sealed for it opens for no other purpose.
- [ ] `config.rs`: `ConnectConfig` with the settings of spec §9.
- [ ] `guard.rs`: `allowed(IpAddr) -> bool` and `check_url(&str, &ConnectConfig)`
  (scheme, length, user info, IP host). Test over a table with an address
  inside and one just outside every range of spec §7.7, `::` included.
- [ ] Commit `feat(connect): subscriptions, HMAC secret purpose, address guard`.

### Task 3: Store: migration, configurations, streams, documents

**Files:** create `NNNN_connect.sql` in both migration folders; modify
`crates/signxline-store/src/{lib,envelopes}.rs`, `sqlite/mod.rs`,
`postgres/mod.rs`, `storetest/mod.rs`,
`crates/signxline-api/tests/common/mod.rs` (`FaultTx` lists every `Tx`
method); create `crates/signxline-store/src/connect.rs`.

- [ ] Write the tables of spec §6, with foreign keys that cascade from
  `envelope`, and the two new columns of `document`.
- [ ] `Tx` methods for configurations (insert, update, delete, get, list) and
  HMAC keys (insert, list, delete by index), each taking the account ID.
  Insert of a configuration (limit 20) and of a key (limit 2) lock the account
  row first; the configuration takes its `connectId` from `next_connect_id`.
- [ ] Insert and get for `connect_snapshot` and `envelope_event_notification`.
- [ ] `Tx::append_delivery(new) -> seq`:
  1. upsert `connect_stream`, adding 1 to `next_seq`, `RETURNING` it (this
     locks the row on PostgreSQL);
  2. insert the delivery;
  3. in a **separate statement**, so that it sees rows committed while it
     waited for the lock, look for an earlier pending delivery of the stream;
  4. enqueue a `connect.deliver` job only when there is none.
- [ ] `Tx::finish_delivery(id, outcome)`: lock the stream row, change the row
  only if it is `pending`, then enqueue the job of the next pending `seq`.
  A second call changes and enqueues nothing.
- [ ] `Tx::start_attempt(id)` (counts it, before the `POST`),
  `Tx::record_failure(id, status, error)`, `Tx::get_delivery(id)`,
  `Tx::repair_streams()` (spec §7.6),
  `Tx::delete_finished_deliveries(before)` (snapshots go with their last
  delivery).
- [ ] `Tx::store_converted_document(..)`: PDF into `blob_id`, the old blob into
  `source_blob_id`, no blob returned for deletion. `DocumentRow` and
  `insert_document` take an optional source too, for a create that sends.
- [ ] `storetest` cases: account isolation of every method; the limits under
  two concurrent inserts; `delivery_chain_never_strands`, which runs
  `append_delivery` and `finish_delivery` against each other 200 times and
  checks that a pending head always has a queued job; `finish_twice`; a job
  used up by lost leases, after which `repair_streams` restarts the stream; a
  `connectId` not reused after a delete;
  `converted_document_keeps_its_source`.
- [ ] Run `make test` and `make test-pg`. Commit
  `feat(store): Connect tables and delivery streams`.

### Task 4: `/connect` operations

**Files:** modify `api/operations.yaml`, `api/esignature.yaml` (generated),
`crates/signxline-api/Cargo.toml`,
`crates/signxline-api/src/{routes,fields,lib,state}.rs`,
`apps/signxline/src/{config,server}.rs`, `examples/dev.yaml`,
`apps/signxline/tests/{config,isolation}.rs`; create
`crates/signxline-api/src/connect.rs`, `crates/signxline-api/tests/connect.rs`.

- [ ] Add the `connect` section of spec §9 with range checks, and pass it into
  `ApiState`.
- [ ] Add the eight operations with their reference pages; run `make api`.
  `routes_match_contract` now fails with eight operations that have no route.
- [ ] Add them to `Operation`, `ROUTES` and `handler_for`, with the small body
  limit on `POST` and `PUT`. Add their isolation cases in the same step: the
  suite's `case(op)` has no wildcard arm, so it doesn't compile without them.
- [ ] Write one parser for both `connectCustomConfiguration` and
  `eventNotification`, applying spec §5: honoured, ignored and refused fields.
- [ ] Tests over HTTP, checked against the contract: create, read, update,
  list, delete; a non-admin gets `USER_LACKS_PERMISSIONS`; each refused field
  by name; missing `version`; `format` absent is accepted;
  `includeData: [""]` is accepted; `allUsers` false without `userIds`; an
  `http` URL; a private IP URL; the 21st configuration.
- [ ] Secrets: `POST` shows the full secret once; `GET` shows four characters;
  deleting index 1 of 2 leaves the other as 1; the third key is refused. The
  secret is 32 random bytes in base64.
- [ ] Commit `feat(api): Connect configurations and HMAC secrets`.

### Task 5: From effects to deliveries

**Files:** modify `crates/signxline-api/src/{write,envelopes,fields,connect}.rs`,
`crates/signxline-api/tests/{connect,envelopes}.rs`.

- [ ] Store `eventNotification` at create. `IGNORED_FIELDS` is shared by three
  checks, so give the create a list of its own without the field; it stays
  ignored in a `PUT` of an envelope and of its documents. Test all three.
- [ ] Add `connect::enqueue(tx, envelope, events)`: match the targets, write one
  snapshot of all that any target asks for, call `append_delivery` per event
  and target. Return at once, with no further query, when nothing matches.
- [ ] Call it from both the create in `envelopes.rs` and `attempt` in
  `write.rs`, after the envelope's rows are written, and remove Task 1's
  `// Task 5` drops.
- [ ] Tests: create with `status=sent` writes `envelope-sent` then
  `recipient-sent`; so does sending a draft; void; a move to the bin; a
  rolled-back write leaves no delivery; 1000 recipients share one snapshot; a
  legacy `eventNotification` is refused and nothing is stored.
- [ ] Commit `feat(api): enqueue Connect deliveries with the change`.

### Task 6: `signxline-connect`: message, signature, guarded client

**Files:** create `crates/signxline-connect/src/{payload,sign,client}.rs`;
modify its `Cargo.toml` and `src/lib.rs`, and the root `Cargo.toml`.

- [ ] `payload.rs`: build the body of spec §7.3. Test each event against a
  checked-in JSON file, the size cap dropping documents only, and two targets
  with different settings on one void: each gets only what it asked for.
- [ ] `sign.rs`: base64(HMAC-SHA256(secret, body)) with `aws-lc-rs`. Test with
  the vectors of RFC 4231.
- [ ] `client.rs`: run `check_url` before every request, then send
  through a `reqwest` client with the filtering DNS hook, no redirects, no
  proxy, the timeout, and `https_only` unless private targets are allowed.
- [ ] Tests that must fail without the guard: `https://127.0.0.1/`,
  `https://[::1]/`, `https://[::ffff:10.0.0.1]/`, `https://2130706433/`, and a
  name that the test resolver points at `10.0.0.1`, and an `http` URL saved
  while private targets were allowed. A redirect is a failed
  attempt and its target gets no request.
- [ ] Check the `Cargo.lock` diff. Commit
  `feat(connect): signed messages and a guarded client`.

### Task 7: Delivery job, worker pool, clean-up

**Files:** create `crates/signxline-connect/src/deliver.rs`; modify
`apps/signxline/src/{worker,server,lib}.rs`,
`apps/signxline/tests/worker.rs`; create
`apps/signxline/tests/connect.rs`.

- [ ] `deliver`: load the delivery (not pending: done); read the target
  (gone or disabled: `dropped`); `start_attempt`; build, sign, post; then
  `finish_delivery`, or `record_failure` and a retry. Never `Permanent` while
  the delivery is pending. It ends as `failed` after 33 attempts, after
  one when acknowledgement is not required, and at once for a refused address.
  Jobs are enqueued with 168 attempts.
- [ ] Run `connect.deliver` in a second `WorkerPool` of `connect.workers`.
  Build that pool inside `server::run`, so the `serve` functions keep their
  signatures, and no pool has the other's kinds.
- [ ] Add `signxline_connect_deliveries_total` by `result`; the `warn` line of
  a failed delivery, without the URL's query; and one warning per
  configuration that asks for HMAC with no key. Test each.
- [ ] Add the daily `connect.cleanup` job, scheduled as the blob sweep is, and
  `connect.repair` every five minutes.
- [ ] End-to-end tests with a loopback receiver and
  `allow_private_targets: true`: done-when 2 of the spec, signatures included;
  a `500` then a `200`; order kept while the first event fails; a dead
  receiver doesn't delay another; an event written while the previous one is
  being sent still arrives; a deleted configuration's waiting event is dropped
  and a new configuration's receiver gets nothing of it.
- [ ] Drive `Delivered`, `Completed`, `Declined` and `AuthenticationFailed`
  through the core and store, and check they arrive (done-when 3).
- [ ] Commit `feat(connect): delivery job with its own workers`.

### Task 8: `signxline-convert`

**Files:** create `crates/signxline-convert/` (`Cargo.toml`, `src/lib.rs`,
`gotenberg.rs`, `form.rs`); modify the root `Cargo.toml`.

- [ ] The `Converter` trait and `NoConverter` of spec §8.1.
- [ ] `form.rs`: a multipart writer with a random boundary and fixed file
  names. Test the exact bytes, and that content holding the boundary's prefix
  is unharmed.
- [ ] `gotenberg.rs`: both routes, the options of spec §8.2, the timeout and
  the output cap. Test against a local fake server: each extension's route; a
  timeout; a `500`; an answer that isn't a PDF; one over the cap.
- [ ] Commit `feat(convert): Gotenberg client`.

### Task 9: Intake of other formats

**Files:** modify `crates/signxline-api/src/{intake,documents,state}.rs` and
their tests.

- [ ] Add `converter: Arc<dyn Converter>` to `ApiState`, `NoConverter` by
  default. Every existing `UNSUPPORTED_FILE_TYPE` test must pass unchanged.
- [ ] With a fake converter, a `docx` is accepted on create and on both document
  `PUT`s, and a `pdf` without its header is still refused.
- [ ] Carry the extension through `Spec` and `next_row`, which hard-codes
  `pdf`, and choose the stored content type from it. Test `GET` of a draft's
  `docx` after a create and after each `PUT`.
- [ ] Commit `feat(api): accept convertible documents`.

### Task 10: Conversion on send

**Files:** modify `crates/signxline-api/src/{envelopes,write}.rs`,
`apps/signxline/src/{config,server}.rs`, `examples/dev.yaml`; tests in
`crates/signxline-api/tests/documents.rs`.

- [ ] One budget function: `min(send_budget_secs + 20 × non-PDF, 120)`.
- [ ] Create with `status=sent`: convert, put the PDF blobs, then the
  transaction, which writes each converted document with its source.
  `Rows::build` pairs documents and blobs one to one today; give it a PDF and
  an optional source for each. Sending a draft: the same between its two transactions, written
  with `store_converted_document`. PDF blobs are deleted when the write fails
  before its commit.
- [ ] Tests: PDF and original are both stored in both paths; a failed
  conversion of a draft leaves the draft and its original as they were; a
  timeout names the right `documentId`; a draft whose converter is gone is
  `UNSUPPORTED_FILE_TYPE`; losing the version race leaves no stray blob.
- [ ] Wire `convert.gotenberg_url`. Commit `feat(api): convert documents on send`.

### Task 11: Tests against a real Gotenberg

**Files:** modify `Makefile`, `.github/workflows/ci.yml`; create
`crates/signxline-convert/tests/gotenberg.rs`,
`apps/signxline/tests/convert.rs` and small original fixtures.

- [ ] `make test-convert`: a Gotenberg image pinned by digest, on an internal
  Docker network, with the tests run from a container on that network (an
  internal network may publish no port to the host; check first).
- [ ] Convert HTML, `docx`, `xlsx` and `png`. Check with `signxline-pdf` (a
  dev-dependency) that the first three hold searchable text.
- [ ] Done-when 5 through the whole server: create and send with HTML, `docx`
  and `xlsx`, and send such a draft; both blobs exist and the envelope is sent.
- [ ] An HTML file and an `.rtf` holding HTML both link a listener on the test
  host. On an ordinary network the listener must get a request, which shows
  the test can fail; on the internal one it must get none.
- [ ] Commit `test(convert): run against Gotenberg`.

### Task 12: Logs and documentation

**Files:** modify `apps/signxline/tests/logs_envelopes.rs`,
`docs/compat/{decisions,matrix}.md`, `README.md`.

- [ ] A log test with markers in an HMAC secret, a document and a URL query.
- [ ] Write D-0170 to D-0178, amend D-0005 for `eventNotification`, and update
  the matrix rows that say "until Plan 1.7".
- [ ] Document running the sidecar without outbound network.
- [ ] Commit `docs: Connect and conversion`.

## Before the pull request

- [ ] Rebase on `upstream/main`, renumber the migration, run
  `scripts/check-migrations.sh upstream/main HEAD`.
- [ ] `make lint`, `make deny`, `make test`, `make test-pg`, `make test-s3`,
  `make test-convert`, `make api-check`; keep the results for the pull request.
- [ ] Fill in the template with the `reqwest` reasons (spec §14), the
  `Cargo.lock` diff, and spec §13's follow-ups.
