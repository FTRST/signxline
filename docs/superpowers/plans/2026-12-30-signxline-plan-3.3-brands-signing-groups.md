# Plan 3.3 — Brands and signing groups Implementation Plan

> **For agentic workers:** implement this plan task by task, as
> CONTRIBUTING §4 describes. Steps use checkbox (`- [ ]`) syntax.

**Goal:** An organisation's own look on mails and the signing page, and envelopes to a team
of which any one member signs.

**Architecture:** Brands are rows of the account that an envelope or template refers to; the
mail job and the signing page read the look when they need it. A signing group is a list of
people. A recipient refers to a group, and a **hold** (member and number) says who of them
works on it now. The store decides in each transaction whether a session counts.

**Spec:** [`2026-12-30-signxline-plan-3.3-brands-signing-groups-design.md`](../specs/2026-12-30-signxline-plan-3.3-brands-signing-groups-design.md)
("the spec"). Where the two differ, the spec wins and the plan is corrected.

## Global Constraints

- The lock order is account rights, bulk copy, envelope, recipient, member, the rest
  (spec §5). Changing a group never writes to or locks an envelope or recipient.
- Every read and write of a group member's session checks in its own transaction that the
  session counts (spec §4.3). A check in an earlier transaction is only good for refusing
  early.
- Taking or ending a hold changes neither `auth_version` nor `link_version`.
- `recipient.name` and `recipient.email` stay the sender's. What is shown or printed comes
  from `RecipientRow::person()`.
- For a recipient who is a person nothing changes: all existing tests pass with no change of
  what they expect, except those that expect `brandId` to be ignored and `signingGroupId` to
  be refused.
- An ID of another account answers like one that doesn't exist.
- No address, name or token of a member reaches a log or an error. No member is told who
  else holds the envelope.
- Times come from the `Clock`. No test depends on speed. No new dependency.
- New `Tx` methods are listed in `crates/signxline-api/tests/common/mod.rs`, new
  `ApiError` variants in `crates/signxline-api/tests/http.rs`, new operations in
  `api/operations.yaml`, then `make api`. Each new operation has a row in `access.rs`.
- Tests that touch the store run on both databases (`on_both_databases!`).
- Each task is test first, ends with its own tests and `make lint`, then one signed-off
  commit with "Part of #19."

## Delivery

One pull request, `Closes #19`, one commit or more per task. The migration takes its number
at the merge; `0030_brands_groups.sql` until Plan 2.4 (#124) takes 0030. It is one file that
tasks 1, 3, 5, 7 and 8 add to.

## Review Focus

- Can two members act on one recipient, or one find the other's work? (Task 7)
- Can a removed member still finish, read or download? (Tasks 7, 8)
- Can two transactions wait for each other? (Tasks 5, 7, 8)
- Which code still reads `name` or `email` of a group recipient directly? (Tasks 6, 9)
- Can a brand run script, load something from elsewhere, or make text unreadable? (Tasks 2, 4)

---

### Task 1: Brands

**Files:** create `crates/signxline-store/migrations/{sqlite,postgres}/0030_brands_groups.sql`,
`crates/signxline-store/src/brands.rs` (types and the trait `BrandTx`),
`crates/signxline-api/src/brands.rs`, `crates/signxline-api/tests/brands.rs`; modify both
drivers, `storetest`, `account_settings.rs`, `access.rs`, `routes.rs`, the contract.

**Interfaces:**

- `BrandId(Uuid)`; `struct Brand { id, name, company, overrides_company, colors: Colors,
  landing_pages: BTreeMap<LandingPage, Url>, links: Links, default_language, languages, logos:
  [Option<Logo>; 3], created_at, modified_at }`.
- `enum LandingPage { Completed, ViewedExit, FinishLater, Decline, Timeout,
  AuthenticationFailure }` with `from_name` that ignores case and spaces.
- `BrandTx`: `brands(account)`, `brand(account, id)`, `save_brand(&lock, &Brand)`,
  `delete_brand(&lock, id)`, `brand_defaults(account) -> { signing, sending }`,
  `set_brand_default(&lock, kind, Option<BrandId>)`.

**Tests:** `the_published_create_works` (name and language only), `lists_and_defaults`,
`two_admins_change_the_default`, `put_changes_what_it_sends`, `lists_are_replaced_whole`,
`names_and_limits`, `bad_colours_and_addresses` (`javascript:`, `http:`, `data:`),
`resource_files_are_refused_by_name`, `a_sender_reads_only`, `settings_off_refuse_writes`,
`ids_of_another_account`.

- [ ] Tests, code, commit

### Task 2: Logos

**Files:** create `crates/signxline-core/src/logo.rs`; modify `brands.rs` (API and store), the
blob clean-up in `jobs.rs`.

**Interfaces:** `logo::inspect(&[u8]) -> Result<LogoFacts { kind: Png | Jpeg | Gif, width,
height }, LogoError>`. It reads headers only and never allocates by what a header claims.

Limits: 307,200 bytes, 4,000 pixels a side. Add the logo columns to the query of blobs in
use before anything stores one.

**Tests:** `each_format`, `cut_off_at_every_byte` (no panic), `svg_and_html_are_refused`,
`the_content_type_does_not_decide`, `too_large`, `served_with_nosniff`,
`the_sweep_keeps_a_logo`, `a_replaced_logo_goes`.

- [ ] Tests, code, commit

### Task 3: The brand of an envelope

**Files:** modify `fields.rs`, `envelopes.rs`, `write.rs`, `from_templates.rs`, `templates.rs`,
`bulk/worker.rs`, `disclosure.rs`, `crates/signxline-core/src/from_template.rs`, both drivers.

**Interfaces:** `EnvelopeRow` gets `brand: Option<BrandId>` and `brand_locked: bool`.
`choose_brand(asked, &[TemplateBrand], account_default) -> Result<Option<BrandId>, ApiError>`
is a pure function with the rules of spec §3.3. `disclosure::effective(tx, account, brand) ->
Shown { language, company, text, hash }` is the only maker of what the signer sees and accepts.

**Tests:** `choose_brand` as a table with every rule and lock; `examples_29_and_30`;
`a_template_brings_its_brand`, `an_unknown_brand_is_named`, `a_draft_changes_its_brand`,
`a_deleted_brand_leaves_none`, `bulk_copies_keep_it`, `use_brand_names_the_company`,
`the_old_hash_stays_without_a_brand`, `a_changed_disclosure_is_shown_again`.

- [ ] Tests, code, commit

### Task 4: The look

**Files:** create `crates/signxline-core/src/look.rs`, `apps/signing-ui/src/brand.ts`; modify
`signxline-mail` (`templates.rs`, `message.rs`), `deliver.rs`, `session.rs`, `state.rs`,
`routes.rs`, `Shell.vue`, `Ended.vue`, `style.css`.

**Interfaces:**

- `Look { company, header: Pair, button: Pair, logo }`; `Pair::readable()` gives black or white
  text below a contrast of 4.5.
- `Message` gets `logo: Option<InlineImage>`, sent as `multipart/related` with a content ID.
- `State` gets `brand: Option<PageBrand { name, header, button, logo: bool, links }>` and
  `timeout_page: Option<Url>`. The logo comes from `/signing/api/sessions/{id}/logo`.
- `Visit::redirect(event)`: the view's way back, else the brand's landing page; none for hosts
  and guests.

Colours reach the page as CSS properties set by script on the root element, so the
`Content-Security-Policy` stays as it is.

**Tests:** `contrast` (table with the limit's two sides), `a_name_with_markup` in mail and page,
`a_mail_without_a_brand_is_unchanged` (byte for byte), `the_logo_travels_in_the_mail`,
`return_url_wins`, `each_landing_page`, `a_timeout_is_not_followed`,
`before_the_code_only_the_look`; browser tests at 390 and 1280 pixels, light and dark, axe.

- [ ] Tests, code, commit

### Task 5: Groups

**Files:** create `crates/signxline-store/src/signing_groups.rs` (trait `SigningGroupTx`),
`crates/signxline-api/src/signing_groups.rs`, `crates/signxline-api/tests/signing_groups.rs`;
modify the migration, drivers, settings, contract as above.

**Interfaces:** `SigningGroupId(i64)`, `MemberId(Uuid)`; `struct SigningGroup { id, name,
email, created…, modified…, members: Vec<Member { id, name, email }> }`. `SigningGroupTx`:
`signing_groups(account, with_members)`, `signing_group(account, id)`,
`save_signing_group(&lock, …)`, `delete_signing_group(&lock, id)`, `waiting_for(account, id) ->
bool` (read without a lock), `member(id) -> Option<Member>` (`FOR SHARE`).

The result of each entry has the form of `groups.rs`.

**Tests:** `create_read_change_delete`, `each_entry_alone`, `limits_by_count` (51st group, 51st
member), `an_address_once`, `a_new_address_is_a_new_member`, `admins_write_all_read`,
`other_types_are_empty`, `a_group_in_use_stays`, `ids_of_another_account`.

- [ ] Tests, code, commit

### Task 6: A group as recipient

**Files:** modify `fields.rs`, `recipients.rs`, `write.rs`, `envelopes.rs`, `from_templates.rs`,
`workflow.rs`, `workflow/conditions.rs`, `console/review.rs`, `views.rs`, `bulk.rs`, `same.rs`,
`crates/signxline-core/src/{from_template,mail}.rs`, `store/signing.rs` (the rule for versions),
both drivers.

**Interfaces:** `RecipientRow` gets `group: Option<GroupPlace { id, name, hold: u32, holder:
Option<Person>, members: Option<Vec<Person>> }>`; `RecipientRow::person(&self) -> Person<'_>` by the
table of spec §4.5; `RecipientRow::is_filled()` (a name and an address, or a group), used wherever
the two are asked for today.

**Tests:** every refusal of spec §4.2 with its code and field; `a_group_fills_a_role`;
`name_defaults_to_the_groups`; `two_groups_of_one_name_differ`; `switching_ends_links_and_work`;
`no_switch_after_the_end`; `an_empty_group_cant_be_sent`; `a_planned_send_becomes_a_draft`;
`copies_and_certified`; workflow steps with a group; the console's review.

- [ ] Tests, code, commit

### Task 7: The hold

**Files:** modify the migration, `store/signing.rs`, both `signing.rs` drivers, `storetest`,
`entry.rs`, `write.rs`, `crates/signxline-signing/src/{open,session,content,finish,adoption,state}.rs`;
create `apps/signing-ui/src/screens/Held.vue`.

**Interfaces:**

- `SigningLinkRow` and `SigningSessionRow` get `member: Option<MemberId>`; sessions also `hold:
  Option<u32>`; `SessionGrant` carries both.
- `SigningTx::enter_hold(&grant, idle, now) -> Hold`, `enum Hold { Mine { number, taken_over: bool },
  Busy, Over }`. The only writer of `recipient.hold` and the holder. On a take-over it deletes the
  former's values, adoptions and disclosure in the same call.
- `hold_session` refuses a session of a group recipient that doesn't count, so all its
  callers are covered; `session_for_redirect` and the code calls say in their names or
  comments that they don't check it.
- `Step::Held` ("someone of your group is working on it") with a button that tries again.

**Tests (store):** the table of spec §4.3 row by row; `one_member_two_tabs`;
`leaving_one_tab_keeps_the_hold`; `an_idle_hold_lapses`; `read_only_holds_nothing`;
`a_change_by_the_sender_ends_it`; `nothing_of_the_former_is_left`.
**Tests (signing):** `a_wrong_code_holds_nothing`; `the_code_ends_after_someone_got_in`;
`the_code_ends_after_a_removal`; `a_prepared_request_after_a_take_over` for each writing
route; `removed_while_open`; `removal_against_finish` on PostgreSQL in both orders with
barriers; `the_others_learn_no_name`. Browser test of the screen with axe.

- [ ] Tests, code, commit

### Task 8: Mails and downloads

**Files:** modify the migration, `write.rs`, `notices.rs`, `complete.rs`, `download.rs`, `mails.rs`,
`crates/signxline-signing/src/{deliver,download,finish}.rs`, `store/completion.rs`, both drivers.

**Interfaces:** `MailTarget::Member(RecipientIdGuid, MemberId)`; `DownloadTarget::Member { guid,
version, member }`; `Tx::invited_recipients` returns pairs of GUID and member;
`mail_targets(&RecipientRow, &[Member], MailKind) -> Vec<MailTarget>` by the table of spec §4.4.

**Tests:** `mail_targets` as a table; `all_members_at_once`; `each_link_is_its_members`;
`a_reminder_once_for_each_member` (also when the job runs twice);
`one_members_mail_drops_no_other`; `removed_before_delivery`; `a_new_member_by_resend`;
`completion_for_present_members`; `a_cookie_from_before_the_removal`;
`a_copy_group_downloads`; `declined_and_void`.

- [ ] Tests, code, commit

### Task 9: Records

**Files:** modify `audit.rs`, `entry.rs`, `mails.rs`, `complete.rs`, `recipients.rs`, `connect.rs`,
`content.rs`, `crates/signxline-certificate/src/{model,wording}.rs`, `crates/signxline-connect/src/payload.rs`.

**Interfaces:** `Writer::recipient` takes the acting `Person` from the link or session, not the
row. Trail actions `hold_taken`, `hold_released`, `hold_lapsed`. `cert::Recipient` gets
`group: Option<String>`.

First list every use of a recipient's `name` and `email` with `rg` and write in the commit
message which became `person()` and which stay the sender's.

**Tests:** `the_trail_names_who_came`, `the_certificate_names_signer_and_group`,
`fields_print_the_signer`, `a_finished_envelope_keeps_the_group` (renamed, emptied, deleted),
`answers_before_during_after` (the table of spec §4.5), `connect_says_the_same`, a certificate
without a group stays byte for byte.

- [ ] Tests, code, commit

### Task 10: Client scenarios

**Files:** modify `tests/conformance/lib/scenarios.mjs`, the drivers, the fixture,
`docs/compat/matrix.md`.

Scenarios 28, 29 and 30 in every language whose repository has them, and one of our own
through the Node SDK: create a group, send to it, one member signs, the other is refused.

- [ ] Scenarios, drivers, unit tests, commit

### Task 11: Documents and the last review

**Files:** `docs/compat/decisions.md` (D-0330 to D-0339, and the older entries that say
`brandId` is ignored and `signingGroupId` refused), the matrix, the operator's guide (upgrade
stop), `CHANGELOG.md`, `README.md`.

- [ ] Documents, commit
- [ ] Review of the whole branch by someone who didn't build it, then one round of fixes
- [ ] Follow-up tickets of spec §9
