# Plan 1.5 — Signing Experience Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A recipient opens an envelope from an email link or an embedded
view and signs it on a phone, accessibly and within the performance budget.

**Architecture:** `signxline-core` gains the state rules, the rules for
values and the list of mails a change causes. `signxline-mail` builds and
sends messages. `signxline-signing` holds sessions, `/signing/api` and the mail
job, and writes through the compare-and-set path of `signxline-api`.
`apps/signing-ui` is one Vue 3 app that the binary embeds.

**Tech Stack:** Rust 1.98.0 (axum, sqlx, tokio), `lettre`; Vue 3, TypeScript,
Vite, Vitest; Playwright, axe-core, Lighthouse.

**Spec:** [2026-12-23-signxline-plan-1.5-signing-experience-design.md](../specs/2026-12-23-signxline-plan-1.5-signing-experience-design.md)
("spec"). Where the two differ, the spec wins and this plan is corrected.

**Written against** `main` at `2f6c2f4`, before Plans 1.4b and 1.7 merged.
Reviewed twice by codex3 (`gpt-6.3-astra`) on 2026-12-23; the findings of both
rounds are worked in. The second round's fixes were not reviewed again.

**Execution:** subagent-driven, as the maintainer chose on 2026-12-23.

## Start conditions

- [ ] #6 (Plan 1.4b) is closed. No task starts before that.
- [ ] Merge `main` into the branch, and do Task 0.

## Global Constraints

- Licences: only those `CLEAN_ROOM.md` approves; `deny.toml` gains only OFL-1.1, for
  the script fonts (approved 2026-12-23). Every
  new direct dependency is named in the pull request with its licence.
- Clean room: public documentation, published specs and MIT SDKs only. No
  DocuSign account, signing page or email. UI, wording and assets are original.
- `signxline-core` does no I/O. New crates never depend on `apps/signxline`.
- Every change to an envelope is one transaction: compare-and-set on
  `version`, its audit events, its mails. Slow work (argon2, rendering, blobs,
  SMTP) runs outside transactions.
- Tokens, access codes, field values, signatures and decline reasons are in no
  log, `Debug` output, error or audit event.
- Signers' texts, sender texts and disclosures are shown as text, never markup.
- Limits, exact: link 120 days; view 5 minutes, once; session 20 minutes idle,
  12 hours at most; 5 wrong codes lock for 15 minutes; 10 codes a minute per
  address; `returnUrl` 470 characters; signature PNG 1 MiB and 1600×600;
  JS and CSS under 150 KB (150 000 bytes) gzipped in total; interactive in 5 s.
- One migration, `NNNN_signing.sql`, the same number in both folders, taken at
  merge time. Every storage behaviour is a `storetest` case on both databases.
- Decision IDs D-0150 to D-0156 (spec §10); D-0157 to D-0159 stay free.
- Every commit is signed off. Each Rust task ends with `make lint`, `make deny`
  and `make test`, and `make test-pg` when it touches the store. Each app task
  ends with `make signing-ui-lint` and `make signing-ui-test`. Long runs follow
  `AGENTS.md`.
- One pull request, `Closes #7`. One commit per task.

## Review Focus

1. **The phone loses its connection while typing:** the field says it isn't
   saved, saving is tried again, and Finish waits. Nothing typed is lost. (Task 11)
2. **A name the script fonts lack** ("Nguyễn", "李小龙"): the typed signature
   falls back to a bundled or system font, never to empty boxes. (Task 13)
3. **A browser that blocks cookies in frames:** a message that explains it,
   never a loop or a blank frame. (Task 10)
4. **The same link open on two devices:** the last save of a field wins, and
   after a finish on one, the other says it is done. (Task 7)
5. **The phone is turned while drawing:** the strokes stay. (Task 13)

## Files

| File | Responsibility |
|---|---|
| `crates/signxline-core/src/envelope.rs`, `audit.rs` | spec §4 |
| `crates/signxline-core/src/fields.rs` | what a value may be; what is still missing |
| `crates/signxline-core/src/mail.rs` | which mails a change causes |
| `crates/signxline-store/src/signing.rs`, `{sqlite,postgres}/signing.rs`, `storetest/signing.rs` | rows and queries of spec §7.3 |
| `crates/signxline-mail/src/{message,templates,smtp,log}.rs` | messages and the two drivers |
| `crates/signxline-api/src/{write,views}.rs` | shared write path; `createRecipientView` |
| `crates/signxline-signing/src/{state,open,session,access,routes,content,values,finish,deliver,assets}.rs` | sessions, API, mail job, embedded app |
| `apps/signing-ui/src/{main,api,session,strings}.ts`, `App.vue`, `screens/`, `fields/`, `adopt/` | the app |
| `apps/signing-ui/e2e/` | Playwright, axe and Lighthouse |
| `.github/workflows/signing-ui.yml` | their CI |

---

### Task 0: Reconcile with Plans 1.4b and 1.7

**Files:** Modify: this plan and the spec.

- [ ] **Step 1:** From the merged code, fill in this table and correct the
  tasks named. This is reading, not design.

| Needed | Used in |
|---|---|
| the tab row type, its `Tx` read and write, the 18 type names | 2, 7 |
| the function that checks a `numericalTabs` value under `localePolicy` | 2 |
| the function that gives a page's image at 480, 960 or 1600 px, and its text | 6 |
| the request type of the render worker's child process | 7 |
| the size of each page | 6 |
| what 1.4b lets a sender change in tabs after a recipient has opened | 7 |

- [ ] **Step 2:** If #9 (Plan 1.7) has merged: note where `write.rs` queues
  Connect events, so Task 3 keeps it, and that Task 5 must apply
  `Action::AuthenticationFailed` on a wrong code. List its tests that expect
  `envelope-delivered` at the first opening or `envelope-completed` at the last
  signature (`signxline-core/tests/connect.rs`,
  `signxline-connect/tests/deliver.rs`); Task 1 changes them.
- [ ] **Step 3:** If something in the table is missing on `main`, stop and ask
  the maintainer whether 1.5 or 1.4b adds it.
- [ ] **Step 4:** Have a strong model review the changed plan once more, as
  `CONTRIBUTING.md` asks, and work its findings in.
- [ ] **Step 5:** Commit: `docs(plan): Plan 1.5 after 1.4b`.

### Task 1: Core: states and the recipient as actor

**Files:**
- Modify: `crates/signxline-core/src/envelope.rs`, `audit.rs`
- Modify: `crates/signxline-api/src/audit.rs`, `recipients.rs`, `error.rs`
- Test: `crates/signxline-core/tests/envelope.rs`, `tests/audit.rs` or the
  module's tests; `crates/signxline-api/tests/recipients.rs`

**Interfaces — Produces:**
- `Action::Finalize`
- `EnvelopeState::all_acted(&self) -> bool`: no one who can act is pending, and
  the status is `Sent` or `Delivered`
- `Actor::Recipient { guid: RecipientIdGuid, name: String }`
- `ApiError::RecipientUpdateFailed`, code `RECIPIENT_UPDATE_FAILED`, status 400

- [ ] **Step 1: Write the failing tests**

| Test | Asserts |
|---|---|
| `delivered_when_all_have_opened` | orders 1 and 2. After 1 opens and signs: `Sent`, no delivered time. After 2 opens at `t(5)`: `Delivered`, `Some(t(5))` |
| `parallel_signers_both_have_to_open` | both order 1. `Sent` after the first, `Delivered` after the second |
| `carbon_copy_is_not_waited_for` | signer and carbon copy: `Delivered` when the signer opens |
| `certified_delivery_counts` | signer and certified delivery, both order 1: `Delivered` only after both |
| `adding_a_recipient_keeps_delivered` | `Delivered`, then `AddRecipient`: still `Delivered`, the time unchanged |
| `removing_the_last_unopened_makes_it_delivered` | two in parallel, one opened, the other removed at `t(6)`: `Delivered` at `t(6)` |
| `decline_before_opening` | `Declined` from recipient status `Sent`: envelope `Declined`, the recipient's `delivered` is `None` |
| `last_signature_waits_for_finalize` | after the last `Completed`: envelope `Delivered`, `all_acted()`, carbon copy not `Completed` |
| `finalize_completes` | then `Finalize`: `Completed`, carbon copy `Completed`. `Finalize` earlier: `InvalidStatus` |
| `recipient_actor_hashes_by_kind` | hash differs from a `User` with the same ID and name; the hash of a stored `User` record from before this change is pinned as a constant and unchanged |
| `changing_a_recipient_who_has_opened` (API) | the item error is `RECIPIENT_UPDATE_FAILED`; the other items are saved |

- [ ] **Step 2:** `cargo test -p signxline-core` — FAIL: no `Finalize`.
- [ ] **Step 3: Implement.** Replace the envelope part of `delivered()` with
  `fn settle_delivered(state: &mut EnvelopeState, now: OffsetDateTime)`: when
  the status is `Sent` and everyone who can act has a `delivered` time, set
  `Delivered`. Call it at the end of `apply` for every action but `Move` and
  `Void`. In `route()`, with no order pending, leave the state as it is;
  `Finalize` calls the existing `complete()`. The audit body of a recipient is
  `{"type":"recipient","id":…,"name":…}`; `Source` is `Signing`.
- [ ] **Step 4: Update the existing tests** whose expectation the spec
  changes, and no others: those that expect the envelope `Completed` with the
  last signature or certified delivery (now after `Finalize`), and those that
  expect it `Delivered` at the first opening of several, such as
  `completing_an_order_activates_the_next` and
  `certified_delivery_completes_on_view`. The same for the Connect tests of
  Task 0. The commit message lists each one.
- [ ] **Step 5:** `make lint && make deny && make test` — PASS.
- [ ] **Step 6:** Commit: `feat(core): delivered when all have opened; finalize; recipient actor`.

### Task 2: Core: values and mails

**Files:**
- Create: `crates/signxline-core/src/fields.rs`, `src/mail.rs`
- Test: `crates/signxline-core/tests/fields.rs`, `tests/mail.rs`

**Interfaces — Produces:**

```rust
pub enum FieldKind { SignHere, InitialHere, DateSigned, FullName, FirstName, LastName,
    EmailAddress, Email, Company, Title, Text, Number, Numerical, Date, Checkbox,
    RadioGroup, List, Note }
pub struct Field { pub id: Uuid, pub kind: FieldKind, pub required: bool, pub locked: bool,
    pub max_length: Option<u32>, pub options: Vec<String>, pub initial: Option<Value>,
    pub locale: Option<LocalePolicy> }  // LocalePolicy: 1.4b's type
/// JSON: a string, a boolean, or {"adopted": "<id>"}.
pub enum Value { Text(String), Checked(bool), Adopted(Uuid) }
/// Where a field stands; a radio group has one place per option.
pub struct Place { pub document: u32, pub page: u32, pub x: f64, pub y: f64,
    pub width: f64, pub height: f64, pub option: Option<String> }
pub struct PlacedField { pub field: Field, pub places: Vec<Place> }
/// What the signer sees: a locked field's or the server's own value, else the
/// saved one (also a saved "cleared"), else `initial`.
pub fn effective(field: &Field, saved: Option<&Option<Value>>) -> Option<Value>;
pub enum ValueError { Locked, WrongType, TooLong, NotANumber, NotADate, NotAnEmail, NotAnOption }
pub fn check(field: &Field, value: &Value) -> Result<(), ValueError>;
/// IDs of the required fields without a value, in the order given.
pub fn missing(fields: &[Field], values: &BTreeMap<Uuid, Value>) -> Vec<Uuid>;
/// Over the documents' (ID, SHA-256) and the recipient's fields with their places.
pub fn content_revision(documents: &[(u32, [u8; 32])], placed: &[PlacedField]) -> [u8; 32];
/// Over the revision, the values by field ID, and the SHA-256 of each adopted image.
pub fn signed_hash(revision: &[u8; 32], values: &BTreeMap<Uuid, Value>,
    images: &BTreeMap<Uuid, [u8; 32]>) -> [u8; 32];

pub enum MailKind { Invitation, Declined, Voided }
pub enum MailTo { Recipient(u32), Sender }
pub struct Mail { pub kind: MailKind, pub to: MailTo }
pub struct MailRecipient { pub recipient_id: u32, pub guid: RecipientIdGuid,
    pub email: String, pub embedded: bool }
pub struct MailSide<'a> { pub state: &'a EnvelopeState, pub recipients: &'a [MailRecipient] }
/// The net of one committed change, whatever number of actions it took.
/// `before` is `None` for a create. `resend` is the one thing a state can't show.
pub fn mails(before: Option<MailSide<'_>>, after: MailSide<'_>, resend: bool) -> Vec<Mail>;
```

- [ ] **Step 1: Write the failing tests**
  - `fields`: one case per kind that passes and one per `ValueError`.
    `missing` ignores `DateSigned`, `Note` and locked fields, counts an
    unchecked required checkbox and an empty or blank text.
    `signed_hash` doesn't depend on insertion order, and changes with any value,
    any image and the revision. `content_revision` changes when a field moves or
    a locked value changes.
  - `mails`, each asserting the exact list:
    - send with orders 1, 1 and 2: invitations to both of order 1
    - the last of order 1 completes: an invitation to order 2
    - resend: invitations to those now `Sent` or `Delivered`, no one done
    - decline by 1, with 2 invited and 3 not yet: `Sender`, then 2
    - void, and a move to the bin of an open envelope: every invited recipient,
      signed ones included
    - an embedded recipient and a carbon copy get none in any case
    - a recipient put back to `Created` and activated again: a new invitation
    - an embedded recipient whose turn it is becomes remote: an invitation; the
      other way round: none
    - activated and removed in one request: none; the same `recipientId` with
      another GUID or another address: an invitation
    - a create that sends (`before` is `None`)
- [ ] **Step 2:** `cargo test -p signxline-core --test fields --test mail` — FAIL.
- [ ] **Step 3: Implement.** `Numerical` calls the rule of 1.4b (Task 0).
  Dates are `MM/dd/yyyy`; e-mail uses the rule of `recipients::email_is_valid`,
  moved to core and called from there by the API.
- [ ] **Step 4:** the same command, then `make lint && make test` — PASS.
- [ ] **Step 5:** Commit: `feat(core): rules for values, and the mails of a change`.

### Task 3: Store, and one write path for users and recipients

**Files:**
- Create: `crates/signxline-store/migrations/{sqlite,postgres}/NNNN_signing.sql`,
  `src/signing.rs`, `src/sqlite/signing.rs`, `src/postgres/signing.rs`,
  `src/storetest/signing.rs`
- Modify: `crates/signxline-store/src/{lib,envelopes}.rs` and both `mod.rs`;
  `crates/signxline-api/src/{write,envelopes,lib}.rs`

**Interfaces — Consumes:** Tasks 1 and 2. **Produces:**

```rust
pub struct SigningLinkRow { pub token_hash: [u8; 32], pub guid: RecipientIdGuid, pub link_version: u32,
    pub created_at: OffsetDateTime, pub expires_at: OffsetDateTime }
/// Where a recipient is, from the joins; never stored twice.
pub struct RecipientAt { pub account: AccountId, pub envelope: EnvelopeId, pub recipient: u32,
    pub guid: RecipientIdGuid, pub auth_version: u32 }
/// What a transaction needs to check a session again.
pub struct SessionGrant { pub session: Uuid, pub secret_hash: [u8; 32], pub at: RecipientAt }
pub struct RecipientViewRow { pub token_hash: [u8; 32], pub guid: RecipientIdGuid,
    pub auth_version: u32, pub return_url: String,
    pub frame_ancestors: Vec<String>, pub authentication: serde_json::Value,
    pub created_at: OffsetDateTime, pub expires_at: OffsetDateTime, pub used_at: Option<OffsetDateTime> }
pub struct SigningSessionRow { pub id: Uuid, pub secret_hash: [u8; 32], pub guid: RecipientIdGuid,
    pub auth_version: u32, pub view: Option<[u8; 32]>, pub access_ok: bool, pub read_only: bool, pub ended_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub last_seen_at: OffsetDateTime }
pub enum CodeAttempt { Allowed { attempt: u32 }, Locked { until: OffsetDateTime } }
pub enum ViewUse { Opened(RecipientViewRow), Spent(RecipientViewRow), Unknown }
pub enum MailTarget { Recipient(RecipientIdGuid), Sender(EnvelopeId) }
pub struct MailRow { pub id: Uuid, pub to: MailTarget,
    pub kind: MailKind, pub status: MailStatus }  // Queued, Sent, Dropped, Failed
/// Never updated. The newest one is offered for further fields.
pub struct AdoptedSignatureRow { pub id: Uuid, pub guid: RecipientIdGuid, pub initials: bool,
    pub method: String, pub font: Option<String>, pub blob: BlobId, pub sha256: [u8; 32],
    pub created_at: OffsetDateTime }
```

`RecipientRow` gains `auth_version`, `link_version`, `delivery_ip`, `signing_ip`, `user_agent`,
`disclosure: Option<serde_json::Value>`, `decline_reason`, `signed_hash`.
`update_recipient` raises `auth_version` when the name, address,
`client_user_id` or access-code hash changes, and then clears the count of
wrong codes. It raises `link_version` when the address or `client_user_id`
changes, and clears `disclosure` when the name, address or `client_user_id`
does. **The count of wrong codes and the lock are not in `RecipientRow`**: only
the two methods below write them, so an envelope write from an earlier read
can't put old ones back.

New `Tx` methods (all `async`, `Result<_, StoreError>`):
`insert_signing_link(&SigningLinkRow)`,
`signing_link([u8; 32], now) -> Option<(SigningLinkRow, RecipientAt)>` (not
expired, at the current `link_version`, and the recipient has no
`client_user_id`), `insert_recipient_view(&RecipientViewRow)`,
`recipient_view([u8; 32]) -> Option<RecipientViewRow>`,
`use_recipient_view([u8; 32], now) -> ViewUse`,
`insert_signing_session(&SigningSessionRow)`,
`signing_session(Uuid, secret_hash, idle: Duration, now) -> Option<(SigningSessionRow, RecipientAt)>`
(not ended, at the recipient's current `auth_version`; also moves `last_seen_at`),
`ended_session(Uuid, secret_hash) -> Option<SigningSessionRow>` (for its
redirect; kept 24 hours), `grant_read_only(Uuid)`,
`session_frame_ancestors(Uuid) -> Vec<String>`, `allow_signing_session(Uuid)`,
`end_signing_session(Uuid)`, `begin_code_attempt(&RecipientAt, now) -> CodeAttempt`,
`accept_code(&RecipientAt, attempt: u32)` (takes `attempt` off the count, so
later wrong codes stay counted, and lifts the lock if fewer than 5 are left; a
check that is cancelled stays counted),
`put_signing_value(&SessionGrant, Uuid, seq: u64, Option<&serde_json::Value>) -> Save`
with `enum Save { Saved, Behind { seq: u64 }, Refused }` (`None` is kept as a
row that says "cleared", with its number; the same number with the same value is
`Saved`; `Refused` unless the session holds and the recipient is `delivered`; takes
the recipient's row lock, which the finish takes too),
`signing_values(&RecipientAt) -> Vec<(Uuid, serde_json::Value)>`,
`delete_signing_values(&RecipientAt)`,
`insert_adopted_signature(&AdoptedSignatureRow)`, `adopted_signatures(&RecipientAt)`,
`insert_mail(&MailRow)`,
`mail(Uuid) -> Option<MailRow>`, `finish_mail(Uuid, MailStatus) -> bool` (only from
`Queued`), `mails_of_failed_jobs() -> Vec<MailRow>` (still `Queued`),
`delete_expired_signing(now) -> u64`.

In `signxline-api`, now `pub` for `signxline-signing`: `write_envelope`, `Retry`,
`WriteError`, `Target`, `Fresh`, `Change` with its constructors, `ApiState`'s
store, blobs and clock, `store_error`, `intake::discard`, and

```rust
pub struct Writer { pub account: Account, pub viewer: Viewer, pub actor: Actor, pub signer: Option<SessionGrant> }
impl Writer { pub fn recipient(account: Account, sender: UserId, grant: SessionGrant, name: &str) -> Writer; }
/// What a signer's change writes besides the envelope's rows. With `values`, it
/// also deletes the saved ones, in the same transaction.
pub struct SigningChange { pub recipient: RecipientRow, pub values: Option<BTreeMap<Uuid, Value>>,
    pub session: SessionChange }  // Keep, ReadOnly or End
```

- `Target.caller` becomes `Target.writer: &Writer`. The viewer of
  `Writer::recipient` is the envelope's sender, so SQL still limits it to the
  sender's envelopes. **Its narrower right is `signer`:** every run of the
  transaction takes the recipient's row lock, reads the session with
  `signing_session`, and stops with `WriteError::SessionOver` if it doesn't hold.
  `f` then works out the step from these rows and refuses a wrong one. `Fresh`
  never leaves the server: `content.rs` alone turns it into an answer.
- **Lock order everywhere:** envelope, recipient, session, then the rest. SQLite
  has one writer, so there the order doesn't matter.
- `Fresh` gains `tabs`, `signing_values` and `adopted`, read when `signer` is
  set, so that `f` decides on rows of the same transaction, on each retry anew.
- `Change` gains `signing: Option<SigningChange>` and `resend: bool`. `attempt`
  writes, in this order: envelope (compare-and-set), recipients, documents,
  custom fields, tabs and signing rows, audit events, mails, Connect events.
- What doesn't touch the envelope (saving a value, an adoption, a code attempt)
  is a transaction of its own with the same lock and the same check of the
  session and its step. Its audit event, if any, follows through `write_envelope`.

- [ ] **Step 1: Write the failing `storetest` cases**
  - `view_opens_once`: two connections open one view together: one `Opened`,
    one `Spent`; after `expires_at`: `Spent`; an unknown hash: `Unknown`
  - `link_follows_the_address`: unknown after the recipient's email changes, also
    when it changes back, after a `clientUserId` is set, also when it is removed
    again, after `expires_at`, after the recipient is removed, and after another is
    added with the same `recipientId`; two links of one recipient both work
  - `changes_end_sessions_and_views`: each of name, address, `clientUserId` and
    access code, set, changed and cleared; a new `note` or order doesn't. The
    first three also clear the disclosure's acceptance, the code doesn't
  - `parallel_codes_all_count`: 8 attempts together: exactly 5 `Allowed`, 3
    `Locked` until `now + 15 min`; after that time, `Allowed { attempt: 1 }`;
    `accept_code(5)` lifts the lock; `accept_code(1)` after four more wrong ones
    leaves 3 or more counted, never 0
  - `session_ends`: none after 20 idle minutes, after 12 hours of use, or with
    another secret
  - `higher_seq_wins`, whatever the order of arrival: the loser gets `Behind`; a
    late save after a clear is `Behind`; the same save twice is `Saved`; `no_value_after_the_finish`:
    a save that waits for the finish's lock writes nothing
  - `old_adoptions_stay`; the blob sweep keeps the blobs of adoptions
  - `recipient_actor_round_trips`; an `audit_event` written before the
    migration still verifies; `actor_kind` other than `recipient`, or without an
    ID, is refused by the database; the append-only triggers still fire
  - `expired_signing_rows_go`: views 30 days after they expire, sessions 24 hours
    after they end, links at once. Removing a recipient removes all its rows and
    none of the audit trail
- [ ] **Step 2: Write the failing API tests** in `crates/signxline-api/tests/envelopes.rs`:
  `a_send_queues_invitations` (rows and one `deliver_mail` job each, none for a
  carbon copy or an embedded signer), `a_refused_send_queues_nothing` and
  `a_lost_write_queues_nothing` (with the `FaultStore` of `tests/common`).
- [ ] **Step 3:** `cargo test -p signxline-store && cargo test -p signxline-api` — FAIL.
- [ ] **Step 4: Implement.** `audit_event` gets a nullable `actor_kind`: `NULL`
  means user or system as before, `recipient` puts the GUID in `actor_user_id`.
  The column has `CHECK (actor_kind IS NULL OR (actor_kind = 'recipient' AND
  actor_user_id IS NOT NULL))`; no old row is rewritten. The attempt is counted by one conditional
  `UPDATE … RETURNING`. `write.rs::attempt` calls `mails()` for every committed
  change, and the create path does the same, so no operation can forget it. A
  mail's job has the kind `deliver_mail`, payload `{"mail": id}`, 12 attempts.
- [ ] **Step 5:** `make lint && make deny && make test-pg` — PASS;
  `scripts/check-migrations.sh upstream/main HEAD` — exit 0.
- [ ] **Step 6:** Commit: `feat(store): signing tables; mails queued with the change`.

### Task 4: Mail

**Files:**
- Create: `crates/signxline-mail/` (`Cargo.toml`, `src/{lib,message,templates,smtp,log}.rs`,
  `tests/{templates,smtp}.rs`)
- Modify: `apps/signxline/src/config.rs`, `examples/dev.yaml`, `Cargo.toml`

**Interfaces — Produces:**

```rust
pub struct Message { pub to: String, pub to_name: String, pub subject: String,
    pub text: String, pub html: String, pub message_id: String }
pub enum MailError { Retry(String), Permanent(String) }
#[async_trait] pub trait Mailer: Send + Sync { async fn send(&self, m: &Message) -> Result<(), MailError>; }
pub fn mailer(config: &EmailConfig) -> Result<Arc<dyn Mailer>, MailError>;
pub struct Vars<'a> { pub account: &'a str, pub sender: &'a str, pub recipient: &'a str,
    pub subject: &'a str, pub body: &'a str, pub link: Option<&'a str>, pub reason: Option<&'a str> }
pub fn render(kind: MailKind, to: (&str, &str), vars: &Vars<'_>, message_id: String) -> Message;
```

`LogMailer` creates its directory with mode 0700 and each file with 0600.

`EmailConfig`: `driver` (`smtp`, `log`), `from`, `host`, `port`, `tls`
(`starttls`, `implicit`, `none`), `user`, `password: Secret`, `dir`.

- [ ] **Step 1: Write the failing tests**
  - `html_is_escaped`: every variable set to `<b>"&'` appears escaped in `html`
    and as typed in `text`
  - `no_header_injection`: a subject and a name with `\r\nBcc: x@example.test`
    give one header each and no `Bcc`
  - `names_outside_ascii`: "Nguyễn Văn A" and "李小龙" decode back unchanged
  - `reason_only_for_the_sender`: `render(Declined, …)` with `reason: None` has
    no reason line
  - `smtp` against an in-process server: STARTTLS and implicit TLS with
    `rcgen` certificates; a server without STARTTLS is refused and gets no
    `MAIL FROM`; a 4xx is `Retry`, a 5xx on `RCPT` is `Permanent`
  - configuration: `tls: none` with a host that isn't loopback fails; no
    `email` section fails outside dev mode and means `log` to `./data/mail` in
    dev mode; `Debug` doesn't show the password
- [ ] **Step 2:** `cargo test -p signxline-mail` — FAIL.
- [ ] **Step 3: Implement** with `lettre` (`default-features = false`, tokio and
  rustls with aws-lc-rs). `message_id` is `<mail id>@<host of from>`, the same on
  a retry, so a receiver can drop doubles.
- [ ] **Step 4:** `make lint && make deny && make test` — PASS.
- [ ] **Step 5:** Commit: `feat(mail): messages, SMTP and the log driver`.

### Task 5: Sessions and the way in

**Files:**
- Create: `crates/signxline-signing/` with `src/{lib,state,error,open,session,access,routes,deliver}.rs`,
  `tests/common/mod.rs`, `tests/{open,access,mail}.rs`
- Modify: `apps/signxline/src/{config,server,worker}.rs`,
  `crates/signxline-oauth/src/{limits,state}.rs`, `crates/signxline-api/src/recipients.rs`,
  `examples/dev.yaml`
- Create: `crates/signxline-api/src/views.rs`, with `return_to` only; Task 8
  adds the operation

**Interfaces — Produces:**
- `SigningConfig { url: Url, link_days: u32 = 120, session_idle_minutes: u32 = 20 }`,
  required by `serve`; `https`, or `http` on loopback in dev mode.
- `SigningState { api: Arc<ApiState>, config: SigningConfig }`,
  `router(Arc<SigningState>) -> Router`, which answers only on the host of `url`.
- The extractor `Signer { session: SigningSessionRow, writer: Writer, fresh: Fresh, recipient: RecipientRow }`.
- `deliver::run(state: &SigningState, mailer: &dyn Mailer, job: &Job, now) -> Result<(), JobFailure>`.
  With `job.attempts == job.max_attempts`, a failure is the last: it marks the
  mail `Failed` and adds `mail_failed`, if `finish_mail` says it was still queued.
  `deliver::settle_failed(state, now)` does the same for `mails_of_failed_jobs`.
- `limits::Kind::AccessCodeIp`; `limits.access_code_per_minute`, default 10.
- `views::return_to(row: &RecipientViewRow, event: &str) -> String`, used by every
  `redirect`. Test `event_keeps_the_query`: `https://a.test/x?s=1#f` becomes
  `https://a.test/x?s=1&event=signing_complete#f`.

| Route under `/signing/api/sessions` | Body → answer |
|---|---|
| `POST /` | `{"kind":"link"\|"view","token"}` → `201 {"id","state"}` and the cookie, or `200 {"redirect"}` |
| `GET /{id}` | → `State` |
| `POST /{id}/access-code` | `{"code"}` → `State` |

`State` is `{"step", "redirect"?, "lockedUntil"?, "idleSeconds", "sender"?, "envelope"?}`.
`step` is one of `waiting`, `access_code`, `locked`, `disclosure`, `overview`, `fields`,
`read_only`, `done`, `declined`, `voided`. An error is `{"error": code}` with
`unknown_link`, `session_over` (with `redirect`, if there is one), `no_cookie`,
`wrong_code`, `wrong_step`, `invalid_value`,
`missing_values`, `bad_image`, `conflict` or `too_many_requests`.

- [ ] **Step 1: Write the failing tests**
  - `get_changes_nothing`: `GET /s/{token}` ten times: no session, no audit
    event; `POST` then adds one `link_opened`
  - `cookie_is_limited_to_its_session`: name `__Secure-signxline_signing`,
    `Path=/signing/api/sessions/{id}`, `Secure; HttpOnly; SameSite=Lax`; with
    `frameAncestors`, `SameSite=None; Partitioned`; without `Secure` and the
    prefix only in dev HTTP
  - `two_envelopes_side_by_side`: two sessions in one cookie jar both work
  - `foreign_origin_and_missing_header_are_refused`: one guard around the whole
    signing API: every method but `GET` needs `X-Signxline-Signing: 1` and an
    `Origin` that is that of `signing.url`; missing, `null` and another port give
    403. A table over all routes, extended by Tasks 6 and 7, for both cookies
  - `a_changed_recipient_ends_the_session`: code entered, then the sender changes
    the code: the next call says `session_over`; the link asks for the new code
  - `nothing_before_the_code`: with a code set, `State` has `step`, `idleSeconds`
    and nothing else
  - `fifth_wrong_code_locks`: four `wrong_code`, then `locked` with
    `lockedUntil`; the right code is refused until then; an embedded session
    also gets `redirect` with `event=access_code_failed`; the audit has five
    `access_code_failed` and one `recipient_locked`
  - `codes_ignore_case`: "AbC9" set over the API, "aBc9" accepted; a hash made
    from "AbC9" before this change accepts "AbC9"
  - `a_finished_link_says_only_done`: a voided, a declined and a signed one
  - `token_is_made_at_the_send`: before the job, no `signing_link` row; after,
    the hash of the token in the mail; a failed attempt and its retry give two
    links that both open
  - `mail_that_no_longer_applies_is_dropped`: an invitation after a void:
    `Dropped`, nothing sent
  - `giving_up_is_recorded`: a permanent failure, and the twelfth temporary one:
    `Failed`, an audit event `mail_failed` by `System`
  - `a_worker_dies_on_the_last_try`: the clean-up marks the mail `Failed` with one
    `mail_failed`; run twice, still one
  - `not_your_turn_any_more`: a session is open, then a signer is added before
    this one: every route answers `waiting` and no code attempt is counted
  - `an_ended_session_knows_its_way`: a view's session after 21 minutes, and after
    a reload: `session_over` with `redirect`; without the cookie, `no_cookie`
  - `a_stopped_worker_loses_no_mail`: stopped before and after SMTP accepted it:
    sent again after the lease, with the same `message_id`
- [ ] **Step 2:** `cargo test -p signxline-signing` — FAIL.
- [ ] **Step 3: Implement.** A code is verified in `spawn_blocking` as typed,
  then lower-cased; new codes are lower-cased in `hash_access_code`, which the
  create and the recipient operations share. The hourly clean-up job also calls `delete_expired_signing` and
  `settle_failed`. A deleted envelope's
  rows go by `ON DELETE CASCADE`.
- [ ] **Step 4:** `make lint && make deny && make test-pg` — PASS.
- [ ] **Step 5:** Commit: `feat(signing): links, sessions, access codes and the mail job`.

### Task 6: Disclosure, overview and what is read

**Files:**
- Create: `crates/signxline-signing/src/content.rs`; Test: `tests/content.rs`
- Modify: `src/{routes,state}.rs`; `crates/signxline-api/src/disclosure.rs`

**Interfaces — Consumes:** `Signer`; `disclosure::in_language`, made `pub`; page
image, text and size (Task 0). **Produces**, after `/{id}`:

| Route | Answer |
|---|---|
| `GET /disclosure` | `{"language","company","text","hash"}` |
| `POST /disclosure` `{"hash"}` | `State`; `conflict` if the text changed since |
| `POST /continue` | `State` |
| `GET /content` | `{"revision","documents":[{"id","name","pages":[{"width","height","hasText"}]}],"fields":[…],"values":{id: {"value","seq"}},"adopted":{"signature"?: id,"initials"?: id}}` |
| `GET /documents/{doc}/pages/{n}/image?width=480\|960\|1600` | the image, `no-store` |
| `GET /documents/{doc}/pages/{n}/text` | `{"text"}`, empty for a scan |

A field is `{"id","kind","places":[{"document","page","x","y","width","height","option"?}],"label","required","locked","options"?,"maxLength"?,"locale"?}`,
sorted by its first place: document, page, y, then x. Only a radio group has
more than one place, one per option. The state of `overview` also lists the
pages without text (spec §7.5). For locked fields, names, the recipient's email
address and the signing date, the server uses its own value and refuses another
with `invalid_value`.

- [ ] **Step 1: Write the failing tests**
  - `steps_cannot_be_skipped`: a table of every route against every step; all
    but the allowed pairs answer `409 wrong_step`
  - `continue_delivers`: the recipient `delivered`, with address and browser;
    the envelope by Task 1's rule. Twice: the same answer, one audit event
  - `disclosure_is_recorded`: time, address, language and hash on the
    recipient; skipped when `enableEsign` or `mustAgreeToEsign` is false, and
    shown when either is missing
  - `wire_examples`: one JSON file per kind in `tests/fields/`, which the app's
    unit tests read too
  - `what_a_fresh_signer_sees`: a prefilled text, a ticked checkbox, a locked field
    and one that was cleared: `values` holds the `effective` value of each, `seq` 0
    where nothing was saved. `content_revision` uses the same `PlacedField`s
  - `another_person_accepts_again`: accepted, then the sender changes the address:
    the new session's step is `disclosure`
  - `certified_delivery_reads_only_here`: the session that continued can read; a
    new one by the same link gets `done`; after a void an open signing session
    gets `voided` and, by view, `event=exception`
  - `language_follows_the_browser`: `Accept-Language: es, en;q=0.5` with only an
    `en` text gives `en`
  - `certified_delivery_completes_on_continue`, and can still read
  - `only_own_fields`: another recipient's fields and values are never in
    `content`
  - `isolation`: every route with another recipient's cookie: 401
    `session_over`
- [ ] **Step 2:** `cargo test -p signxline-signing --test content` — FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `make lint && make test` — PASS.
- [ ] **Step 5:** Commit: `feat(signing): disclosure, continue and content`.

### Task 7: Values, adoption, finish and decline

**Files:**
- Create: `crates/signxline-signing/src/{values,finish}.rs`; Test: `tests/finish.rs`
- Modify: `src/routes.rs`; the render worker's requests (Task 0)

**Interfaces — Consumes:** `fields::{check, missing, content_revision, signed_hash}`,
`SigningChange`, `write_envelope`. **Produces**, after `/{id}`:

| Route | Body → answer |
|---|---|
| `PUT /values/{field}` | `{"seq", "value": Value \| null}` → `204`, or `409 {"error":"behind","seq"}` |
| `POST /signatures/{signature\|initials}` | PNG, with `?method=drawn\|typed\|uploaded&font=` → `201 {"id"}` |
| `GET /signatures/{adoption id}` | the PNG |
| `POST /finish` | `{"revision", "values": {id: Value}}` → `State`; `409 conflict` for another revision; `422 {"error":"missing_values","fields":[ids]}` |
| `POST /later` | → `State` |
| `POST /decline` | `{"reason"}`, 1 to 1000 characters → `State` |

- [ ] **Step 1: Write the failing tests**
  - `finish_writes_everything_or_nothing`: tabs, recipient, hash, audit events
    `signature_adopted` and `completed`, next invitation; with a store fault at each
    write in turn, none of them
  - `finish_names_what_is_missing`: `422 missing_values` with the field IDs
  - `finish_twice_is_one_signature`: two at once, also with different values, and
    one later: all answer `done`, one `completed` event, the values of the first
  - `either_order`: with the store paused between read and write, each order of
    finish with void, with decline by another signer, and with a tab change. The
    order in the audit trail decides: a finish after a void writes nothing; a
    void after a finish is allowed
  - `another_revision_is_not_signed`: a field moved behind the API's back:
    `conflict`, nothing written
  - `a_session_that_ended_meanwhile`: finish, save, adopt and code entry, each
    paused after the extractor while the session ends: nothing is written
  - `the_adoption_shown_is_the_one_signed`: device B adopts anew while A shows
    the old: A's finish has A's image and its hash. Another recipient's ID, or
    initials in a signature field: `invalid_value`
  - `two_devices`: two sessions of one recipient: the last save of a field is
    kept; after a finish on one, the other's next call answers `done`
  - `unfinished_values_stay_private`: after a save, the tabs and form data of
    the REST API are unchanged
  - `later_and_back`: values and signature are there in a new session
  - `only_a_small_png`: refused with `bad_image`: over 1 MiB (cut off while
    reading), 1601 px wide, a JPEG, a truncated PNG, an animated one, a fully
    transparent one, a header that claims 60000×60000 (read before decoding), and
    a worker that dies, or passes 10 s or 256 MiB, or answers with something that
    isn't a PNG of the same size. The stored bytes are the worker's, with
    no text chunks
  - `decline_before_and_after_continue`: both work; the reason is in the
    sender's mail, not in the other's, the audit or the log
- [ ] **Step 2:** `cargo test -p signxline-signing --test finish` — FAIL.
- [ ] **Step 3:** Implement. Blobs are written before the transaction. As
  `write.rs` does, they are discarded after a definite failure and **kept** when
  the commit's outcome is unknown (`WriteError::AtCommit`).
- [ ] **Step 4:** `make lint && make test-pg` — PASS.
- [ ] **Step 5:** Commit: `feat(signing): values, adoption, finish and decline`.

### Task 8: `createRecipientView`

**Files:**
- Test: `crates/signxline-api/tests/views.rs`
- Modify: `crates/signxline-api/src/{views,routes,fields,state}.rs`, `api/operations.yaml`,
  `api/esignature.yaml` (by `make api`), `crates/signxline-signing/src/open.rs`,
  `apps/signxline/tests/isolation.rs`

**Interfaces — Consumes:** `views::return_to` (Task 5), `RecipientViewRow`.
**Produces:** `Operation::CreateRecipientView`; `ApiState.signing_url: Url`.

- [ ] **Step 1:** Read the public error-code page. Choose the code for a draft,
  for a recipient whose turn has not come and for no match; record page and
  date in D-0151. The spec's rule: a documented code, else signxline's own.
- [ ] **Step 2: Write the failing tests**
  - `matching`: a table over `clientUserId`, `userName`, `email`, `userId` and
    `recipientId`, right and wrong; one without a `clientUserId` on the
    envelope is refused
  - `return_url`: 470 characters pass and 471 fail; `https://u:p@a.test`,
    `http://example.test`,
    `javascript:…` and a relative one fail
  - `an_old_event_is_replaced`: `?event=x&s=1` gives one `event`, signxline's
  - `frame_ancestors`: only origins pass. These fail: `https://a.test; script-src *`,
    `https://*.a.test`, `https://u@a.test`, `https://a.test/x`, `null`;
    the page's CSP has exactly those given, else `'none'`
  - `opened_twice_and_late`: the second time, and after 5 minutes:
    `redirect` with `ttl_expired`
  - `finished_is_read_only`: step `read_only`; leaving gives `viewing_complete`
  - `ignored_fields_are_logged_once`, by name and without values
  - `authentication_is_in_the_audit`: event `view_created`
  - the contract check and the isolation suite cover the operation
- [ ] **Step 3:** `cargo test -p signxline-api --test views` — FAIL.
- [ ] **Step 4:** Implement. The URL is `<signing.url>/signing/view/<token>`;
  the page's `GET` reads the row for the CSP and changes nothing.
- [ ] **Step 5:** `make lint && make api-check && make test` — PASS.
- [ ] **Step 6:** Commit: `feat(api): createRecipientView`.

### Task 9: The app's shell, and the budget

Steps 1 to 3 decide whether Vue fits, so they may be done first, against fixed
JSON. Steps 4 to 7 need the crate of Task 5.

**Files:**
- Create: `apps/signing-ui/{package.json,package-lock.json,tsconfig.json,vite.config.ts,index.html}`,
  `src/{main.ts,App.vue,style.css}`, `e2e/budget.mjs`, `e2e/lighthouse.mjs`;
  `crates/signxline-signing/build.rs`, `src/assets.rs`, `tests/assets.rs`
- Modify: `Makefile`, `.gitignore`

**Interfaces — Produces:** `make signing-ui`, `signing-ui-lint`,
`signing-ui-test`, `signing-ui-e2e`, `signing-ui-deny`; `assets::router() -> Router`.

- [ ] **Step 1:** Build a page with one 960 px page image and 50 inputs over
  it, in Vue 3 with the versions of `apps/desktop`.
- [ ] **Step 2:** `e2e/budget.mjs` adds the gzipped size of every `.js` and
  `.css` in `dist` and exits 1 at 150 000 or more. `e2e/lighthouse.mjs` runs
  Lighthouse (version pinned) on a production build with an empty cache, a
  390×844 viewport, 4× CPU slowdown and Fast 3G (1.6 Mbit/s, 150 ms) three
  times. It exits 1 if the median of the `interactive` audit is over 5000 ms **or
  the audit is missing**. It takes a URL, so that Task 14 can give it a real one.
- [ ] **Step 3:** Run both. **If the shell is over 60 000 bytes or 3500 ms**,
  too little is left for the rest: build the same page with Preact, compare,
  and tell the maintainer before going on. Write the numbers into the spec, §2.
- [ ] **Step 4: Write the failing Rust tests**
  - `csp_is_strict`: exactly `default-src 'none'; script-src 'self'; style-src
    'self'; img-src 'self' blob: data:; font-src 'self'; connect-src 'self';
    base-uri 'none'; form-action 'none'; frame-ancestors 'none'`
  - `no-referrer`, `nosniff`; `no-store` on the page, `immutable` on hashed
    files; other hosts get 404
  - without a `dist`, the page says to run `make signing-ui`
- [ ] **Step 5: Implement.** `build.rs` writes a table of `include_bytes!`
  from `apps/signing-ui/dist`. If that is missing: the placeholder in a debug
  build, an error in a release build. Vite must emit no inline script or style.
- [ ] **Step 6:** `make signing-ui && make lint && make test` — PASS.
- [ ] **Step 7:** Commit: `feat(signing-ui): the app's shell, embedded, and its budget`.

### Task 10: The app: entry screens

**Files:**
- Create: `apps/signing-ui/src/{api,session,strings}.ts`,
  `src/screens/{AccessCode,Disclosure,Overview,Ended,Problem}.vue`,
  `src/parts/{Announcer,IdleWarning,DeclineDialog,HelpDialog}.vue`, a `.test.ts` beside each

**Interfaces — Produces:**
- `api.ts`: `class ApiError { code: string }`; `open(kind, token)`, `getState()`,
  `sendCode(code)`, `disclosure()`, `accept(hash)`, `goOn()`, `content()`,
  `saveValue(id, seq, value)`, `putSignature(which, png, method, font?)`,
  `finish(revision, values)`, `later()`, `decline(reason)`. `ApiError` also has
  `fields?: string[]`; `putSignature` returns the adoption's ID
- `session.ts`: `useSession(): { state: Ref<State>, busy: Ref<boolean>, run(call): Promise<void> }`
- `strings.ts`: `t(key: Key, vars?: Record<string, string>): string`; no text in components

- [ ] **Step 1: Write the failing tests**
  - `the token leaves the address bar`: after opening, the path is
    `/signing/s/<id>` and `history.length` hasn't grown; a reload goes on there
  - `each step shows its screen`: a table over `step`
  - `markup is text`: a disclosure of `<img src=x onerror=…>` makes no `img`
  - `focus moves to the heading` on a step change, and the announcer says it
  - `warning two minutes before the end`: at 18 of 20 idle minutes; "Stay"
    calls `getState`; at 20, `redirect` is followed or the ended screen shown
  - `blocked cookies`: open succeeds, the next call says `no_cookie`: the
    problem screen explains blocked cookies; no second `open`. After
    `session_over`, it follows `redirect` or says that signing has ended
  - `redirect stays in the frame`: `location.replace` of the app's own window
- [ ] **Step 2:** `make signing-ui-test` — FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `make signing-ui-lint && make signing-ui-test` — PASS.
- [ ] **Step 5:** Commit: `feat(signing-ui): entry screens`.

### Task 11: The app: fields and page view

**Files:**
- Create: `src/fields/{FieldControl.vue,store.ts,order.ts}`,
  `src/screens/{PageView,PageText}.vue`, `src/parts/ActionBar.vue`, tests beside each

**Interfaces — Produces:** `useFields(content): { values, status: Record<id,
'saved'|'saving'|'unsaved'|'invalid'>, set(id, value), next(from?): Field | null,
done: number, total: number, flush(): Promise<boolean> }`. `FieldControl` takes
`field`, `modelValue` and `placement: 'page' | 'card'`.

- [ ] **Step 1: Write the failing tests**
  - `every kind has a control`: a table over the 18 kinds: element, `type`,
    `inputmode`, `autocomplete`, accessible name with document and page
  - `next` goes through the required empty fields in order, then round to the
    first, then `null`; the bar then shows Finish
  - `a lost connection`: saving fails twice, then works: `unsaved` is shown, the
    value stays, retries come after 1, 2, 4 … 30 s and on `online`; Finish waits
    for `flush()`, and says so when it can't. The same for "Finish later" and a change
    of mode; closing the page with something unsaved asks first
  - `a session that ended offline`: opened by link, the app opens a new session
    with the token it kept in memory and saves; by view, it lists what was lost
  - `saves carry a rising seq`, going on from the one in `content`, one request at
    a time per field; after `behind` the value is sent again above the number
    given, and "saved" shows only after a 204
  - `far pages have no image`: of 200 pages, at most 7 images are in the page
  - `the image fits the screen`: 390 px at 3× asks for 1600, at 1× for 480
  - `targets are 24 px`: a 6 px checkbox has a 24×24 hit area, and two
    neighbours don't overlap
- [ ] **Step 2:** `make signing-ui-test` — FAIL. **Step 3:** Implement.
- [ ] **Step 4:** `make signing-ui-lint && make signing-ui-test` — PASS.
- [ ] **Step 5:** Commit: `feat(signing-ui): fields and page view`.

### Task 12: The app: simple mode

**Files:** Create: `src/screens/SimpleMode.vue`, `src/parts/ModeSwitch.vue`, tests.

- [ ] **Step 1: Write the failing tests:** one field at a time with label,
  document and page; Back and Next keep values; "Show in document" opens page
  view with that field focused; switching keeps the current field and all
  values; the choice lasts for the session; works at 320 CSS px without
  scrolling sideways.
- [ ] **Step 2:** `make signing-ui-test` — FAIL. **Step 3:** Implement as a lazy
  part, using `FieldControl` with `placement="card"`.
- [ ] **Step 4:** the same and `make signing-ui-lint` — PASS.
- [ ] **Step 5:** Commit: `feat(signing-ui): simple mode`.

### Task 13: The app: adopting a signature

**Files:** Create: `src/adopt/{Adopt,Draw,Type,Upload}.vue`,
`src/adopt/{strokes,image}.ts`, `src/adopt/fonts/` (three OFL fonts, WOFF2),
tests. Modify: `NOTICE`.

**Interfaces — Produces:** `strokes.ts`: `type Point = {x, y, t}` in units of the
pad's width; `smooth(points: Point[]): Path`. `image.ts`:
`toPng(source): Promise<Blob>` (at most 1600×600 and 1 MiB, trimmed, transparent),
`clearBackground(image: ImageData): ImageData`.

- [ ] **Step 1: Write the failing tests**
  - `turning the phone keeps the strokes`: resize from 358×200 to 800×300: the
    same points, redrawn to scale
  - `a glyph the font lacks`: "Nguyễn" and "李小龙": such a font isn't offered;
    if none is left, the system font is
  - `an empty pad can't be adopted`; one dot can
  - `background`: near-white becomes transparent, dark ink stays; a photo of
    4000×3000 comes out within the limits; a file over 20 MB, over 50
    megapixels by its header (read before decoding), or one the browser can't
    decode, gives a message
  - `keyboard only`: open, type, choose a font, adopt, and focus is back on
    the field
  - `adopted once`: the second signature field takes one tap; "Change" replaces
    it everywhere
- [ ] **Step 2:** `make signing-ui-test` — FAIL. **Step 3:** Implement as a lazy
  part.
- [ ] **Step 4:** the same, `make signing-ui-lint`, and `make signing-ui`
  followed by `node e2e/budget.mjs` — PASS.
- [ ] **Step 5:** Commit: `feat(signing-ui): draw, type or upload a signature`.

### Task 14: Browser tests, accessibility and CI

**Files:**
- Create: `apps/signing-ui/playwright.config.ts`, `e2e/server.mjs`,
  `e2e/{email,embedded,modes,adopt,leave,a11y}.spec.ts`,
  `.github/workflows/signing-ui.yml`, `apps/signxline/tests/logs_signing.rs`

- [ ] **Step 1:** `server.mjs` starts the real binary on SQLite with the `log`
  mail driver, seeds it, and reads links from the `.eml` files. It serves HTTPS
  with certificates of `signxline dev certs`. The signing host is `localhost`; the
  page that frames a view is on `127.0.0.1`, which is another **site**, not only
  another origin, so that the cookie rules really apply.
- [ ] **Step 2: Write the tests**, in Chromium, WebKit and Firefox, on 390×844
  and 1280×800:
  - email: two signers in order, from mail to done; the status over REST is
    `sent` until the second continues, then `delivered`
  - embedded, top level and framed: ends at `returnUrl` with `signing_complete`;
    framed also at a timeout without a tap, after a reload, and in a frame with
    `sandbox="allow-scripts allow-same-origin allow-forms"`
  - access code: wrong, right, locked
  - finish later and return; decline; void while signing; idle timeout (with a
    session of 1 minute)
  - the whole path by keyboard only
  - axe on every screen with the tags `wcag2a`, `wcag2aa`, `wcag21a`, `wcag21aa`
    and `wcag22aa`: zero violations, and more than zero rules passed
  - no focused element is hidden by the bar; no sideways scrolling at 320 px,
    which is 1280 px at 400 %; the whole path in simple mode at that width; no
    animation with reduced motion; page text comes in reading order for a
    document with known text
  - no CSP violation is reported; a field lies within 2 px of its place on the
    page; the script fonts load; an adopted signature shows in its field as an
    image with a width above 0, also after a reload
  - no request leaves the signing origin but the last one, to `returnUrl`
  - `lighthouse.mjs` against a real session on the field screen, with a document
    of 10 pages and 50 fields; and a tap on a field works within 5 s
- [ ] **Step 3:** `logs_signing.rs`: the logs of a whole signing, by link and by
  view, and of refused and failing requests to the same addresses, hold no token,
  code, value, decline reason or image bytes.
- [ ] **Step 4:** The workflow runs lint, unit, licence, budget, Lighthouse and
  browser jobs on changes to `apps/signing-ui`, `apps/signxline`, `crates/**`,
  `Cargo.lock`, `Makefile`, `rust-toolchain.toml` or the workflow. `permissions: contents: read`, no secrets,
  `persist-credentials: false`, browsers pinned by Playwright's version.
- [ ] **Step 5:** `make signing-ui-e2e && make test` — PASS.
- [ ] **Step 6:** Commit: `test(signing): browser flows, accessibility and budget in CI`.

### Task 15: Documents, and the signing by hand

**Files:** Modify: `docs/compat/{decisions,matrix}.md`, `README.md`,
`CONTRIBUTING.md` (commands), `NOTICE`, SP1 design §6.1 and §9.1,
`docs/paths/design-owners.md`; Create: `apps/signing-ui/README.md`.

- [ ] **Step 1:** Write D-0150 to D-0156 with sources and dates; amend D-0006,
  D-0134 and D-0137; take the fields now supported off D-0005.
- [ ] **Step 2:** Note for Plan 1.6 in `design-owners.md`: it calls `Finalize`
  when `all_acted()`, and decides whether an envelope can still be voided
  between the last signature and that.
- [ ] **Step 3:** README: `signing` and `email` settings, a host of its own for
  signing, and that a link in a mail is a key to the envelope.
- [ ] **Step 4:** The maintainer, or someone they name, signs once with
  VoiceOver on iOS and once with TalkBack on Android. Anything that stops or
  misleads a signer is fixed before the merge; the rest is listed in the pull
  request.
- [ ] **Step 5:** All of: `make lint`, `make deny`, `make test-pg`,
  `make test-s3`, `make api-check`, `make signing-ui-lint`,
  `make signing-ui-test`, `make signing-ui-deny`, `make signing-ui-e2e`,
  `scripts/check-migrations.sh upstream/main HEAD`.
- [ ] **Step 6:** Commit: `docs: signing experience`. Open the pull request with
  the results, the budget numbers and the new dependencies.

## Order

0, then 1 → 2 → 3 → 4 → 5 → 6 → 7 → 8 for the server. Task 9 needs only Task 0
and is best done early. 10 → 11 → 12 and 13 need 9, and are written against the
JSON of Tasks 5 to 7. 14 needs all of them, 15 comes last.
