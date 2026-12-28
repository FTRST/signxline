# Plan 2.1 Templates API Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Templates live as rows of `envelope` with a kind, answer the 25 template operations the contract names, and envelopes can be created from templates (single and composite).

**Architecture:** A template is a row of `envelope` with `kind = 'template'`; its documents, recipients, tabs and custom fields are rows of the same tables. The store's checks take the kind as a required argument. The API handlers are thin routes onto the draft code. `POST /envelopes` turns the request and its templates into one plain definition and runs the ordinary create.

**Tech Stack:** Rust; `signxline-store` (SQLite and PostgreSQL drivers), `signxline-core`, `signxline-api`; `api/operations.yaml` → `make api`.

**Spec:** [2026-12-26-signxline-plan-2.1-templates-api-design.md](../specs/2026-12-26-signxline-plan-2.1-templates-api-design.md)

## Global Constraints

- The spec's §2 to §7 hold word for word. Its numbers aren't repeated here.
- The kind is a required argument of every store check and method, without a default.
- Both drivers change together, with a `storetest` case for every new or changed method.
- Every migration's first line is `-- oldest-server: this`; the changelog "Upgrade" section says all servers stop for the upgrade (spec §7).
- Clean room: public DocuSign docs, the pinned MIT swagger and MIT examples only.
- No new licence; every new dependency is named in the pull request with its licence.
- Commits are signed off. One pull request, `Closes #11`. The migration number is taken at merge time (the next free number after `0018_bulk.sql`).
- Full suites run on GitHub (AGENTS.md "Where tests run"); locally `make lint`, the tests of what changed, `make api-check` when `api/` changed, and `make test-pg` for the store.

## Review Focus

1. A template is never sent, signed, completed, listed, purged or touched by Connect, workflow, notice or bulk send — every query of spec §11 with the wrong kind finds nothing (Task 2).
2. A query that forgets the kind does not compile (Task 2).
3. The four example programs' requests ("Create a template", "Use a template", "Add a document to a template", "Set template tab values") work as each language builds them and the envelope can be signed (Tasks 4 and 5).
4. `TEMPLATE_DOES_NOT_EXIST` for a missing template and one the caller may not see; `ENVELOPE_DOES_NOT_EXIST` for a template ID given to an envelope operation (Task 4).
5. `purgeState` on `Templates_PutTemplate` is refused by name; the recycle bin works as D-0212 says (Task 4).
6. Each row of spec §5.1, each rule of §5.2 and §6, the limits of §7 (Task 5).

---

### Task 1: The migration

**Files:**
- Create: `crates/signxline-store/migrations/sqlite/<next>_templates.sql`, `crates/signxline-store/migrations/postgres/<next>_templates.sql`
- Modify: `CHANGELOG.md` ("Upgrade"), `crates/signxline-store/src/storetest/` (migration cases)
- Test: storetest cases in `crates/signxline-store/src/storetest/`

**Interfaces — Produces:**
- `envelope.kind` (`envelope` or `template`, default `envelope`) with `CHECK (kind IN ('envelope', 'template'))` and `CHECK (kind <> 'template' OR status = 'created')`
- `recipient.template_required` (nullable); `recipient.role_name` already exists since `0018_bulk.sql`
- table `template` (one row per template: `name`, `description`, who changed it last and when, `last_used_at`)

- [x] **Step 1: Failing tests.** Store tests: a new envelope has kind `envelope`; an unknown kind is refused; a template cannot take a status other than `created`; a template row holds `name`, `description`, the last change and `last_used_at`; `recipient.template_required` may be empty.
- [x] **Step 2:** `cargo test -p signxline-store` — FAIL.
- [x] **Step 3:** Write the migration in both drivers, first line `-- oldest-server: this`, as spec §7 says. `make test-pg` starts its own PostgreSQL.
- [x] **Step 4:** Add the changelog "Upgrade" note (spec §7): all HTTP servers, schedulers and workers stop for this migration; an older server would read a template as a draft and could send it.
- [x] **Step 5:** PASS. Commit: `feat(store): templates as envelopes with a kind`.

### Task 2: The store — the kind in every check and method

**Files:**
- Modify: `crates/signxline-store/src/model.rs`, `src/lib.rs`, `src/envelopes.rs`, `src/tabs.rs`, `src/bulk.rs`, `src/signing.rs`, `src/completion.rs`, `src/connect.rs`, `src/workflow.rs`
- Modify both drivers: `src/sqlite/{mod.rs,signing.rs,completion.rs,connect.rs,workflow.rs,bulk.rs}`, `src/postgres/{mod.rs,signing.rs,completion.rs,connect.rs,workflow.rs,bulk.rs}`
- Test: `crates/signxline-store/src/storetest/`

**Interfaces — Produces:**
- `pub enum EnvelopeKind { Envelope, Template }`; every check and store method of the spec §11 table takes it as a required argument
- `push_list_where` leaves templates out of envelope lists and filters template lists by kind
- `purge_draft`, `versioned_envelope`, `update_with_policy`, `insert_envelope` take the kind; `update_with_policy` refuses a status change on a template

- [x] **Step 1: Failing tests.** One test per area of the spec §11 table that a template is left alone by: signing (`hold_session`, `may_fill_in`, `open_signing_link`, `open_recipient_view`, `hand_over`, `session_for_redirect`, `recipients_with_lost_codes`), completion, Connect (`config_row`, `insert_event_notification`, `insert_connect_snapshot`, `append_delivery`), workflow and notice jobs (`notice_cursor`, `lock_due`, `scan_due`, `load_steps`, `save_steps`), lists, purging, envelope writes, bulk send. Plus every method with the wrong kind.
- [x] **Step 2:** `cargo test -p signxline-store` — FAIL.
- [x] **Step 3:** Change both drivers together; the kind goes in the `VISIBLE` check in the same statement as the account and viewer. `grep` the drivers for `envelope` to find every query of the table and attribute each to the spec §11 table; a query that isn't there is either an envelope-only write or gets the kind too.
- [x] **Step 4:** PASS on SQLite and `make test-pg`. Commit: `feat(store): every check and query knows the kind`.

### Task 3: The core — templates on the envelope model

**Files:**
- Modify: `crates/signxline-core/src/envelope.rs`, `src/visibility.rs`, `src/workflow.rs`, `src/audit.rs`
- Test: `crates/signxline-core/tests/` (new `templates.rs`)

**Interfaces — Produces:**
- the kind on the envelope model; `Recipient` carries `role_name` (unique per template, byte for byte) and `template_required`
- the core refuses to send or sign a template; no preparation of a template
- the `template` table row written on create; `last_used_at` written on use

- [x] **Step 1: Failing tests.** Sending, signing, completing or purging a template is refused; two recipients of one template with the same `roleName` are refused; `templateRequired` round-trips; creating a template writes its `template` row; using one writes only `last_used_at`.
- [x] **Step 2:** FAIL; then implement; PASS. Commit: `feat(core): templates carry roles and are never sent`.

### Task 4: The API — the 25 operations

**Files:**
- Modify: `api/operations.yaml` (25 entries, spec §11 table: operation ID, method, path, docs), `api/esignature.yaml` (`make api`), `crates/signxline-api/src/contract_names.rs`
- Modify: `crates/signxline-api/src/{routes.rs,documents.rs,recipients.rs,tabs.rs,custom_fields.rs,folders.rs,names.rs,error.rs,write.rs}` and a new `templates.rs`
- Modify: `crates/signxline-api/tests/http.rs` (route counts), `apps/signxline/tests/isolation.rs` (an arm per operation)
- Test: new `crates/signxline-api/tests/templates.rs`

**Interfaces — Produces:**
- the 25 operations under `/restapi/v2.1/accounts/{accountId}`, each a thin handler onto the draft code
- the list's filters and `include`; the folders bin (D-0212); `purgeState` on `Templates_PutTemplate` refused by name
- errors: `TEMPLATE_DOES_NOT_EXIST` for a missing template or one the caller may not see; `ENVELOPE_DOES_NOT_EXIST` for a template ID given to an envelope operation

- [x] **Step 1: Failing tests.** Each operation's fields read, refused and ignored (spec §3, §4, §11), its errors; the four example programs' requests as each of the four languages builds them; `make api-check`.
- [x] **Step 2:** FAIL; then implement the routes; `make api`, `make api-check`.
- [x] **Step 3:** PASS. Commit: `feat(api): the 25 template operations`.

### Task 5: Envelope create from templates

**Files:**
- Create: `crates/signxline-core/src/from_template.rs` (the function of spec §2.2: request and templates in, one plain definition out)
- Modify: `crates/signxline-api/src/envelopes.rs` (`POST /envelopes` calls it when the body has `templateId` or `compositeTemplates`)
- Test: `crates/signxline-core/tests/from_template.rs`, `crates/signxline-api/tests/templates.rs`

**Interfaces — Produces:**
- the function takes the request and the templates read, and returns a plain `envelopeDefinition` or an error
- `templateId` with `templateRoles`; `compositeTemplates`; rules of §5.1 (an unfilled role left out, audit event naming the roles left out, error when required), §5.2 (an item without label and place ignored and logged; a label that matches nothing and has no place is an error), §6; limits of §7 (1000 composite templates, 100 different stored templates)
- the envelope gets copies: it never depends on a template afterwards

- [x] **Step 1: Failing tests.** Each row of the §5.1 table; each rule of §5.2 and §6; the limits of §7; the created envelope can be sent and signed.
- [x] **Step 2:** FAIL; then implement; PASS. Commit: `feat(core): an envelope made from templates`.

### Task 6: Docs and checks

**Files:**
- Modify: `docs/compat/decisions.md` (D-0210 to D-0219 with sources), `docs/compat/matrix.md` (Implemented / Partly / Not offered rows), `CHANGELOG.md` ("Added", "Upgrade")
- Test: `crates/signxline-api/tests/` (decisions and matrix checks if they exist)

- [x] **Step 1:** Write the decisions entries and the matrix rows from the spec's §9 table; the changelog entries.
- [x] **Step 2:** Run the gate on GitHub: push the branch, report the run's address; `make lint`, `make api-check`, `make test-pg`, `make test-convert` where conversion changed.
- [ ] **Step 3:** Run the review rounds of the `requesting-code-review` skill; fix findings; commit.
- [ ] **Step 4:** Ask the user before opening the pull request (`Closes #11`).
