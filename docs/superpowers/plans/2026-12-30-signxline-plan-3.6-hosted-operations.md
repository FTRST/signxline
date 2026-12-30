# Hosted operations Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Sign-up without the operator, limits and suspension for each account, a master key kept by a KMS, and the use of each account in metrics.

**Architecture:** The store gets usage, quotas and suspensions with one check that the send, the user and the file paths call inside their transaction. Sign-up reuses the tokens and pages of invitations. The KMS is asked once, before `KeyRing` is made, so nothing behind it changes.

**Tech Stack:** what is here: axum, sqlx, `reqwest`, `object_store` (signs the AWS request), the OAuth pages, `metrics`.

**Spec:** [design](../specs/2026-12-30-signxline-plan-3.6-hosted-operations-design.md)

## Global Constraints

- Without the new configuration sections no answer and no page changes.
- No limit or `sending` suspension ever stops a signer, routing, sealing or a download.
- No new dependency. One pull request, `Closes #22`. Decisions D-0360 to D-0366. The migration takes its number at merge time; work with 0033 on top of Plan 3.4.
- Both databases, the same tests. No test depends on speed.
- Error messages and logs never have tokens, keys, addresses or a KMS's answer.
- New codes: `USER_LIMIT_EXCEEDED`, `STORAGE_LIMIT_EXCEEDED`, `ACCOUNT_SUSPENDED`.

## Review Focus

- The last envelope of a month and two sends at the same moment: exactly one leaves.
- An account goes over its limit while a signer is halfway: the signer finishes.
- A scheduled envelope over the limit: a draft again with a reason, not tried forever.
- Someone signs up with an address that has a user: no difference on the page.
- The KMS is away at start: a clear error and a non-zero exit, no half-started server.

### Task 1: Store

**Files:** migrations `0033_hosted.sql`, `crates/signxline-store/src/hosted.rs`, both drivers, `storetest`

**Produces:** `trait HostedTx`: `account_limits`, `set_quota`, `reserve_send(envelope, recipients, limits, now)` (locks the month,
tells which limit is over or counts, once for each envelope), `usage`, `stored_bytes`, `suspension`, `set_suspension`,
and the sign-up and day rows

- [ ] Tests for each method, backfill, two sends at once on PostgreSQL, isolation; then the code

### Task 2: Quotas and suspension in the API

**Files:** `crates/signxline-api/src/` (`limits.rs` new; `write`, `envelopes`, `bulk`, `timers`, `users`, `invitations`, `documents`, `brands`, `console/upload`, `account`, `guard`, `entry`), `crates/signxline-signing/src/{routes,deliver}.rs`, `crates/signxline-connect/src/deliver.rs`, `crates/signxline-oauth/src/activate.rs` and `oidc/callback.rs`, `apps/signxline/src/{config,cli,admin,worker}.rs`

- [ ] One test for each row of spec §4, then `reserve_send` before the effects of the first dispatch, in every path of it
- [ ] One test for each row of spec §5 and each kind of delivery and signing request, then the checks where the spec puts them
- [ ] The API call counter after `AccountGuard`, with the headers
- [ ] `account quota`, `account suspend`, `account resume`; `accountInformation`
- [ ] "Report abuse" in mails and on the signing page

### Task 3: Sign-up

**Files:** `crates/signxline-oauth/src/signup.rs` and the pages beside `activate.rs`, `oidc/callback.rs`, `signxline-mail`, configuration, clean-up job

- [ ] The tests of spec §9, then the form, both mails, the token and the one transaction
- [ ] Browser test with axe

### Task 4: KMS

**Files:** `apps/signxline/src/kms.rs`, `bootstrap.rs`, `config.rs`, `cli.rs`, `docs/kms.md`

- [ ] Read OpenBao's and Vault's pages on `associated_data` when decrypting; settle D-0364
- [ ] The test server with both protocols, then `vault` and `aws`, then the three commands
- [ ] OpenBao in a container in the PostgreSQL workflow

### Task 5: Metrics, documents, close

- [ ] `/metrics/accounts`, `account usage`
- [ ] `docs/hosting.md`, `README.md`, `CHANGELOG.md` with the upgrade note, `docs/compat`, decisions
- [ ] A review by another account over the whole branch, one round of fixes
- [ ] The full run of all examples with the new version, table published
