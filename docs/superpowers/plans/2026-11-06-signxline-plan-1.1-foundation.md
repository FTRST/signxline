# Plan 1.1 — Foundation Implementation Plan

> **Replaced** on 2026-12-14 by
> [`2026-12-14-signxline-plan-1.1-foundation.md`](2026-12-14-signxline-plan-1.1-foundation.md),
> written from this plan and the
> [design refresh](../specs/2026-12-14-signxline-plan-1.1-foundation-design.md).
> Kept as the reviewed original. Its Task 1 merged in #1.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Produce a runnable `signxline` binary with the following:
- configuration and a CLI
- SQLite and PostgreSQL storage that pass one shared test suite
- encrypted blob storage on disk or S3
- a durable job queue and worker runtime
- health, readiness and metrics endpoints
- a seed command
- contributor onboarding: clone, `make dev`, `make test`

**Architecture:** a Cargo workspace (design §3.2). This plan creates
`signxline-core` (pure domain types and crypto, no I/O),
`signxline-store` (storage traits, both SQL drivers, blobs, jobs and the
`storetest` suite) and `apps/signxline` (config, CLI, HTTP server,
worker). Later plans add the other crates. All storage access goes
through the traits in `signxline-store`, so later plans never touch
driver code directly except to add queries and migrations.

**Tech Stack:**
- Rust 1.98.0, edition 2024, MSRV 1.94
- tokio 1.54, axum 0.8, tower-http
- sqlx 0.9 with runtime queries (`sqlx::query`, not the compile-time
  macros, so building needs no database)
- object_store 0.14 (`aws` feature)
- aes-gcm 0.11, argon2 0.6, uuid 1, serde, serde_json, serde_norway
  (YAML), figment 0.10, clap 4.6, tracing + tracing-subscriber (JSON),
  metrics + metrics-exporter-prometheus, async-trait, thiserror 2, time,
  sha2, rand, base64, tokio-util, anyhow
- dev and test tools: tempfile, assert_cmd, tracing-test, cargo-deny
- PostgreSQL tests run against an external server named by
  `SIGNXLINE_TEST_PG_URL` (started by `make test-pg`), not
  testcontainers

**Spec:** `docs/superpowers/specs/2026-11-06-signxline-sp1-core-api-design.md`
(§3, §4 encryption, §13 secrets, §14, §15.1 store layer, §1.1 item 4),
plus the parents `…-roadmap-design.md` (§4.1, §4.3, §5.4) and
`…-breakdown-estimates.md` (plan 1.1).

**Prerequisite:** Plan 1.0 is complete and every spike verdict is PASS,
or the maintainer has approved the alternative.

## Global Constraints

- Licence Apache-2.0. `cargo deny check licenses` allows only: Apache-2.0,
  MIT, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, Unicode-3.0, MPL-2.0. CI
  fails on anything else.
- Supported databases: SQLite (WAL mode) and **PostgreSQL 15 or later**.
- Every storage-backed behaviour is tested in `storetest` and runs against
  both drivers.
- IDs are lower-case hyphenated GUIDs (`uuid::Uuid`, v4), serialised as
  strings (design §4).
- Blobs use AES-256-GCM, each under its own data key. The data key is
  wrapped by the account key, and the account key by the instance master
  key (design §4).
- Secrets never appear in logs or `Debug` output: master key, S3 secret,
  database password, password hashes (design §13).
- Configuration: YAML file plus `SIGNXLINE_*` environment overrides, with
  `__` as the nesting separator (design §14).
- Top-level config sections owned by this plan: `server`, `store`,
  `blobs`, `crypto`, `log`. Unknown top-level keys are an error.
- Commands added here: `serve`, `migrate`, `seed`, `account create`,
  `user create`, `keys generate-master`, `version`. `keys rotate`,
  `consent grant` and `dev certs` come in Plan 1.2. `serve --role` takes
  `api|worker|all`, default `all` (design §3.1).
- Jobs are at-least-once. Handlers must be idempotent. Jobs are claimed
  with `FOR UPDATE SKIP LOCKED` on PostgreSQL, and with a single-writer
  lease on SQLite (design §14).
- Follow zeroauthy's `AGENTS.md` rules for long-running suites (roadmap §6).

## Review Focus

1. **Wrong or missing master key at startup.** The server must refuse to
   start with a clear message. It must never generate a new key that
   silently makes existing data unreadable. Task 7 adds
   `serve_refuses_mismatched_master_key` and
   `serve_refuses_missing_master_key`.
2. **Two workers racing for the same job**, on PostgreSQL with several
   processes and on SQLite with several tasks. A job must never run
   twice concurrently. Task 5 adds `concurrent_claims_are_disjoint`.
3. **A blob altered at rest** (one flipped byte, or a blob swapped with
   another blob of the same account). It must fail with an
   authentication error, never return garbage. Task 6 adds
   `tampered_blob_fails` and `swapped_blob_fails`.
4. **Running `migrate` against a database created by a newer binary.**
   It must refuse instead of corrupting. Running it twice must be a
   no-op. Task 3 adds `migrate_is_idempotent` and
   `refuses_newer_schema`.
5. **Running the seed twice, or with a changed name.** No duplicates; the
   fields are updated. Task 9 adds `seed_is_idempotent`.

---

### Task 1: Workspace, toolchain, CI and contributor docs

**Files:**
- Create: `Cargo.toml`:
  - workspace members `crates/signxline-core`, `crates/signxline-store`, `apps/signxline`
  - `exclude = ["spikes"]`
  - `[workspace.package]` with `edition = "2024"`,
    `rust-version = "1.94"`, `license = "Apache-2.0"`
  - `[workspace.dependencies]` pinning the stack above
- Create: `rust-toolchain.toml` (`channel = "1.98.0"`, components
  `rustfmt` and `clippy`)
- Create: `deny.toml` (the licence allow-list above; `advisories` deny;
  `bans` warning on multiple versions)
- Create: `.github/workflows/ci.yml`. Jobs:
  - `fmt`: `cargo fmt --check`
  - `clippy`: `cargo clippy --workspace --all-targets -D warnings`
  - `test-sqlite`: `cargo test --workspace`
  - `test-postgres`: a `postgres:15` service, then `SIGNXLINE_TEST_PG_URL=postgres://… cargo test --workspace`
  - `deny`: `cargo deny check`
- Create: `Makefile` with these targets:
  - `dev`: `cargo run -p signxline -- serve --config examples/dev.yaml`
  - `test`
  - `test-pg`: starts `postgres:15` with `docker run --rm -d`, exports `SIGNXLINE_TEST_PG_URL`, runs the tests, stops the container
  - `lint`
  - `deny`
- Create: `README.md`: what signxline is (roadmap §1 in two paragraphs),
  status, quick start (`make dev`), and links to CLEAN_ROOM.md,
  CONTRIBUTING.md and docs/
- Create: `CONTRIBUTING.md`:
  - prerequisites: Rust via rustup, Docker for `test-pg`
  - the commands
  - the clean-room attestation
  - where plans and records live
  - the AGENTS.md test-suite etiquette
- Create: `AGENTS.md`: zeroauthy's "Long-running test suites" section
  adapted, plus "never observe DocuSign without maintainer approval"
- Create: `docs/compat/matrix.md`: a header and an empty table with
  columns Surface | Status | Notes
- Create: the empty crates `crates/signxline-core`, `crates/signxline-store`
  and `apps/signxline` (a binary that prints its version)
- Create: `examples/dev.yaml` (filled in by Task 7)

- [ ] **Step 1:** Write the files.
- [ ] **Step 2:** Run `cargo build --workspace && cargo deny check && cargo clippy --workspace --all-targets -- -D warnings`.
  Expected: all three succeed.
- [ ] **Step 3:** Run `make test`.
  Expected: `test result: ok` (0 tests).
- [ ] **Step 4: Commit**

```bash
git add Cargo.toml rust-toolchain.toml deny.toml .github/workflows Makefile README.md CONTRIBUTING.md AGENTS.md docs/compat/matrix.md crates apps examples
git commit -m "chore: cargo workspace, CI, licence policy, contributor docs"
```

### Task 2: Core identifiers and envelope encryption

**Files:**
- Create: `crates/signxline-core/src/lib.rs`, `src/ids.rs`, `src/crypto.rs`
- Test: `crates/signxline-core/tests/crypto.rs`

**Interfaces:**
- Produces:
  - `pub struct AccountId(pub Uuid)`, `pub struct UserId(pub Uuid)`, `pub struct BlobId(pub Uuid)`, `pub struct JobId(pub Uuid)`
    - `Display` and `FromStr` (lower-case hyphenated), serde as strings, plus `::new()`, which generates a v4 ID
  - `pub struct Secret(pub String)`: serde transparent, `Debug` prints `Secret(***)`, `fn expose(&self) -> &str`
  - `pub struct MasterKey` (32 bytes, `Debug` prints `MasterKey(<id>)`):
    - `MasterKey::from_base64(s: &str) -> Result<MasterKey, CryptoError>`, which requires exactly 32 decoded bytes
    - `MasterKey::generate() -> MasterKey`
    - `fn to_base64(&self) -> String`
    - `fn id(&self) -> String`, the first 16 hex characters of SHA-256(key)
  - `pub struct WrappedKey { pub kek_id: String, pub nonce: [u8; 12], pub ciphertext: Vec<u8> }` (serde, base64 fields)
  - `pub fn wrap_key(kek: &[u8; 32], kek_id: &str, key: &[u8; 32]) -> WrappedKey`
  - `pub fn unwrap_key(kek: &[u8; 32], kek_id: &str, w: &WrappedKey) -> Result<[u8; 32], CryptoError>`
  - `pub fn seal(key: &[u8; 32], aad: &[u8], plaintext: &[u8]) -> Vec<u8>`, whose output is `nonce(12) ‖ ciphertext ‖ tag(16)`
  - `pub fn open(key: &[u8; 32], aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, CryptoError>`
  - `pub struct KeyRing { master: MasterKey }`:
    - `KeyRing::new(MasterKey)`
    - `fn new_account_key(&self) -> ([u8; 32], WrappedKey)`
    - `fn account_key(&self, w: &WrappedKey) -> Result<[u8; 32], CryptoError>`
    - `fn master_id(&self) -> String`
  - `#[derive(thiserror::Error)] pub enum CryptoError { Malformed, AuthFailed, WrongKey { expected: String, found: String } }`

- [ ] **Step 1: Write failing tests.**

```rust
#[test] fn seal_open_roundtrip() { let k=[7u8;32]; assert_eq!(open(&k,b"a",&seal(&k,b"a",b"hi")).unwrap(), b"hi"); }
#[test] fn wrong_aad_fails() { let k=[7u8;32]; assert!(matches!(open(&k,b"b",&seal(&k,b"a",b"hi")), Err(CryptoError::AuthFailed))); }
#[test] fn flipped_byte_fails() { /* flip sealed[20] → AuthFailed */ }
#[test] fn short_input_is_malformed() { assert!(matches!(open(&[0;32],b"",&[0;10]), Err(CryptoError::Malformed))); }
#[test] fn unwrap_with_other_master_reports_ids() { /* KeyRing A wraps; KeyRing B.account_key → WrongKey{expected: A.id, found: B.id} */ }
#[test] fn master_key_base64_must_be_32_bytes() { assert!(MasterKey::from_base64("AAAA").is_err()); }
#[test] fn master_key_debug_hides_bytes() { let m=MasterKey::generate(); assert_eq!(format!("{m:?}"), format!("MasterKey({})", m.id())); }
#[test] fn ids_roundtrip_lowercase() { let id: AccountId = "9F3C2A10-0000-4000-8000-00000000000A".parse().unwrap(); assert_eq!(id.to_string(), "9f3c2a10-0000-4000-8000-00000000000a"); }
#[test] fn secret_debug_redacts() { assert_eq!(format!("{:?}", Secret("pw".into())), "Secret(***)"); }
```

- [ ] **Step 2:** Run `cargo test -p signxline-core`.
  Expected: FAIL (compile errors).
- [ ] **Step 3:** Implement. Nonces are 96-bit random values from
  `rand::rngs::OsRng`. In `wrap_key`, the AAD is `kek_id`. In
  `unwrap_key`, check `w.kek_id == kek_id` first, before any decryption,
  so a wrong key gives `WrongKey`.
- [ ] **Step 4:** Run `cargo test -p signxline-core`.
  Expected: PASS.
- [ ] **Step 5: Commit**

```bash
git add crates/signxline-core
git commit -m "feat(core): ids and envelope encryption"
```

### Task 3: Store traits, migrations, SQLite driver, `storetest`

**Files:**
- Create: `crates/signxline-store/src/lib.rs`: traits and types
- Create: `crates/signxline-store/src/error.rs`
- Create: `crates/signxline-store/src/sqlite/mod.rs`
- Create: `crates/signxline-store/migrations/sqlite/0001_foundation.sql`
- Create: `crates/signxline-store/src/storetest/mod.rs`: a public module behind the feature `storetest`
- Test: `crates/signxline-store/tests/sqlite.rs`, which calls `storetest::run_all(factory)`

**Interfaces:**
- Consumes: Task 2's ID types and `WrappedKey`.
- Produces:
  - `pub enum Driver { Sqlite, Postgres }`
  - `pub struct Account { pub id: AccountId, pub name: String, pub wrapped_key: WrappedKey, pub settings: serde_json::Value, pub created_at: OffsetDateTime }`
  - `pub enum UserStatus { Active, Disabled }`
  - `pub struct User { pub id: UserId, pub email: String, pub name: String, pub password_hash: Option<Secret>, pub status: UserStatus, pub created_at: OffsetDateTime }`, using `Secret` from Task 2
  - `pub enum Role { Admin, Sender }`
  - `pub struct Membership { pub user_id: UserId, pub account_id: AccountId, pub is_default: bool, pub role: Role }`
  - `pub struct BlobMeta { pub id: BlobId, pub account_id: AccountId, pub sha256: [u8; 32], pub size: u64, pub content_type: String, pub wrapped_dek: WrappedKey, pub storage_key: String, pub created_at: OffsetDateTime }`
  - `pub struct InstanceInfo { pub master_key_id: String, pub schema_version: i64 }`
  - `#[async_trait] pub trait Store: Send + Sync`:
    - `fn driver(&self) -> Driver`
    - `async fn migrate(&self) -> Result<(), StoreError>`
    - `async fn begin(&self) -> Result<Box<dyn Tx + '_>, StoreError>`
    - `async fn ping(&self) -> Result<(), StoreError>`
    - `async fn instance(&self) -> Result<Option<InstanceInfo>, StoreError>`
    - `async fn init_instance(&self, master_key_id: &str) -> Result<(), StoreError>` (it fails with `Conflict` if one already exists)
    - plus the job methods from Task 5
  - `#[async_trait] pub trait Tx: Send`:
    - `upsert_account(&mut self, &Account)` and `get_account(&mut self, AccountId) -> Option<Account>`
    - `upsert_user(&mut self, &User)`, `get_user(&mut self, UserId) -> Option<User>` and `find_user_by_email(&mut self, &str) -> Option<User>` (case-insensitive)
    - `upsert_membership(&mut self, &Membership)` and `memberships_for_user(&mut self, UserId) -> Vec<Membership>` (default first, then by account name)
    - `insert_blob_meta(&mut self, &BlobMeta)` and `get_blob_meta(&mut self, AccountId, BlobId) -> Option<BlobMeta>`
    - `enqueue_job(&mut self, NewJob) -> JobId` (defined in Task 5)
    - `commit(self: Box<Self>)` and `rollback(self: Box<Self>)`

    Each returns `Result<_, StoreError>`.
  - `pub enum StoreError { NotFound, Conflict(String), LeaseLost, SchemaTooNew { db: i64, binary: i64 }, Db(String) }`
  - `pub mod storetest { pub async fn run_all<F, Fut>(make: F) where F: Fn() -> Fut, Fut: Future<Output = Arc<dyn Store>> }`
  - `pub async fn SqliteStore::open(url: &str) -> Result<SqliteStore, StoreError>`, which sets `journal_mode=WAL`, `foreign_keys=ON` and `busy_timeout=5000`
- Schema (`0001_foundation.sql`):
  - `schema_meta(version)`
  - `instance(master_key_id)`
  - `account`
  - `app_user` (unique lower(email))
  - `membership` (pk user_id+account_id; a partial unique index enforcing at most one `is_default` per user)
  - `blob`
  - `job` (Task 5 adds its columns in `0002`)

- [ ] **Step 1: Write the `storetest` cases.** Each is an `async fn(Arc<dyn Store>)` registered in `run_all`:
  - `account_roundtrip`
  - `user_email_lookup_case_insensitive`
  - `duplicate_email_conflicts` (a different id with the same email gives `Conflict`)
  - `one_default_membership_per_user` (setting a second default clears the first, in the same upsert)
  - `memberships_ordered_default_first`
  - `blob_meta_scoped_to_account` (`get_blob_meta` with another account gives `None`)
  - `rollback_discards`
  - `migrate_is_idempotent` (`migrate()` twice, then `instance()` still works)
  - `refuses_newer_schema` (set `schema_meta.version` to 999 through a test-only hook `storetest::force_schema_version`; then `migrate()` gives `SchemaTooNew { db: 999, binary: 1 }`)
  - `init_instance_once`
- [ ] **Step 2:** Run `cargo test -p signxline-store --features storetest --test sqlite`.
  Expected: FAIL.
- [ ] **Step 3: Implement `SqliteStore`.** Migrations are embedded with
  `include_str!`, applied in order inside a transaction, and record
  `schema_meta.version`. The binary's version is the highest migration
  number. Timestamps are stored as RFC 3339 UTC text. `WrappedKey` and
  `settings` are stored as JSON text. Each test gets a fresh store at a
  temporary file path (`tempfile`).
- [ ] **Step 4:** Run the same command.
  Expected: PASS.
- [ ] **Step 5: Commit**

```bash
git add crates/signxline-store
git commit -m "feat(store): traits, migrations, SQLite driver, storetest"
```

### Task 4: PostgreSQL driver

**Files:**
- Create: `crates/signxline-store/src/postgres/mod.rs`
- Create: `crates/signxline-store/migrations/postgres/0001_foundation.sql`
- Test: `crates/signxline-store/tests/postgres.rs`

**Interfaces:**
- Produces: `pub async fn PgStore::open(url: &str) -> Result<PgStore, StoreError>`, and `pub async fn store_from_url(url: &str) -> Result<Arc<dyn Store>, StoreError>`, which picks the driver from the scheme: `sqlite:` or `postgres:`/`postgresql:`.

- [ ] **Step 1:** Write `tests/postgres.rs`. It reads
  `SIGNXLINE_TEST_PG_URL`. If that's unset, the test prints
  `skipped: SIGNXLINE_TEST_PG_URL unset` and returns. Otherwise each case
  creates a fresh schema named `t_<uuid simple>`, sets `search_path` on
  the pool, runs `storetest::run_all`, then drops the schema.
- [ ] **Step 2:** Run `make test-pg`.
  Expected: FAIL (`PgStore` is missing).
- [ ] **Step 3:** Implement `PgStore`. The migrations mirror the SQLite
  ones, using `timestamptz`, `jsonb` and `bytea`. Unique violations
  (SQLSTATE `23505`) map to `Conflict`.
- [ ] **Step 4:** Run `make test-pg`.
  Expected: every storetest case PASSES on PostgreSQL 15.
- [ ] **Step 5: Commit**

```bash
git add crates/signxline-store
git commit -m "feat(store): PostgreSQL driver passing storetest"
```

### Task 5: Durable job queue

**Files:**
- Create: `crates/signxline-store/src/jobs.rs` (types)
- Modify: the SQLite and PostgreSQL drivers
- Create: `migrations/{sqlite,postgres}/0002_jobs.sql`
- Modify: `src/storetest/mod.rs` (add the job cases)

**Interfaces:**
- Produces:
  - `pub struct NewJob { pub kind: String, pub payload: serde_json::Value, pub run_at: Option<OffsetDateTime>, pub max_attempts: u32 /* default 10 */, pub dedupe_key: Option<String> }`

    A `dedupe_key` that matches a job still queued or running doesn't
    insert a second job. It returns the existing `JobId`.
  - `pub enum JobStatus { Queued, Running, Done, Failed }`
  - `pub struct Job { pub id: JobId, pub kind: String, pub payload: serde_json::Value, pub attempts: u32, pub max_attempts: u32, pub status: JobStatus, pub run_at: OffsetDateTime, pub last_error: Option<String> }`
  - These `Store` methods:
    - `async fn claim_jobs(&self, worker: &str, kinds: &[&str], max: u32, lease: Duration) -> Result<Vec<Job>, StoreError>`
    - `async fn heartbeat(&self, id: JobId, worker: &str, lease: Duration) -> Result<(), StoreError>` (returns `LeaseLost` if another worker now holds it)
    - `async fn complete_job(&self, id: JobId, worker: &str) -> Result<(), StoreError>`
    - `async fn fail_job(&self, id: JobId, worker: &str, error: &str, permanent: bool) -> Result<(), StoreError>`
    - `async fn get_job(&self, id: JobId) -> Result<Option<Job>, StoreError>`
  - The retry backoff after attempt *n* (1-based) is `min(5s × 2^(n-1), 1h)`. After `max_attempts`, or when `permanent` is set, the status becomes `Failed`.
  - A job counts as claimable when it is `Queued` with `run_at <= now`, or `Running` with an expired `locked_until`. That way a crashed worker's job is picked up again.

- [ ] **Step 1: Add the storetest cases:**
  - `enqueue_in_tx_visible_after_commit` (not claimable before commit; claimable after)
  - `rolled_back_job_never_runs`
  - `claim_respects_run_at_and_kind`
  - `expired_lease_reclaimed`
  - `heartbeat_after_reclaim_is_lease_lost`
  - `fail_backoff_schedule` (after the 1st failure, `run_at ≈ now+5s`; after the 3rd, `≈ now+20s`)
  - `permanent_failure_stops`
  - `max_attempts_marks_failed`
  - `dedupe_key_collapses`
  - `concurrent_claims_are_disjoint`: 8 concurrent tasks claim from 100 jobs with `max = 5` until the queue is empty. Assert that the union holds 100 distinct IDs and that there are no duplicates.
- [ ] **Step 2:** Run `cargo test -p signxline-store --features storetest` and `make test-pg`.
  Expected: the new cases FAIL.
- [ ] **Step 3: Implement.**
  - PostgreSQL: one `UPDATE job SET status='running', locked_by=$1, locked_until=now()+$2, attempts=attempts+1 WHERE id IN (SELECT id … FOR UPDATE SKIP LOCKED LIMIT $3) RETURNING …`.
  - SQLite: the same, in a `BEGIN IMMEDIATE` transaction (single writer).
- [ ] **Step 4:** Run both commands.
  Expected: PASS on both drivers.
- [ ] **Step 5: Commit**

```bash
git add crates/signxline-store
git commit -m "feat(store): durable job queue with leases and backoff"
```

### Task 6: Blob backends and encrypted blobs

**Files:**
- Create: `crates/signxline-store/src/blobs.rs`
- Test: `crates/signxline-store/tests/blobs.rs`

**Interfaces:**
- Consumes: `KeyRing`, `seal`/`open`, `wrap_key`/`unwrap_key` (Task 2); `BlobMeta`, `Tx::insert_blob_meta` (Task 3).
- Produces:
  - `pub enum BlobConfig { Disk { path: PathBuf }, S3 { bucket: String, endpoint: Option<String>, region: String, access_key_id: String, secret_access_key: Secret, path_style: bool } }`
  - `pub struct Blobs { /* object_store::DynObjectStore + KeyRing */ }`
    - `Blobs::new(cfg: &BlobConfig, keys: KeyRing) -> Result<Blobs, BlobError>`
    - `async fn put(&self, account: &Account, content_type: &str, bytes: &[u8]) -> Result<BlobMeta, BlobError>`
    - `async fn get(&self, account: &Account, meta: &BlobMeta) -> Result<Vec<u8>, BlobError>`
    - `async fn delete(&self, meta: &BlobMeta) -> Result<(), BlobError>`
    - `async fn ping(&self) -> Result<(), BlobError>` (a put/get/delete of `_health/<uuid>`)

    `put` generates a fresh data key, seals the bytes with AAD
    `"<account_id>/<blob_id>"`, wraps the data key with the account key,
    and writes to `storage_key = "<account_id>/<blob_id>"`. It returns
    the meta. The caller inserts that meta in its transaction.
  - `pub enum BlobError { NotFound, Integrity, Crypto(CryptoError), Backend(String) }`

    `get` returns `Integrity` when the decrypted SHA-256 doesn't match
    `meta.sha256`, and `Crypto(AuthFailed)` when tag verification fails.

- [ ] **Step 1: Write failing tests** (disk backend in a `tempfile` dir):
  - `roundtrip_disk`
  - `tampered_blob_fails`: flip one byte of the stored file, then `get` gives `Crypto(AuthFailed)`
  - `swapped_blob_fails`: copy blob A's stored bytes over blob B (same account), then `get(B)` gives `Crypto(AuthFailed)`, because the AAD binds the blob ID
  - `other_account_cannot_read`: `get` with account 2 on account 1's meta gives `Crypto(WrongKey)` or `AuthFailed`
  - `missing_blob_not_found`
  - `roundtrip_s3`: runs only when `SIGNXLINE_TEST_S3_ENDPOINT` is set
- [ ] **Step 2:** Run `cargo test -p signxline-store --test blobs`.
  Expected: FAIL.
- [ ] **Step 3:** Implement with `object_store::local::LocalFileSystem`
  and `object_store::aws::AmazonS3Builder` (`with_virtual_hosted_style_request(!path_style)`).
- [ ] **Step 4:** Run the same command, then run the S3 case against MinIO:
  `docker run --rm -d -p 9000:9000 minio/minio server /data` plus the env vars.
  Expected: PASS.
- [ ] **Step 5:** Add a `test-s3` target to the `Makefile` that does the
  MinIO run. Then commit.

```bash
git add crates/signxline-store Makefile
git commit -m "feat(store): encrypted blob storage on disk and S3"
```

### Task 7: Configuration, CLI skeleton and the master-key check

**Files:**
- Create: `apps/signxline/src/main.rs`, `src/cli.rs`, `src/config.rs`, `src/bootstrap.rs`
- Modify: `examples/dev.yaml`
- Test: `apps/signxline/tests/config.rs`, `apps/signxline/tests/cli.rs` (uses `assert_cmd`)

**Interfaces:**
- Consumes: `store_from_url` (Task 4), `Blobs::new` (Task 6), `MasterKey`/`KeyRing` (Task 2).
- Produces:
  - `pub struct Config { pub server: ServerConfig, pub store: StoreConfig, pub blobs: BlobConfig, pub crypto: CryptoConfig, pub log: LogConfig }`
    - `#[serde(deny_unknown_fields)]` at the top level
    - `Debug` redacts every secret
  - `ServerConfig { listen: SocketAddr /* default 127.0.0.1:8080 */, metrics_listen: SocketAddr /* 127.0.0.1:9090 */, mode: Mode /* Dev|Prod, default Prod */ }`
  - `StoreConfig { url: String /* default "sqlite://signxline.db?mode=rwc" */ }`
  - `CryptoConfig { master_key: Option<Secret>, master_key_file: Option<PathBuf> }` (exactly one of the two must be set)
  - `LogConfig { format: Json|Pretty /* default Json */, level: String /* "info" */ }`
  - `pub fn load_config(path: Option<&Path>) -> Result<Config, ConfigError>`: figment merging the defaults, then the YAML file, then `Env::prefixed("SIGNXLINE_").split("__")`
  - `pub struct App { pub config: Config, pub store: Arc<dyn Store>, pub blobs: Blobs, pub keys: KeyRing }`
  - `pub async fn bootstrap(config: Config, allow_init: bool) -> Result<App, BootError>`, which:
    1. loads the master key
    2. opens the store
    3. runs `instance()`
    4. if there is no instance and `allow_init` is set, runs `init_instance(master.id())`
    5. if the stored ID differs from `master.id()`, fails with `BootError::MasterKeyMismatch { expected, found }`
  - CLI (clap derive):
    - `signxline [--config PATH] <serve [--role api|worker|all] | migrate | seed FILE | account create --name N [--id GUID] | user create --email E --name N [--password-stdin] [--account GUID --role admin|sender] | keys generate-master | version>`
    - `migrate` is the only command that calls `bootstrap(…, allow_init = true)`
    - `serve` requires an initialised instance and exits with code 2 and `run "signxline migrate" first` otherwise
- Exact messages, matched by the tests:
  - missing key: `crypto.master_key or crypto.master_key_file is required; generate one with "signxline keys generate-master"`
  - mismatch: `master key does not match this database (database expects key id {expected}, configured key id is {found})`

- [ ] **Step 1: Write failing tests.**
  - `env_overrides_nested`: `SIGNXLINE_STORE__URL=sqlite://x.db` wins over the file
  - `unknown_top_level_key_errors`: YAML containing `stor:` gives an error naming `stor`
  - `both_master_key_sources_error`
  - `debug_redacts_secrets`: `format!("{:?}", cfg)` contains neither the key's base64 nor the S3 secret
  - `serve_refuses_missing_master_key`: exit code 2, and stderr contains the exact missing-key message
  - `serve_refuses_uninitialised`: exit 2, `run "signxline migrate" first`
  - `serve_refuses_mismatched_master_key`: `migrate` with key A, then `serve` with key B gives exit 2 and the mismatch message
  - `keys_generate_master_prints_44_char_base64`
  - `version_prints_crate_version`
- [ ] **Step 2:** Run `cargo test -p signxline`.
  Expected: FAIL.
- [ ] **Step 3:** Implement. Fill in `examples/dev.yaml`:
  - `mode: dev`
  - a SQLite file under `./data/`
  - a disk blob path `./data/blobs`
  - `master_key_file: ./data/master.key`

  Add a `make dev` prelude: if `data/master.key` is missing, run
  `keys generate-master > data/master.key && signxline migrate`.
- [ ] **Step 4:** Run `cargo test -p signxline`.
  Expected: PASS.
- [ ] **Step 5: Commit**

```bash
git add apps/signxline examples/dev.yaml Makefile
git commit -m "feat(app): config, CLI skeleton, master-key safety checks"
```

### Task 8: HTTP server, health, metrics and worker runtime

**Files:**
- Create: `apps/signxline/src/server.rs`, `src/worker.rs`, `src/telemetry.rs`
- Test: `apps/signxline/tests/server.rs`, `apps/signxline/tests/worker.rs`

**Interfaces:**
- Consumes: `App` (Task 7); the job methods (Task 5).
- Produces:
  - `pub fn router(app: Arc<App>) -> axum::Router`. Later plans `.merge()` their routes into it. It installs request-ID middleware: it echoes an incoming `x-request-id` if it is at most 128 visible ASCII characters, and generates a v4 GUID otherwise, then sets it on the response and the tracing span.
  - `GET /healthz`: `200 ok` (text/plain), always.
  - `GET /readyz`: `200 {"store":"ok","blobs":"ok"}`, or `503` with the failing component set to `"error"`.
  - `GET /metrics` on `server.metrics_listen` only. It is Prometheus text, including the counter `signxline_http_requests_total{method,route,status}`, the histogram `signxline_http_request_duration_seconds{route}`, and the counter `signxline_jobs_total{kind,outcome}` (outcome is `done|retry|failed`).
  - `#[async_trait] pub trait JobHandler: Send + Sync { async fn run(&self, app: &App, job: &Job) -> Result<(), JobError>; }`
  - `pub enum JobError { Retry(String), Permanent(String) }`
  - `pub struct WorkerPool { … }`:
    - `WorkerPool::new(app: Arc<App>, handlers: HashMap<&'static str, Arc<dyn JobHandler>>, concurrency: usize /* default 4 */)`
    - `async fn run(self, shutdown: CancellationToken)`, which polls every 500 ms when idle, uses a 60 s lease and heartbeats every 20 s
  - `pub enum ServeRole { Api, Worker, All }` (the `--role` value; distinct from the membership `Role`)
  - `pub async fn serve(app: Arc<App>, role: ServeRole, handlers: HashMap<&'static str, Arc<dyn JobHandler>>, shutdown: CancellationToken) -> anyhow::Result<()>`, which runs the API and/or the workers by `--role` and shuts down gracefully on SIGTERM or Ctrl-C, letting in-flight jobs finish within 30 s.
  - `pub fn init_tracing(cfg: &LogConfig)`: JSON or pretty. A redaction layer drops the fields `authorization`, `password`, `master_key`, `documentBase64` and `accessCode` (design §13).

- [ ] **Step 1: Write failing tests:**
  - `healthz_ok`
  - `readyz_reports_blob_failure` (point the disk blob path at a file, not a directory, then expect 503 with `"blobs":"error"`)
  - `request_id_echoed`
  - `request_id_generated_when_absent_or_invalid` (a 200-character header gets replaced)
  - `metrics_not_on_main_listener` (`GET /metrics` on the main port gives 404)
  - `metrics_counts_requests`
  - worker: `handler_runs_and_completes`
  - worker: `retry_error_reschedules` (attempts 1, then `run_at` about 5 s ahead)
  - worker: `permanent_error_fails`
  - worker: `unknown_kind_left_queued` (a pool with no handler for `x` never claims `x` jobs)
  - worker: `shutdown_waits_for_inflight` (the handler sleeps 1 s; cancel at 100 ms; the job ends `Done`)
  - `redaction_drops_secret_fields` (capture logs with `tracing-test`; log `authorization = "Bearer abc"`; the output doesn't contain `abc`)
- [ ] **Step 2:** Run `cargo test -p signxline`.
  Expected: FAIL.
- [ ] **Step 3:** Implement with axum 0.8, `tower-http` (request ID,
  trace), `metrics-exporter-prometheus` (with `PrometheusHandle` served
  on the second listener) and `tokio-util` `CancellationToken`.
- [ ] **Step 4:** Run `cargo test -p signxline`.
  Expected: PASS.
- [ ] **Step 5:** Run `make dev`, then `curl -s localhost:8080/healthz` and `curl -s localhost:9090/metrics | grep signxline_http_requests_total`.
  Expected: `ok` and a counter line.
- [ ] **Step 6: Commit**

```bash
git add apps/signxline
git commit -m "feat(app): HTTP server, health, metrics, worker runtime"
```

### Task 9: Seed, account and user commands

**Files:**
- Create: `apps/signxline/src/seed.rs`, `src/admin.rs`
- Create: `examples/seed.yaml`
- Test: `apps/signxline/tests/seed.rs`

**Interfaces:**
- Consumes: `Tx` upserts (Task 3), `KeyRing::new_account_key` (Task 2).
- Produces:
  - `pub struct SeedFile { pub accounts: Vec<SeedAccount>, pub users: Vec<SeedUser>, pub memberships: Vec<SeedMembership> }`, with `#[serde(deny_unknown_fields)]`. Plan 1.2 adds `integration_keys` and `consents`; Plan 1.7 adds `connect`.
  - `SeedAccount { id: AccountId, name: String }`
  - `SeedUser { id: UserId, email: String, name: String, password: Option<Secret> }`. The password is hashed with argon2id (`m=19456 KiB, t=2, p=1`, per OWASP) and the hash is stored in PHC format.
  - `SeedMembership { user: UserId, account: AccountId, default: bool, role: Role }`
  - `pub async fn apply_seed(app: &App, seed: &SeedFile) -> Result<SeedReport, SeedError>`, run in one transaction. An existing account keeps its `wrapped_key`; it is never regenerated, because regenerating would orphan its blobs. An existing user whose seed sets no password keeps its existing hash.
  - `pub struct SeedReport { pub created: u32, pub updated: u32, pub unchanged: u32 }`, printed by the CLI as `seed: N created, N updated, N unchanged`.
  - `pub async fn create_user_with_password(app: &App, email: &str, name: &str, password: Option<Secret>, membership: Option<(AccountId, Role)>) -> Result<UserId, AdminError>`, shared by `user create` and seeding.

- [ ] **Step 1: Write failing tests:**
  - `seed_creates_everything`
  - `seed_is_idempotent` (a second run reports `0 created, 0 updated, N unchanged`)
  - `seed_updates_changed_name`
  - `seed_keeps_account_key` (the `wrapped_key` bytes are identical after a re-seed)
  - `seed_rejects_unknown_field`
  - `seed_membership_unknown_user_errors` (the whole seed rolls back)
  - `password_hash_is_argon2id` (the hash starts with `$argon2id$v=19$m=19456,t=2,p=1$`)
  - `user_create_reads_password_from_stdin` (via `assert_cmd`)
- [ ] **Step 2:** Run `cargo test -p signxline --test seed`.
  Expected: FAIL.
- [ ] **Step 3:** Implement. `examples/seed.yaml` creates the account
  `Example Co`, the admin user `admin@example.test` (password `change-me-now`,
  documented as dev-only), and a membership with `default: true` and
  role `admin`.
- [ ] **Step 4:** Run `cargo test -p signxline`.
  Expected: PASS.
- [ ] **Step 5: Commit**

```bash
git add apps/signxline examples/seed.yaml
git commit -m "feat(app): idempotent seed, account and user commands"
```

### Task 10: Fresh-clone check and implementation record

**Files:**
- Create: `docs/superpowers/2026-11-06-plan-1.1-implementation-record.md`: the tasks with their commits, test counts per driver (SQLite, PostgreSQL), the S3 run result, deviations and follow-ups
- Modify: `README.md` (quick start verified), `docs/compat/matrix.md` (a row "Storage drivers: SQLite, PostgreSQL 15+" marked Implemented)

- [ ] **Step 1: Fresh-clone check.** Run `git clone . /tmp/sx-fresh && cd /tmp/sx-fresh && make dev`
  (in the background), then `curl -s localhost:8080/readyz`.
  Expected: `{"store":"ok","blobs":"ok"}`, with no steps beyond README's
  quick start (design §1.1 item 4).
- [ ] **Step 2:** Run `make lint deny test test-pg test-s3`.
  Expected: all PASS. Record the exact counts and any skips in the
  record. Never label a skipped test as passing.
- [ ] **Step 3: Commit**

```bash
git add docs README.md
git commit -m "docs: Plan 1.1 implementation record"
```
