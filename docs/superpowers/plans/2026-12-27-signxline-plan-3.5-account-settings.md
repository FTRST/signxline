# Plan 3.5 — Account settings Implementation Plan

> **For agentic workers:** implement this plan task by task, as
> CONTRIBUTING §4 describes. Steps use checkbox (`- [x]`) syntax.

**Goal:** An account admin reads and changes the account's settings, password
rules, tab settings and custom fields through the documented operations, and
every value that the API shows is true.

**Architecture:** `signxline-api/src/account_settings.rs` holds one table of
properties. GET, PUT, the checks and the record all come from it. The store keeps
what an admin has set in `account.settings` and writes each change to
`account_change`. Later tasks add a function with a name for each thing they read.

**Spec:** [`2026-12-27-signxline-plan-3.5-account-settings-design.md`](../specs/2026-12-27-signxline-plan-3.5-account-settings-design.md)
("the spec"). Where the two differ, the spec wins and the plan is corrected.

**How this was written:** with Claude Opus 5.6, from the spec and the code on
`main` at `db89909`.

## Global Constraints

- One transaction per write, with its record. Slow work (hashing, documents) runs
  outside transactions. Times come from the `Clock`.
- An operation reads the settings in the transaction that uses them, never from
  `Caller::account`.
- No property is `Class::Enforced` before its effect exists. A task that builds an
  effect changes the class in the same commit.
- Stored settings that don't parse are a `500`. They never become the defaults.
- No password, access code or request value reaches a log or an error message.
- New `Tx` methods are listed in `crates/signxline-api/tests/common/mod.rs`, new
  `ApiError` variants in `crates/signxline-api/tests/http.rs`.
- No new dependency. No test depends on speed. Tests that touch the store run on
  both databases (`on_both_databases!`).
- Each task is test first, ends with its own tests and `make lint`, then one
  signed-off commit with "Part of #21."

## Delivery

One pull request, `Closes #21`, one commit or more per task. The migration takes its
number at the merge; on this branch it is 0019.

## Review Focus

- Can the API show a value that isn't true? (Tasks 1, 3–8)
- Can a change be lost between two writers, or go unrecorded? (Tasks 2, 3)
- Can a change stop an envelope that is out? (Tasks 4–7)

---

### Task 1: Contract, routes, classes and GET

**Files:** modify `api/operations.yaml`, `crates/signxline-api/src/{lib,routes,names}.rs`;
regenerate `api/esignature.yaml` and `crates/signxline-api/src/contract_names.rs`
(`make api`); create `crates/signxline-api/src/account_settings.rs`,
`crates/signxline-api/tests/account_settings.rs`.

**Interfaces:**

- `Property { path: &'static str, kind: Kind, class: Class, value: Origin }`: `path` is
  the full path below `/settings`, such as `tabAccountSettings.textTabsEnabled`.
- `enum Kind { Flag, Number { min: u32, max: u32 }, Word(&'static [&'static str]), Text }`
- `enum Class { Enforced, Fixed }`. A property of the contract without a row is not
  offered.
- `Current::read(tx: &mut dyn Tx, state: &ApiState, account: AccountId) -> Result<Current, ApiError>`
- `Current::answer(&self, admin: bool) -> Map<String, Value>`
- `get_settings`, `get_tab_settings`: axum handlers.
- `GET` and `PUT /settings/password_rules` and the four custom field operations answer
  `NOT_IMPLEMENTED_IN_THIS_RELEASE` (`routes.rs::unsupported`) until tasks 8 and 9: six
  characters aren't enforced yet, so showing `basic` would be false.

**Tests** (`tests/account_settings.rs`):

- [x] `defaults_are_todays`: GET of a fresh account has exactly the properties and
  values of spec §3.2, §3.3 and §6.
  Each has its `…Metadata` where the contract has one, with `options` for a list of
  words. `/settings/tabs` equals `tabAccountSettings`.
- [x] `members_read`: every `…Metadata` says `read_only`; the member of another account
  gets `USER_AUTHENTICATION_FAILED`.
- [x] `facts_of_the_server_show`: `api.default_expiry_days`, `session_idle` and an operator's
  date format.
- [x] `later_operations_are_refused`: the six named above.
- [x] Unit test `every_row_is_in_the_contract`: each path exists in `contract_names.rs`,
  no path twice.
- [x] `routes_match_contract` and `each_body_is_read_as_the_contracts_type` cover the ten
  operations.

### Task 2: Migration, store methods, `account_change`

**Files:** create `migrations/{sqlite,postgres}/0019_account_settings.sql`,
`src/account_settings.rs`, `src/{sqlite,postgres}/account_settings.rs`,
`src/storetest/account_settings.rs` in `crates/signxline-store`; modify its `src/lib.rs`,
`src/{sqlite,postgres}/mod.rs`, `src/storetest/mod.rs`, `tests/{sqlite,postgres}.rs`, and
`crates/signxline-api/tests/common/mod.rs`.

**Interfaces** (trait `AccountSettingsTx`, a part of `Tx`):

- `lock_account_settings(&mut self, account: AccountId) -> Result<Value, StoreError>`:
  locks the row (`FOR NO KEY UPDATE`), `NotFound` without one.
- `set_account_settings(&mut self, account: AccountId, settings: &Value) -> Result<(), StoreError>`
- `append_account_change(&mut self, change: &AccountChange) -> Result<u64, StoreError>`: takes
  the lock itself, returns `seq`, from 1.
- `account_changes(&mut self, account: AccountId) -> Result<Vec<(u64, AccountChange)>, StoreError>`
- `AccountChange { account_id: AccountId, at: OffsetDateTime, actor: Option<(UserId, String)>, client_ip: Option<String>, action: String, details: Value }`
- `AccountFieldRow { account_id: AccountId, field_id: u32, kind: String, name: String, value: String, show: bool, required: bool, list_items: Vec<String> }`
- `account_fields(&mut self, account: AccountId) -> Result<Vec<AccountFieldRow>, StoreError>`: by ID.
- `insert_account_field(&mut self, field: &AccountFieldRow) -> Result<u32, StoreError>`: ignores
  `field.field_id`, returns the new one; `Conflict` for a name that is taken.
- `update_account_field(&mut self, field: &AccountFieldRow) -> Result<bool, StoreError>`
- `delete_account_field(&mut self, account: AccountId, field_id: u32) -> Result<bool, StoreError>`
- `upsert_account` keeps the stored `settings` of an account that exists.

**Tests** (`storetest/account_settings.rs`, on both drivers):

- [x] `account_rename_keeps_settings`: an upsert from an old copy changes only the name.
- [x] `account_settings_are_locked`: two transactions that each add a key under the
  lock leave both keys.
- [x] `account_changes_in_order`: `seq` per account, with and without a user, all columns.
- [x] `account_field_ids_not_reused`: IDs start at 1,000,000,000, count per account, and a
  deleted one never returns.
- [x] `account_fields_scoped_to_account`: list, change and delete touch one account; names
  are unique in it.
- [x] `tests/sqlite.rs` and `tests/postgres.rs`, `account_change_is_append_only`: update,
  delete, and replace (SQLite) or truncate (PostgreSQL) are refused.

### Task 3: PUT: merge, checks, lock, record

**Files:** modify `crates/signxline-api/src/{account_settings,account,routes}.rs`,
`crates/signxline-api/tests/account_settings.rs`, `apps/signxline/src/{cli,seed}.rs`,
`apps/signxline/tests/{isolation,seed}.rs`.

**Interfaces:**

- `put_settings` (200, empty body), `put_tab_settings` (200, `tabAccountSettings`).
- `Current::changes(&self, body: &Map<String, Value>) -> Result<Vec<Change>, ApiError>`:
  walks the body in the contract's order; the first property that can't be taken is the error.
- `Current::apply(&mut self, Vec<Change>) -> Map<String, Value>` returns the old and new values
  for the record. Task 4 adds the check of rules between properties after it.
- `pub async fn set_dates(tx: &mut dyn Tx, account: AccountId, change: impl FnOnce(&mut DateSettings) + Send, at: OffsetDateTime) -> anyhow::Result<bool>`:
  the operator's change of the dates, locked and recorded without a user. Used by
  `signxline account set` and the seed.
- `signDateFormat` becomes `Enforced` here: its column is read by the page and the PDF
  already. It is the one property that shows the whole path before task 4.
- `GET /accounts/{accountId}?include_account_settings=true` adds `accountSettings`.

**Tests:**

- [x] `every_property_has_a_class`: each property of the contract, also in nested objects, is
  enforced, fixed or refused by its name, and a refused one stores nothing.
- [x] `an_echo_changes_nothing`: PUT of a whole GET is 200 without a record, also with the
  operator's `dd/MM/yyyy`; so are `{}`, no body and `null`.
- [x] `fixed_settings_refuse_another_value`: the error names the first one in the contract's
  order; a valid change in the same body isn't stored.
- [x] `wrong_types_and_ranges`: text booleans, digits, paths in errors, the twelve other
  documented date formats against an unknown one.
- [x] `only_admins_write`: 403 before the body is read.
- [x] `changes_are_recorded`: one row with user, address, old and new value; none after a refusal
  or a repeat; a failed commit leaves neither.
- [x] `damaged_settings_are_an_error`: stored text of another shape is `500`, not the default.
- [x] `account_with_settings`: `include_account_settings` in any form.
- [x] Unit test `partial_updates_merge`: with all rows enforced, two changes of different
  properties both stay, and a key this version doesn't know is kept.
- [x] `seed.rs::account_dates`: the date format of the command and of the seed is recorded
  without a user, a repeat isn't.

### Task 4: Notification defaults (done)

**Files:** modify `crates/signxline-api/src/{account_settings,notices,envelopes,bulk}.rs`,
`tests/notification_policy.rs`.

**Interfaces:**

- `rules(tx, state, account) -> Result<Rules, ApiError>` reads the settings in the transaction that
  uses them. `Rules` has a typed field for each setting and one function for each check, so that
  every caller, the console too, asks the same one. A sender's write finds them in `Fresh::rules()`.
- `NotificationDefaults { reminder: Option<(u16, u16)>, lifetime: u16, warning: u16 }`
- `resolve_notification(input: NotificationInput) -> Result<EffectiveNotification, ApiError>`: keeps
  "not sent" apart from "off". `EffectiveNotification::with(self, &NotificationDefaults) -> Self`
  runs in the transaction. The `default` arguments go away.
- `check`: bounds of D-0252 on the merged result. A change of one of the three expiry values
  stores all three, so that a later `api.default_expiry_days` can't contradict them.
- The six rows below `accountNotification` become `Enforced`.

**Tests** (`notification_policy.rs`): `account_defaults_apply` (expiry, warning, reminders; no
`notification` and `useAccountDefaults`), `the_envelopes_own_values_win`,
`own_reminders_with_the_accounts_expiry`, `drafts_follow_the_account`,
`sent_envelopes_keep_theirs`, `an_unset_account_follows_the_operator`.
In `account_settings.rs`: `enforced_settings_change`, `merged_defaults_are_checked`,
`two_admins_at_once`.

### Task 5: Date format, stamping default, access code format (done)

**Files:** modify `crates/signxline-api/src/{account_settings,envelopes,recipients}.rs`,
`crates/signxline-core/src/access_code.rs`, `tests/{envelopes,recipients}.rs`,
`crates/signxline-signing/tests/finish.rs`.

**Interfaces:** `CodeFormat { min: u32, letter: bool, digit: bool, special: bool }` with
`accepts(&self, code: &Secret) -> bool` in the core; `Rules::stamping`;
`Rules::check_access_code(&self, code: &Secret) -> Result<(), ApiError>`,
called before each `hash_access_code`. `check_definition` keeps "not sent" for
`envelopeIdStamping`; the create fills it in its transaction.

**Tests:** `date_format_changes_page_and_pdf` (an envelope that was out before),
`stamping_follows_the_default` (an explicit `false` wins), `access_code_format` (create, add,
change; `[omitted]` passes; bounds; no code in an error or a log), core `code_format_rules`.

### Task 6: Bulk sending and embedded signing (done)

**Files:** modify `crates/signxline-api/src/{account_settings,error,bulk,envelopes,recipients}.rs`,
`tests/{http,bulk_send,views}.rs`.

**Interfaces:** `ApiError::AccountLacksPermissions { setting: &'static str }` (`400`
`ACCOUNT_LACKS_PERMISSIONS`); `Rules::require_bulk(&self)`, `Rules::require_embedded(&self)`, both
`-> Result<(), ApiError>`.

**Tests:** `bulk_switched_off` (test and send refused; lists still change; accepted copies go
out), `embedded_switched_off` (create, add, change, send of an older draft; a view of a sent
envelope works; in-person signing works).

### Task 7: Tab settings (done)

**Files:** modify `crates/signxline-api/src/{account_settings,tabs,prepare,envelopes,recipients}.rs`,
`crates/signxline-core/src/tabs/transform.rs`, `tests/{tabs,prepare}.rs`.

**Interfaces:** `TabSwitches` in the core with `allows(&self, TabType) -> bool`; a field
`switches: TabSwitches` in `EnvelopeTabs` and `PrepareWork`; `map_fields(.., switches: &TabSwitches)` with
`TransformError::SwitchedOff`; `Rules::tabs`, `Rules::require_tabs`, which checks new rows again in their write.

**Tests:** `switched_off_types_cant_be_added` (six switches on create, `POST …/tabs` and
recipients), `held_tabs_stay_usable` (echo, change, send, fill), `a_form_field_of_a_type_that_is_off`.

### Task 8: Password rules (done)

**Files:** create `crates/signxline-core/src/password_rules.rs`,
`crates/signxline-api/src/password_rules.rs`; modify
`crates/signxline-api/src/{account_settings,routes}.rs`, `apps/signxline/src/{admin,seed}.rs`,
`apps/signxline/tests/{cli,seed}.rs`, and the test passwords that are too short.

**Interfaces:** `PasswordRules { min: u32, upper: bool, lower: bool, digit: bool, special: bool, digit_or_special: bool }`,
`PasswordRules::check(&self, &Secret) -> Result<(), BrokenRule>`;
`password_rules(tx: &mut dyn Tx, user: UserId) -> anyhow::Result<Vec<PasswordRules>>`;
`get_password_rules`, `put_password_rules` over a table of their own (`RULES`), as the
type decides the values of the others.

**Tests:** core `the_named_types`, `each_rule`, `characters_outside_ascii`; `account_settings.rs`
`password_rules` (types, `custom`, contradictions, metadata bounds, refused expiry and lockout);
`cli.rs` and `seed.rs`: the strictest account wins, a failed seed writes nothing, a repeated seed
with an old short password passes, that user can still sign in.

### Task 9: Account custom fields (done)

**Files:** create `crates/signxline-api/src/account_fields.rs`, `tests/account_custom_fields.rs`;
modify `src/{routes,envelopes,custom_fields,bulk,write}.rs` and the store's `account_fields`.

**Interfaces:** four handlers named after the operations; `copy_fields(envelope_id, account: &AccountFields, sent: &[NewCustomField]) -> Result<Vec<CustomFieldRow>, ApiError>`;
`require_filled(account: &AccountFields, fields: &[CustomFieldRow]) -> Result<(), ApiError>`,
called beside `require_ordinary_send`. `AccountFields` has the rows and the IDs given out so far.

**Tests:** `limits`, `ids_and_kinds`, `apply_to_templates`, `copied_into_new_envelopes`,
`matched_by_id_then_by_name`, `required_at_each_kind_of_send`, `required_in_a_bulk_send`, `a_field_changes_meanwhile`, `cant_be_emptied_after_the_send`,
`own_numbers_start_at_1`, `deletion_leaves_copies`, `changes_are_recorded`.

### Task 10: SDK checks and documents (done)

**Files:** modify `tests/conformance/` (one check per language), `docs/compat/{decisions,matrix}.md`,
`CHANGELOG.md`, `README.md`.

- [x] Read the settings, send them back, change `signDateFormat`, read it again, in each SDK. The
  report calls it ours.
- [x] D-0350 to D-0356 as spec §11 has them; matrix rows for the ten operations, `locale`, form data,
  custom fields and tabs.
- [x] The changelog says: replace all servers and workers first, then change settings.
- [x] Check the migration number against `main`: 0019, as `main` ends at 0018. Again at the merge.
