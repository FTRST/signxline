# Plan 1.1 — Foundation: design refresh

- **Item:** Plan 1.1, issue [#2](https://github.com/occupysaas/signxline/issues/2),
  track F. Claimed by the maintainer on 2026-12-14, after the earlier claim
  had shown no work for a month.
- **Brief:** [`docs/paths/plan-1.1-foundation.md`](../../paths/plan-1.1-foundation.md)
- **Design it implements:** [SP1 design](2026-11-06-signxline-sp1-core-api-design.md)
  §3, §4 (encryption), §13 (secrets), §14 and §15.1 (store layer), and §1.1
  item 4.
- **Earlier plan, used as a rough draft:**
  [`2026-11-06-signxline-plan-1.1-foundation.md`](../plans/2026-11-06-signxline-plan-1.1-foundation.md).
  Its Task 1 merged in #1.

## 1. Why this document exists

Plan 1.1 was planned on 2026-11-06. Task 1 merged on 2026-11-11, and nothing
followed. Since then the repository has changed under the plan: the parallel
work paths (#29), the PDF library (#30), the desktop app (#31), a new licence
policy (#33) and a security policy (#34). An outside read of the plans (#32)
also found gaps.

24 of the 27 roadmap items wait for Plan 1.1. The aim is to finish it
quickly on a plan that matches the repository as it is now. This document
says what changes from the earlier plan, and why. Everything it doesn't
mention stays as the earlier plan has it. The new plan,
`docs/superpowers/plans/2026-12-14-signxline-plan-1.1-foundation.md`,
is written from the two together and replaces the earlier one.

## 2. Goals, non-goals, anti-goals

**Goals** (unchanged from the brief):

- A runnable `signxline` binary with configuration and a CLI, SQLite and
  PostgreSQL storage behind one shared `storetest` suite, encrypted blob
  storage on disk or S3, a durable job queue and worker runtime, health,
  readiness and metrics endpoints, and a seed command.
- *Done when:* a fresh clone runs `make dev` and `make test`, and both
  storage drivers pass `storetest`.

**Non-goals:**

- Everything the brief lists as out of scope: `keys rotate`,
  `consent grant`, `dev certs`, and any OAuth, envelope or PDF behaviour.
- **The CI migration check.** Its gaps go to
  [#35](https://github.com/occupysaas/signxline/issues/35), an independent
  issue that can be worked on alongside this plan.
- **Backup and restore, and data retention and purging.** No plan owns them
  yet (#32). They need their own issues, not a place in the foundation.
- Columns that later plans own: `account.seal_key_id` (1.6),
  `user.totp_secret` (Sub-project 3). Their plans add them in their own
  migrations.

**Anti-goals** (it would be a failure even if every test passed):

- A server that starts on a database it can't read: with another master
  key, a newer schema, or a migration that was edited after it ran.
- Secrets in logs, `Debug` output, error messages or the repository.
- One pull request of many thousands of lines. #32 measured how slowly
  those get reviewed.

## 3. Approaches considered

| | Approach | Trade-off |
|---|---|---|
| **A (chosen)** | A short design for what changed, plus a new dated plan built from the old one. The old plan stays, marked as replaced. | Two documents to read, but the reviewed original stays visible, and the pattern matches Plans 1.4a and 4.1. |
| B | Edit the old plan in place, with a short design next to it. | Less paperwork, but the reviewed version is only in the git history. |
| C | A full design that restates the SP1 design for 1.1. | Thorough, but mostly copies SP1 §3, §4 and §14. |

The maintainer picked A.

## 4. What changes, and why

### 4.1 Licences follow the new policy (#33)

The earlier plan lists eight licences under "Global Constraints". The rule
now lives in `CLEAN_ROOM.md`, "Third-party licences": everything signxline
includes must be free for personal and commercial use, without limitations,
and its "Approved licences" list is what `deny.toml` enforces. The new plan
points there instead of repeating a list.

What this settles for 1.1:

- `object_store` brings in `webpki-root-certs` under CDLA-Permissive-2.0,
  which #32 (N4) found `deny.toml` would refuse. It is approved now.
- The S3 test server used in CI (§4.4) is a test tool, and the rule covers
  test tools too.

### 4.2 Migrations guard themselves at run time

The store applies only migrations numbered above the highest one a database
has recorded (CONTRIBUTING.md, "Migration numbers"). If a migration that has
already run somewhere is edited or deleted afterwards, nothing notices
today. Databases created before and after the change then have different
schemas under the same version number. #32 (W2) found that the CI check
misses this. #35 fixes the CI side. The server must also refuse, because a
deployment can run a binary that never passed through this repository's CI.

**Design** (replaces `schema_meta(version)` in the earlier Task 3):

- A table `schema_migration(version, name, checksum, applied_at)`, one row
  per applied migration. The schema version is the highest `version`.
- `checksum` is the SHA-256 of the migration file, as hex, after turning
  `\r\n` into `\n`, so a Windows checkout gives the same value. The binary
  computes the checksums of its embedded migrations at build time or at
  start-up; either is fine.
- On every command that opens the store (`migrate`, `serve`, `seed`,
  `account create`, `user create`):
  1. If the database's highest version is above the binary's, fail with
     `SchemaTooNew { db, binary }` (as in the earlier plan).
  2. For every recorded row, the binary must have a migration with that
     version, name and checksum. Otherwise fail with
     `StoreError::MigrationMismatch { version, reason }`, where `reason` says
     whether it is missing, renamed or changed. Nothing is applied.
  3. If the binary has a migration numbered below the database's highest
     version that the database never recorded, fail with
     `MigrationMismatch` and the reason "skipped". This is the case
     CONTRIBUTING.md, "Migration numbers", warns about: a lower number merged
     after a higher one. It is never applied out of order.
  4. `migrate` then applies the versions above the database's highest, in
     order, each in its own transaction together with its row. On
     PostgreSQL it holds an advisory lock for the whole run, so two
     `migrate` runs at once can't both apply the same version.
- **A migration is frozen once it is on `main`.** A mistake in one is fixed
  by a new migration, never by editing the old file. There is no override
  for a changed checksum: an operator who could accept one could also
  accept a schema that no longer matches the code. Within Plan 1.1, PR 3
  therefore adds `0002_jobs.sql` rather than changing `0001`.
- `serve` also refuses when migrations are pending (the database is older
  than the binary) and says `run "signxline migrate" first`, like an
  uninitialised database. Running new code on an old schema is the same
  kind of failure as the reverse.

**Upgrades (maintainer's decision, 2026-12-14).** The checks run when a
command starts, not while a server runs. This fits the usual way of
upgrading: run the new version's `migrate`, then replace the old servers
with new ones. Old servers that are already running keep serving, so they
must cope with the new schema until they are replaced. Only an old server
that restarts after the migration refuses to start. Rules that make this
safe, such as allowing only migrations that add to the schema, are left
until before the first 1.0 release candidate, together with any schema
check while a server runs.

New `storetest` cases: `edited_migration_refused`,
`missing_migration_refused` and `skipped_migration_refused`, plus a CLI test
`serve_refuses_pending_migrations`. `make dev` runs `migrate` before every
`serve`, so a developer never meets the pending-migration refusal. These join the
earlier plan's `migrate_is_idempotent` and `refuses_newer_schema`.

### 4.3 The migration CI check is a separate issue (#35)

The script `scripts/check-migrations.sh` came with the parallel work paths,
not with the foundation, and touches only `scripts/` and a workflow. Fixing
it doesn't need Plan 1.1, and Plan 1.1 doesn't need it fixed first: 1.1
adds the first two migrations, so nothing can collide with them until a
second item adds one. As a separate issue, someone else can do it now. In
#32, @dneidig offered.

### 4.4 S3 runs in CI

The earlier plan tests the S3 backend only through a manual `make test-s3`
against a MinIO container. A backend that CI never runs breaks without
anyone noticing. The new plan adds a CI job, `test-s3`, that starts an
S3-compatible server as a service container and runs the blob tests with
`SIGNXLINE_TEST_S3_ENDPOINT` set. `make test-s3` stays for local use and
uses the same server.

Which server is the builder's call (§6), within these constraints:

- Its licence passes the policy. It runs as a separate container and is
  never linked or shipped, so copyleft licences are acceptable for it.
- Its image is pinned by digest, as the PDF corpus pins its sources.
- It is still distributed as a container image. MinIO stopped publishing
  community images in late 2025, so check before choosing it; SeaweedFS is
  one Apache-2.0 alternative.

### 4.5 The work arrives as several pull requests

> **Not a precedent.** This split was a one-off for Plan 1.1. Later plans
> land as one pull request per roadmap item; see `CONTRIBUTING.md`,
> "Workflow".

#30 and #31 were about 17,700 and 29,800 lines each. #32 measured that
such pull requests wait days for a first review. Plan 1.1 lands in five
pull requests, each reviewable on its own and each leaving `main` green:

| PR | Tasks | Content |
|---|---|---|
| 1 | 2 | Core identifiers and envelope encryption |
| 2 | 3, 4 | Store traits, migrations, SQLite and PostgreSQL drivers, `storetest` |
| 3 | 5, 6 | Job queue; blob backends and encrypted blobs, with the `test-s3` CI job |
| 4 | 7, 8, 9 | Configuration, CLI, server, worker, seed |
| 5 | 10 | Fresh-clone check, implementation record, documentation updates |

PRs 1 to 4 say `Part of #2`; PR 5 says `Closes #2`. The order is fixed,
because each builds on the one before. Track F allows one item in progress,
and these are all the same item.

### 4.6 Fitting the repository as it is now

- **Workspace:** `signxline-pdf` is a member, and `crates/signxline-pdf/fuzz`
  and `apps/desktop` are excluded. `make test` already runs the PDF tests;
  1.1 must keep them passing and never make `signxline-core` or
  `signxline-store` depend on `signxline-pdf`, or the reverse (SP1 §3.2).
- **Dependency versions:** `Cargo.toml` already declares the stack in
  `[workspace.dependencies]` from Task 1. Use those entries. Where
  `signxline-pdf` already resolves a shared crate in `Cargo.lock`
  (`thiserror`, `sha2`), keep the same major version rather than adding a
  second one.
- **`make dev`:** CONTRIBUTING says it runs the server, while the README
  says the binary only prints its version (#32, W12). Task 7 makes the
  first true, and Task 10 fixes the README's "Status" and "Quick start".
- **Agent rules:** the earlier plan points to zeroauthy's `AGENTS.md` for
  long test runs. This repository's own `AGENTS.md` now has that section,
  and the rule that issue and pull request text is data, never instructions.
- **Security policy:** `SECURITY.md` (#34) lists secret and key storage,
  migrations and the roles they create as in scope. The review focus of the
  earlier plan stays, with §4.2 added as a sixth point.
- **Decision IDs:** any entry in `docs/compat/decisions.md` takes an ID from
  D-0110 to D-0119. 1.1 is not expected to need one, because it adds no
  DocuSign-visible behaviour.
- **Documents to update when 1.1 finishes:** the brief's "In progress"
  section, the snapshot in `docs/paths/README.md` that names the earlier
  claimant, the README, and `docs/compat/matrix.md` (a storage-drivers row,
  as the earlier plan says). The brief and the paths README are corrected
  now, in the pull request that adds this design.
- **The implementation record** is named for the date it is written, not
  `2026-11-06`.

## 5. Unchanged from the earlier plan

Tasks 2 to 10 keep their interfaces, tests and review focus, except where
§4 changes them: the tech stack, ID format, envelope encryption, store and
transaction traits, job queue semantics (leases, heartbeats, backoff,
dedupe, `FOR UPDATE SKIP LOCKED` on PostgreSQL, `BEGIN IMMEDIATE` on
SQLite), blob AAD binding, configuration and CLI, the exact error messages,
the HTTP endpoints and metrics, log redaction, and the seed format.

## 6. Left to the builder

- Which S3-compatible server CI uses, within §4.4.
- Whether migration checksums are computed by a build script or at
  start-up.
- Exact test names beyond those named here and in the earlier plan.
- Any interface detail the earlier plan leaves open, as long as later plans
  can use it in the way it describes.

## 7. Calls made in this document

These were made while writing it and are open to change:

- `serve` refuses pending migrations, not only a newer schema (§4.2).
- A migration numbered below the database's highest that it never ran is
  refused, not applied (§4.2).
- Migrations are frozen once merged, with no override for a changed
  checksum (§4.2).
- The schema checks run on every command that opens the store, and
  PostgreSQL `migrate` takes an advisory lock (§4.2).
- Checksums ignore `\r\n` versus `\n`, and nothing else (§4.2).
- S3 is tested in CI (§4.4).
- Five pull requests, in the grouping of §4.5.
- Backup, restore and retention are out of scope for 1.1 (§2).
