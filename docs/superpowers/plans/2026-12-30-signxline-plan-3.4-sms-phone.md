# Plan 3.4 (SMS and phone) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Text messages as a way of delivery, and a phone code as a check of a signer.

**Architecture:** A new crate `signxline-sms` hides the providers behind one trait, as
`signxline-mail` does for SMTP. The outbox carries a channel, so mails and texts share routing,
history and delivery. The proof is a step of the signing session beside the access code.

**Tech Stack:** Rust, axum, sqlx, reqwest, Vue 3, Node (conformance).

**Spec:** [design](../specs/2026-12-30-signxline-plan-3.4-sms-phone-design.md). It wins where the
two differ.

## Global Constraints

- Starts from `main` with Plan 3.3 merged: groups expand one recipient to several mail targets,
  and texts use the same way.
- Without `sms` in the configuration only what spec §3 names changes.
- No number, code or text in a log or error, at any level.
- One migration for both databases, numbered at merge.
- No test depends on speed. The clock is the server's own.
- Own words in texts. Sources as in `CLEAN_ROOM.md`.

## Review Focus

- A code job that runs after its code was replaced sends nothing.
- A signer who has the page open while the sender changes the number loses the session.
- A link in a text opens in a phone's browser and works like a mail's.
- A sender who gives the same number for two recipients gets two separate invitations.
- A server started without its former `sms` section still lets nobody past a check.

---

### Task 1: The provider crate

**Files:** create `crates/signxline-sms/{Cargo.toml,src/{lib,config,http,twilio,log}.rs,tests/providers.rs}`;
modify `apps/signxline/src/config.rs` and the example configuration.

**Produces:** `trait Texter { async fn text(&self, id: Uuid, to: &Number, body: &str) -> Outcome;
async fn call(&self, id: Uuid, to: &Number, code: &str) -> Outcome; fn calls(&self) -> bool }`,
`enum Outcome { Taken, Refused { why: Refusal, code: Option<String> }, Busy, InDoubt }`,
`enum Refusal { NoSuchNumber, OptedOut, Other }`,
`Number::parse(country: &str, number: &str) -> Result<Number, BadNumber>`, `Number::masked()`,
`SmsConfig`.

- [ ] Tests: `taken`, `refused_for_good`, `opted_out`, `cut_off_is_in_doubt`, `no_redirect`,
  `nothing_in_the_log`, `numbers_people_paste`, `numbers_that_cannot_exist`, `config_problems`
- [ ] Implementation, `make lint`, licence list, commit

### Task 2: Recipients with a phone

**Files:** migration for both databases; `store/src/envelopes.rs` and both drivers;
`api/src/{fields,recipients,envelopes,write,views,workflow,bulk,from_templates,templates,account_settings}.rs`,
`api/src/workflow/conditions.rs`, `core/from_template.rs`.

**Produces:** `RecipientRow { delivery: Delivery, phone: Option<Phone>, also: Option<Phone>,
check: Option<PhoneCheck> }`.

- [ ] Tests by spec §4.1 and §5.1: each accepted form stored and returned as given; each
  refusal names its field; ten recipients under two writers; every row of the table of changes;
  templates, roles and conflicts; reachable without email wherever that is asked; the table of
  spec §6; nothing accepted without a provider; upgrade from Plan 3.3's schema
- [ ] `GET …/identity_verification`, in `api/operations.yaml` and `tests/rights.rs`
- [ ] Implementation, commit

### Task 3: Messages

**Files:** `store` outbox (channel), `core/src/mail.rs`, `api/src/{mails,notices,write,complete}.rs`, `signing/src/deliver.rs`,
`crates/signxline-sms/src/words.rs`.

**Consumes:** `Texter`, `RecipientRow`. **Produces:** `MailRow.channel: Channel { Email, Sms }`.

- [ ] Tests by spec §4.2 and §4.3: `each_message_by_its_way`, `second_reminder_by_mail`,
  `fifty_and_no_more` (two workers), `number_changed_on_the_way`, `opted_out_is_told`,
  `both_ways_at_once`, `no_provider_any_more`, `name_with_line_breaks`
- [ ] Implementation, commit

### Task 4: The proof on the server

**Files:** `store/src/{signing,completion}.rs` and drivers (codes, counters, sessions),
`api/src/{entry,write,download}.rs` (the gate is `Fresh::read_for_signer`),
`signing/src/{session,access,download}.rs`, the same two routes for the download page, routes `POST …/phone` and `POST …/phone-code`.

**Produces:** steps `phone` and `phone_code` of the page's state, with masked numbers, `calls`,
`retryAt` and `lockedUntil`.

- [ ] Tests by spec §5.2, among them `every_route_before_the_proof`, `five_wrong_from_two_sessions`,
  `a_used_code_is_used`, `limits_of_sending`, `replaced_code_isnt_sent`, `downloads_ask_too`
- [ ] Implementation, commit

### Task 5: The page

**Files:** `apps/signing-ui/src/screens/{Phone,PhoneCode,Download}.vue`, `api.ts`, `session.ts`, `strings.ts`,
`e2e/`.

- [ ] Unit tests, axe at 320, 390, 768 and 1280 in light and dark, one journey with the `log` driver
- [ ] Implementation, commit

### Task 6: Records and console

**Files:** `api/src/{audit,recipients,complete}.rs`, `crates/signxline-certificate`,
`api/src/console/{people,review}.rs`, `apps/console/src`.

- [ ] Tests: results for each form, right and failed; certificate and trail with masked numbers;
  certificate without a check byte for byte as before; review says *by text*; an edit in the
  console keeps the phone fields
- [ ] Implementation, commit

### Task 7: Clients and documents

**Files:** `tests/conformance` (scenarios 37 to 39, drivers, `server.yaml` with the `log` driver),
`docs/compat/{decisions,matrix}.md`, `README.md` (operations notes), `CHANGELOG.md`.

- [ ] Scenarios with unit tests, live run in four languages
- [ ] D-0340 to D-0348, and the older entries that call these fields refused
- [ ] Review of the whole branch by someone who didn't build it, then one round of fixes
- [ ] Follow-up tickets of spec §10, full run and matrix
