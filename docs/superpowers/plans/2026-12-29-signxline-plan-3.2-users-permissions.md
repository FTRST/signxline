# Plan 3.2 — Users and permissions Implementation Plan

> **For agentic workers:** implement this plan task by task, as
> CONTRIBUTING §4 describes. Steps use checkbox (`- [ ]`) syntax.

**Goal:** An admin manages users, groups and permission profiles through the documented
operations, a colleague can act for another, and every path of the server enforces the
rights that follow.

**Architecture:** `signxline-core/src/rights.rs` turns profiles into a set of rights.
The store keeps profiles, groups and membership states, and has one lock for each account
that orders changes of rights and writes. `signxline-api/src/access.rs` holds the table of
the least right of each operation. The REST guard and the console's guard both use it.

**Spec:** [`2026-12-29-signxline-plan-3.2-users-permissions-design.md`](../specs/2026-12-29-signxline-plan-3.2-users-permissions-design.md)
("the spec"). Where the two differ, the spec wins and the plan is corrected.

## Global Constraints

- The lock order is account rights, bulk copy, envelope, the rest as today (spec §4.4). A
  shared rights lock never becomes an exclusive one.
- Rights are read under the lock in the transaction that commits. What the guard read
  before is only good for refusing early.
- Only queries with "any status" in their name return members who aren't `Active`.
- An ID of another account answers like one that doesn't exist.
- No token, code, password or address of another account reaches a log, an error, an audit
  entry or an answer.
- Hashing runs outside transactions. Times come from the `Clock`.
- New `Tx` methods are listed in `crates/signxline-api/tests/common/mod.rs`, new
  `ApiError` variants in `crates/signxline-api/tests/http.rs`.
- No new dependency. No test depends on speed. Tests that touch the store run on both
  databases (`on_both_databases!`).
- Each task is test first, ends with its own tests and `make lint`, then one signed-off
  commit with "Part of #18."

## Delivery

One pull request, `Closes #18`, one commit or more per task. The migration takes its number
at the merge. Rights uses 0028 after templates at 0027.

## Review Focus

- Is there a write that a person starts and that takes no `Held`? (Tasks 2, 3)
- Can two transactions wait for each other? (Tasks 2, 3)
- Can an agent do more than the permission says? (Task 8)
- Can an admin learn who has a user on this server? (Tasks 5, 7)
- Can an account be left without an admin? (Tasks 4–6)

---

### Task 1: Migration, store and command line

**Files:** create `crates/signxline-store/migrations/{sqlite,postgres}/0028_rights.sql`,
`crates/signxline-core/src/rights.rs`, `crates/signxline-store/src/rights.rs` (types and
the trait `RightsTx`); modify both drivers, `storetest`, `apps/signxline/src/{admin,cli,seed}.rs`,
every user of `Role`.

**Interfaces:**

- `enum Right { Send, Bulk, Api, Upload, ActForOthers, Admin }`, `struct Rights` (a set of
  them) with `has`, `union`; `Rights::of(settings: &ProfileSettings) -> Rights`.
- `struct ProfileSettings`: the seven enforced settings as fields, the kept ones in a map.
  `ProfileSettings::builtin(Builtin)`, `enum Builtin { Admin, Sender, Viewer }`.
- `enum MemberStatus { Invited, Active, Closed }`; `Membership` has `status` and `profile`
  and no `role`.
- `Tx::create_account_rights(account)`: the three profiles, two groups and the lock row; it
  is part of `upsert_account` for a new account.
- `memberships_for_user`, `named_memberships`: active ones only.
  `memberships_any_status(account | user)`: all.

**Tests:** `upgrade_keeps_rights` (0026 with both roles in two accounts and 0027 with a template),
`a_new_account_has_profiles_and_groups`, `builtin_rights` (the matrix of spec §4.1),
`seed_again_changes_no_member` (closed, own profile, changed default), and the hosted
signing SQL with a closed host. All existing tests pass with no change of what they expect.

- [x] Tests, code, commit

### Task 2: The lock and the check on every operation

**Files:** create `crates/signxline-api/src/access.rs`; modify `guard.rs`, `write.rs`,
`envelopes.rs`, `bulk.rs`, `views.rs`, `account_settings.rs`, `account_fields.rs`,
`password_rules.rs`, `connect.rs`, `disclosure.rs`, `console/{policy,session,permissions,upload,actions,edit,visit}.rs`,
both drivers, `apps/console/src` where a button depends on a right.

**Interfaces:**

- `Tx::share_rights(account) -> RightsLock`, `Tx::change_rights(account) -> RightsLock`
- `Tx::rights_of(&RightsLock, actor: UserId, owner: UserId) -> Option<Held>`; `Held` has
  `actor`, `owner`, `rights`, `scope` and private fields, so that only the store makes one.
- `Viewer { actor, owner, scope: Scope }`, `enum Scope { Own, Account }`
- `access::least(op: Operation) -> Need` for REST and for the console's operations;
  `enum Need { Member, Right(Right) }`

**Tests:** `every_operation_has_a_need`; `rights_matrix` (admin, sender, viewer, closed,
stranger × every operation, with an expected table of its own); `create_body_rights`;
`documents_need_send_and_upload`; `a_right_taken_before_the_commit` on each write path of spec §4.4,
with a held transaction; `two_changes_of_rights` (no deadlock); a viewer's console has no
buttons to send.

- [x] Tests, code, commit

### Task 3: Jobs and routing

**Files:** modify `timers.rs`, `write.rs`, `workflow.rs`, `bulk/worker.rs`, both drivers'
`workflow.rs` and `bulk.rs`.

**Interfaces:** `lock_due` and the bulk claims take a `&RightsLock`; the account is read
without a lock before.

**Tests:** `scheduled_send_of_a_closed_user_is_a_draft_again`, `send_lost_before_the_hold_is_released`,
`routing_goes_on_after_the_sender_left` (conditional, delayed, a later hold that an admin
releases), `a_bulk_copy_without_the_right_fails_with_its_reason`,
`accepted_copies_go_on_when_the_account_turns_bulk_off`, and the lock order of each job
against `change_rights`.

- [x] Tests, code, commit

### Task 4: Permission profiles

**Files:** modify `api/operations.yaml`, `routes.rs`, `names.rs`; `make api`; create
`crates/signxline-api/src/profiles.rs`, `tests/profiles.rs`.

The operations of tasks 5 to 8 join the contract with their own task.

**Interfaces:** `profiles::parse(settings, base: &ProfileSettings) -> Result<ProfileSettings, ApiError>`;
a table of class, kind and published values for each setting, from which GET, PUT and the
compatibility page's list come.

**Tests:** `the_published_example_works` (all 25 settings, `0` for a boolean),
`every_setting_has_a_class` (against the contract), `builtin_profiles_stay`,
`admin_contradiction_is_refused`, `a_profile_in_use_stays` with and without `move_users_to`,
`a_group_gets_no_admin_profile` on the three ways, `the_last_admin_keeps_it`,
`a_change_counts_at_once`.

- [x] Tests, code, commit

### Task 5: Users

**Files:** create `crates/signxline-api/src/users.rs`, `tests/users.rs`; modify the
contract as above.

GET (list with the published filters, one user), PUT and DELETE. POST comes with task 7.

**Tests:** `list_filters_and_pages`, `a_member_sees_little_of_others`, `closing_ends_access`
(REST, console visit, authorization) `and_opening_again_revives_no_visit`,
`other_accounts_stay_open`, `the_name_of_someone_elsewhere`, `each_entry_alone`,
`two_admins_close_each_other`, `ids_of_another_account`.

- [x] Tests, code, commit

### Task 6: Groups

**Files:** create `crates/signxline-api/src/groups.rs`, `tests/groups.rs`; modify the
contract as above.

**Tests:** `system_groups_are_derived_and_fixed`, `rights_add_up`,
`deleting_a_group_takes_its_rights`, `members_each_alone` with both published codes,
`limits_by_count`.

- [x] Tests, code, commit

### Task 7: Invitations

**Files:** create `crates/signxline-api/src/invitations.rs`, `crates/signxline-oauth/src/activate.rs`;
modify `users.rs`, the worker's mail handlers, `signxline-mail` templates,
`apps/signxline/src/cli.rs` (`user activate`), the contract as above.

**Interfaces:** `Tx::insert_invitation`, `Tx::use_invitation(token_hash, now)`,
`Tx::resolve_user(account, given: UserId) -> Option<UserId>` (a member, or the ID of an
accepted invitation).

**Tests:** `known_and_new_addresses_look_the_same` (answers, list, errors, mails),
`the_link_works_once`, `expired`, `replaced`, `five_wrong_codes`,
`passwords_follow_this_account_and_active_ones`, `someone_with_a_password_signs_in`,
`a_disabled_user`, `the_old_id_still_works`, `no_secret_in_the_logs`, `works_without_mail`,
the page in a browser test with axe.

- [x] Tests, code, commit

### Task 8: Acting for others

**Files:** create `crates/signxline-api/src/authorizations.rs`, `tests/authorizations.rs`;
modify `guard.rs`, `folders.rs`, `write.rs`, `audit.rs`, `crates/signxline-certificate`,
the contract as above.

**Interfaces:** `access::for_others(op) -> bool`; `Held::permission: Option<Permission>`,
`enum Permission { Manage, Edit, Send }`.

**Tests:** `the_published_table` (each action × permission), `a_move_that_voids_or_deletes`,
`the_agent_needs_the_right_too`, `an_admin_as_agent_sees_only_the_principals`,
`other_operations_refuse_the_header`, `an_unknown_principal_looks_the_same`,
`it_ends_before_the_commit`, `history_and_certificate_name_both`, `sign_is_refused`,
`a_hundred_agents`.

- [x] Tests, code, commit

### Task 9: Client scenarios

**Files:** modify `tests/conformance/lib/scenarios.mjs`, the drivers, the fixture,
`docs/compat/matrix.md`.

Scenarios 24 to 27 and 43 in every language whose repository has them. The part of 43 that
opens the web app isn't run, and the results say so.

- [x] Scenarios, drivers, unit tests, commit

### Task 10: Documents and the last review

**Files:** `docs/compat/decisions.md` (D-0320 to D-0328), the compatibility page with the
kept settings by name, the operator's guide (upgrade stop, `user activate`, roles),
`CHANGELOG.md`, `README.md`.

- [x] Documents, commit
- [x] Review of the whole branch by someone who didn't build it, then one round of fixes
- [x] Follow-up tickets: shares of single envelopes, `Sign`, users in the console
