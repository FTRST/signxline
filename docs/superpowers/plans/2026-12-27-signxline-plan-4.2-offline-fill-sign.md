# Plan 4.2 — Offline Fill and Sign Implementation Plan

> **For whoever implements this:** work task by task, in order. Each task is
> one commit. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** the desktop app opens a PDF, lets the person fill in its fields or
place their own, sign it, and save a flattened copy, sealed with a personal
seal key if they have one. Nothing goes over the network (spec §1).

**Architecture:** the page shows and asks; the app (Rust) holds the file, the
values and the key; every PDF step runs in a fresh worker process, which is the
app's own executable started with `--pdf-worker` (spec §2, §5). The engine is
the server's library code by path: `signxline-pdf`, `signxline-fonts`,
`signxline-core` and `signxline-seal` without its new `server` feature
(spec §6.4).

**Tech Stack:** as Plan 4.1 (Rust from the root's `rust-toolchain.toml`,
`tauri` 2.13, Vue 3.5, Vite, `vitest`, `happy-dom`), plus
`tauri-plugin-dialog` 2, `tauri-plugin-single-instance` 2, and these crates at
the versions the root `Cargo.toml` already uses: `rustix`, `nix`, `png`,
`p12-keystore`, `x509-cert` (`builder`), `p256`, `der`, `zeroize`, `rand`;
`same-file`, `tempfile` and, on Windows, `winapi-util`, at the versions that the
desktop lock already has; `lopdf` as a dev-dependency.

**Spec:** `docs/superpowers/specs/2026-12-27-signxline-plan-4.2-offline-fill-sign-design.md`.
"Spec §n" below refers to it. The spec wins where this plan and it differ,
except for the one correction listed under "Before starting", which this
plan's commit makes in the spec too.

## Before starting

- **Open questions.** Spec §10 has eight. Work goes on with the assumed
  answers. If the answer to question 1 is no, Task 1 is dropped and Task 2
  depends on the whole `signxline-seal` (spec §6.4). If the answer to
  question 2 is no, the work stops: the app can't draw text. The pull request
  lists every question that is still open.
- **Spec correction (made with this plan).** The page can't listen to Tauri
  events: Plan 4.1 refuses `plugin:event|listen` (`tests/security.rs`,
  `plugin_commands_are_refused`), and that stays. So the app tells the page
  about a dropped file, a file from outside and a close of the window over a
  channel. This adds one command to spec §7.1, `watch(channel)`, where the
  page passes a `tauri::ipc::Channel<Notice>` once, after it mounts. A second
  call replaces the first channel.
- **Second spec correction (made with this plan).** Spec §3 step 2 says a
  value already in the file that can't be drawn must be changed or cleared
  before saving. A read-only field can be neither, so such a file is refused
  at open (`CannotDraw`) when the field is read-only; spec §3 step 2 says so
  now.
- **On Linux:** as Plan 4.1 (WebKitGTK, GTK, `xvfb`, Node 22.12 or later).
- **What only CI can show:** the macOS and Windows builds with `aws-lc-sys`,
  and the worker's limits there. The platform job of `desktop.yml` runs
  `cargo test --lib` on all three systems, so the worker's unit tests reach
  them without a change to `desktop.yml` (spec §9). A task isn't finished on
  those systems until CI has run it; the pushed `plan-*` branch runs it once
  Actions are on in the fork. If they aren't, the pull request says that
  macOS and Windows were first run in its own CI.
- **pyHanko** (Task 13) builds the image of `tests/validators/pyhanko/`,
  whose base is `docker.io/library/python:3.14.9-slim-trixie@sha256:35caba83af2fe6da9a5d922f9b0156f21d1246a48278c58a08bd253303ba42e8`,
  and installs its pinned packages. If that image isn't on the machine,
  pulling it and building the image are asked for first.

## Global Constraints

- `CLEAN_ROOM.md` applies to every Rust and npm package. A licence that isn't
  in its list stops the task.
- Nothing outside `apps/desktop` changes, except `crates/signxline-seal`
  (Task 1), the root `Makefile` (Task 1: one test and one clippy run; Task 9: a second
  line in `desktop-start-test`; Task 10: the comment above it), `NOTICE` (Task 11: where
  the second copy of the script fonts is), `README.md` and `docs/` (Task 13).
  `signxline-pdf`, `signxline-fonts` and `signxline-core` don't change. No change in `.github/`, `scripts/`, any
  `deny.toml` or `rust-toolchain.toml`. (Since the review of the pull request, `desktop.yml`
  names the four crates.)
- `make lint`, `make deny` and `make test` behave as before, plus the test
  and the clippy run that Task 1 adds.
- The app keeps `#![forbid(unsafe_code)]`.
- `src-tauri/src` stays flat: no folders, no `#[path]`, no `include!`
  (Plan 4.1's `window_is_built_in_one_place` checks it, and stays as it is).
- No existing test or assertion is removed or relaxed. Where one would have
  to change, the work stops and the Director is asked.
- Every change to `src-tauri/Cargo.toml` or `Cargo.lock` is safety-critical
  (`.userrules` 1.5): its task ends with a risk review of the staged diff.
- Tests use generous deadlines; only a test of a hang uses a short one.
- No real key, certificate or password is in the repository, a test, a log or
  a command line. Tests make their own keys when they run.
- No log line, error message or error report names a file, a path, or
  anything of a document's content (spec §8.4). `Debug` of every type that
  holds a document, a value, a PNG, a passphrase or a key shows sizes only.
- The page never gets a path, a file's bytes, or a key. It gets a file's
  name without folder, page images, field descriptions and values it set.
- Text for users is in `src/strings.ts` only.
- No test measures time or fails because something was slow (CONTRIBUTING,
  "Tests that depend on speed"). Deadlines only end workers that hang.
- Every commit is signed off. Before each one, `make lint`, `make deny`,
  `make test`, `make desktop-lint`, `make desktop-test` and
  `make desktop-deny` pass.

## Review Focus

1. **A worker that reaches more than its bytes:** a path, a descriptor, the
   environment, the network, or a limit that isn't set (Tasks 3, 4).
2. **The original overwritten**, or a copy written that failed a check
   (Tasks 6, 8).
3. **The key:** stored weaker than spec §6.2 says, the passphrase kept or
   logged, an expired or mismatched key used (Tasks 7, 8).
4. **The page reaching more than the listed commands**, or getting a path
   (Tasks 5, 9).
5. **Content in logs or reports** (Tasks 3 to 12).
6. **`signxline-seal` with `server` behaving other than before** (Task 1).
7. **Plan 4.1's command test weakened:** `every_listed_command_is_allowed`
   still calls every listed command and expects it to succeed (Tasks 5 to 9).

---

### Task 1: `signxline-seal` without its server parts

Spec §6.4. Safety-critical (`.userrules` 1.5): key and signature code, a
`Cargo.toml`.

**Files:**
- Modify: `crates/signxline-seal/Cargo.toml`, `src/lib.rs`, `src/keys.rs`,
  `src/operator.rs`, `src/tsa.rs`
- Create: `crates/signxline-seal/src/identity.rs`, `src/algorithms.rs`
- Modify: root `Makefile` (targets `test` and `lint`)
- Modify: `crates/signxline-seal/tests/seal.rs`, `operator.rs`, `keys.rs`,
  `timestamp.rs` get `#![cfg(feature = "server")]` as their first line; they
  use `Sealer::new`, `Keys`, `Tsa` or the store. Nothing else in them
  changes.

**Interfaces:**
- `[features] default = ["server"]`, `server = ["dep:signxline-store",
  "dep:signxline-oauth", "dep:reqwest", "dep:url", "dep:metrics"]`. Those
  five become `optional = true`. Every other dependency stays.
- Always built: `cms.rs`, `operator.rs`, `identity.rs` (`SealIdentity`,
  moved out of `keys.rs` with `chain`, its `Debug`, and the fields it has
  today), `algorithms.rs` (the list of signature algorithms that
  `operator.rs` takes from `tsa.rs` today; `tsa.rs` takes it from there),
  `shown` (moved beside `SealIdentity`), `Space`, `SealError`, `Sealer`.
- New, always built: `Sealer::without_timestamp(key: PrivateKey, chain:
  Vec<Vec<u8>>) -> Result<Sealer, SealError>` and
  `SealIdentity::sealer_without_timestamp(&self) -> Result<Sealer, SealError>`.
  Both check what `Sealer::new` checks.
- Only with `server`: `authority.rs`, `crl.rs`, `keys.rs`, `tsa.rs`,
  `Sealer::new`, `SealIdentity::sealer`, `SealIdentity::trial`, the field
  `tsa` of `Sealer` and `SealError::Timestamp`. Their code doesn't change.
  `SealIdentity::id` (`Option<SealKeyId>`) stays: `SealKeyId` is in
  `signxline-core`.
- `SealError` gets `#[non_exhaustive]`.
- Every `pub use` of `lib.rs` stays as it is with `server` on. Without it,
  the crate exports `PrivateKey`, `OperatorError`, `SealIdentity`, `Sealer`,
  `SealError` and `Space`.

- [ ] **Step 1: Write failing tests.**
  - In `src/lib.rs`, built in both configurations:
    `sealer_without_timestamp_seals`: `rcgen` makes a P-256 key and
    certificate; `from_pem` loads them; a small byte buffer built in the test,
    `[0 a b c]` and `<` 2n zeros `>` at offsets it computes, is sealed; the CMS's
    signature verifies with the certificate's public key, and the CMS has no
    unsigned attribute (no timestamp).
  - `sealer_without_timestamp_refuses_a_mismatched_key`: key of one
    certificate, chain of another: `SealError::Key`.
  - `Makefile`, target `test`, gains after the workspace run:
    `cargo test --locked -p signxline-seal --no-default-features`, and
    target `lint` gains `cargo clippy --locked -p signxline-seal
    --no-default-features --all-targets -- -D warnings`. CI doesn't run
    this configuration (`scripts/test-track.mjs` isn't changed); the pull
    request says so.
- [ ] **Step 2:** `cargo test -p signxline-seal --no-default-features`.
  Expected: FAIL (does not build yet).
- [ ] **Step 3:** Implement. Move code; change no logic. `cargo tree -p
  signxline-seal --no-default-features -e normal` lists none of
  `signxline-store`, `signxline-oauth`, `reqwest`, `sqlx`, `metrics`.
- [ ] **Step 4:** Run `make lint`, `make deny`, `make test` (which now runs
  both configurations) and `make test-pg` (the seal's keys are stored there).
  Expected: PASS. `git diff` of `keys.rs`, `tsa.rs` and `authority.rs` shows
  moves and `cfg` lines only.
- [ ] **Step 5:** Risk review of the staged diff. **Commit**
  `feat(seal): build without the server's parts (feature server)`

### Task 2: The engine in the app, and its licence texts

Safety-critical: a `Cargo.toml` and `Cargo.lock`.

**Files:**
- Modify: `apps/desktop/src-tauri/Cargo.toml`, `Cargo.lock`,
  `apps/desktop/release/notices.mjs`, `notices.test.mjs`
- Create: `apps/desktop/release/licence-texts/OFL-1.1.txt` (the licence text
  and copyright lines of `crates/signxline-fonts/fonts/LICENSE`, and those of
  Pacifico and Sacramento as the root `NOTICE` gives them; Yellowtail is
  Apache-2.0, and its notice comes from `NOTICE` too). The script fonts are
  copied in Task 11; their texts are added here so that one task owns them.

**Interfaces:**
- Dependencies by path: `signxline-pdf`, `signxline-fonts`, `signxline-core`,
  and `signxline-seal` with `default-features = false`.
- `notices.mjs`: a crate whose source isn't crates.io passes when its
  manifest is inside this repository, outside `apps/desktop`, its licence is
  Apache-2.0, and it is one of a fixed list `OWN_ENGINE = ["signxline-core",
  "signxline-fonts", "signxline-pdf", "signxline-seal"]`. Its texts are the
  repository's `LICENSE` and `NOTICE`. `signxline-fonts` also gets
  `OFL-1.1.txt`. Any other crate not from crates.io is still a problem.

- [ ] **Step 1: Write failing tests** in `notices.test.mjs`: a listed engine
  crate by path passes and gets `LICENSE` and `NOTICE`; `signxline-fonts`
  gets the OFL text too; an unlisted path crate, and a listed name whose
  manifest is outside the repository, are each refused with their name.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement. Add the dependencies; build once so that the
  lock file changes through the build only.
- [ ] **Step 4:** `make desktop-lint`, `desktop-test`, `desktop-deny` and
  `desktop-notices`. Expected: PASS, with `deny.toml` unchanged. The new
  crates of the lock file are listed for the pull request with their
  licences. A `tauri build --no-bundle` starts as before.
- [ ] **Step 5:** Risk review. **Commit**
  `build(desktop): use the PDF engine and the seal by path`

### Task 3: The worker process

Spec §5.

**Files:**
- Create: `src-tauri/src/worker.rs`, `worker_protocol.rs`,
  `worker_limits.rs`, `workers.rs` (flat; see Global Constraints)
- Modify: `src-tauri/src/main.rs`, `src-tauri/src/lib.rs`, `Cargo.toml`
  (`rustix` and `nix` for `cfg(unix)`; `tokio` features `process`, `sync`,
  `io-util`, `rt`)

**Interfaces:**
- `pub const WORKER_FLAG: &str = "--pdf-worker"`;
  `pub const PROTOCOL_VERSION: u32 = 1`; `const CAP: u64 = 256 << 20`.
- Frames: a tag byte (`J` for JSON, `B` for bytes), a `u64` length (big
  endian), then the body. A request is one JSON frame
  `{"version": u32, "request": Request}` followed by the byte frames its
  request names. An answer is a JSON frame, then its byte frames.
- `pub fn serve(input: &mut impl Read, output: &mut impl Write) -> ExitCode`:
  reads one request, answers it, returns. Requests are added in Task 4; until
  then the only one is `Echo { bytes }` for the tests, built only under
  `#[cfg(test)]`.
- `pub fn is_worker(args: &[OsString]) -> bool`: exactly one argument after
  the program, equal to `WORKER_FLAG`. `main.rs` reads `args_os()`; if
  `is_worker`, it ends with `std::process::exit(worker::main())`, before
  anything else. `worker::main()` installs a panic hook that prints nothing,
  sets the limits, then calls `serve` on locked stdin and stdout.
- `Reason` (the closed list of refusals, Task 4 fills in its mapping) is
  defined here in `worker_protocol.rs`, so that `WorkerFailure` can use it.
- The frames carry `signxline_pdf::Space` (serde); the app converts it to
  `signxline_seal::Space` for the seal, as `complete.rs` does.
- `worker_limits.rs`, `#[cfg(target_os = "linux")]`: as `child.rs` of the server:
  parent-death signal `KILL` and then the check that the parent is still the
  one whose ID the app passed in the request header (`parent: u32`),
  `no_new_privs`, stop signals blocked, every descriptor above 2 closed
  (`/proc/self/fd` on Linux, as `child.rs` does; `/dev/fd` on macOS, which
  is new code, since `child.rs` runs on Linux only),
  `RLIMIT_AS` 2 GiB, `RLIMIT_CPU` 60 s soft and 61 s hard (as `child.rs`),
  `RLIMIT_FSIZE`, `RLIMIT_NPROC` and
  `RLIMIT_CORE` 0, `RLIMIT_NOFILE` 3. `#[cfg(target_os = "macos")]`: the same
  without `RLIMIT_AS`, the parent-death signal and `no_new_privs` (spec §5).
  Windows: none. The parent check runs after the header is read, since the
  ID comes in it.
- `workers.rs`: `pub struct Workers` with one `tokio::sync::Mutex` (one
  worker at a time) and a `WorkerCommand { program: PathBuf, args:
  Vec<OsString> }`. In the app: on Linux `/proc/self/exe` (as the server's
  `pool.rs`, so a replaced `.deb` still starts the running version),
  elsewhere `current_exe()`, with `[WORKER_FLAG]`. `configure()` takes it
  as an argument, so tests pass their own.
  `async fn call(&self, request, bytes, deadline) -> Result<Answer,
  WorkerFailure>`. It starts the process with `env_clear()` (on Windows then
  `SystemRoot` only), `current_dir(temp_dir())`, stdin and stdout piped,
  stderr null, `kill_on_drop(true)`; writes, reads with
  `tokio::time::timeout(deadline)`, and kills on a miss. `Workers::new`
  takes the deadlines; tests give 10 minutes each, except the hang test.
  Under `cfg(test)`, `Workers` counts the processes it starts.
  `WorkerFailure::{Refused(Reason), Crashed}`. `Reason` is the closed enum
  above (Task 4 maps `PdfError` to it); `Crashed` covers a missed deadline, an exit without an answer, a
  malformed answer and a protocol mismatch.
- Deadlines: `PREPARE = 60 s`, `RENDER = 20 s`, `BUILD = 120 s`,
  `VERIFY = 120 s`.

**Tests** (unit tests in `src/`, so that `cargo test --lib` runs them on all
three systems; spec §9):
- A hidden test `worker::tests::pdf_worker_entry` returns at once unless the
  last argument is `--signxline-worker-test`. With it, it writes the start
  marker `SXW1\n` to stdout, calls `worker::main_for_test()` (limits and
  `serve` as `main` does) and ends with `std::process::exit`. The test
  `WorkerCommand` is `current_exe()` with `["--exact",
  "worker::tests::pdf_worker_entry", "--nocapture", "--test-threads=1",
  "--", "--signxline-worker-test"]` (after `--`, libtest takes the marker as
  a second filter instead of refusing an unknown option), and `Workers`
  skips everything before the start marker when built for tests.
- Integration tests in `tests/` use the built app as the worker:
  `env!("CARGO_BIN_EXE_signxline-desktop")` with `[WORKER_FLAG]`.

- [ ] **Step 1: Write failing tests.**
  - `frames_round_trip`, `frame_over_cap_refused`, `wrong_version_ends_the_worker`
    (the worker exits without an answer; the call is `Crashed`).
  - `echo_answers` (a real process).
  - `worker_has_no_environment`: `Echo` answers the names of
    `env::vars_os()`; none of the parent's names is among them, except
    `SystemRoot` on Windows and `__CF_USER_TEXT_ENCODING` on macOS, which
    the system sets.
  - `worker_has_only_three_descriptors` (Linux, macOS): the parent opens a
    file and clears its close-on-exec flag (`rustix::io::fcntl_setfd(&file,
    FdFlags::empty())`); `Echo` answers whether its number is still open,
    probed with `nix::unistd::close` (expected `EBADF`). Expected: closed.
  - `limits_are_set` (Linux and macOS): `Echo` answers `getrlimit` of each
    resource; expected the numbers above.
  - `a_killed_worker_is_crashed_and_the_next_works`: an `Echo` with
    `hang: true` (test only, loops), deadline 1 s, is `Crashed`; the next
    call answers. The deadline here only ends the hang.
  - `a_panic_is_crashed`: `Echo` with `panic: true` (test only).
  - `is_worker_only_with_the_flag_alone` (unit): the flag alone yes; the
    flag with another argument, another flag, no argument: no.
  - In `tests/worker.rs` (Linux): the built app started with `--pdf-worker`
    exits without an answer on a version mismatch. (`Echo` exists only in
    unit tests; Task 4 adds a `Render` case here.)
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run again. Expected: PASS. All checks.
- [ ] **Step 5:** Risk review. **Commit** `feat(desktop): a worker process for PDFs`

### Task 4: The worker's requests

Spec §4.1, §4.3, §5 (table).

**Files:**
- Create: `src-tauri/src/worker_requests.rs`, `items.rs`, `test_pdfs.rs`
  (`#[cfg(test)]`)
- Modify: `worker_protocol.rs`, `worker.rs`, `tests/worker.rs`, `Cargo.toml`
  (`png`; `lopdf` as a dev-dependency, the version of the root lock)
- Test: in `worker_requests.rs`. `test_pdfs.rs` holds copies of the builder
  functions it needs from `crates/signxline-pdf/tests/common/mod.rs`
  (`document`, `add_field`, `add_widget`, `set_form`, `encrypt`,
  `save_classic`, …), with a comment naming that file and its commit, but
  not its header comment (that names `#[path]`, which the 4.1 source test
  refuses anywhere in `src`). `lopdf` gets `default-features = false`, as
  in the root. That
  file isn't changed, and no `#[path]` is used (Global Constraints).
  Risk review at the end (`Cargo.toml`).

**Interfaces:**
- `Request::Prepare` (bytes: original) → `Prepared { pages: Vec<PageSize
  {width, height, rotation}>, fields: Vec<Field>, unusable: Vec<usize> }`
  and the prepared file. `unusable` indexes `fields` as answered (after push
  buttons and hidden fields are left out). Steps, in order: `Document::open`;
  `has_signatures()` true → `Reason::Signed`; `form_fields()`;
  `remove_form_fields()`; `Document::open` of that; `flatten()`; the
  prepared file is `Flattened::bytes`. Then every existing value of a
  visible text or choice field is laid out as in `build`; the indices of
  those that fail are `unusable` (no text).
- `Field` is a `FormField` without `tooltip` and `default_value`, with its
  index, its group key (`=` and the name if not empty, else `#<index>`, so
  that no name can be taken for a field without one), and, for a choice, its
  options. Push buttons and hidden fields are left out.
  `Debug` shows kind and page only.
- `Request::Render { page: u32, width: u32 }` (bytes: prepared) → PNG
  bytes. `Document::render(page, RenderSize::Width(width))`, encoded with
  `png`, RGBA 8-bit. `width` is limited to 1..=8192 before the call, and
  `page` to 1 and above.
- `Request::Build { items: Vec<Item>, space: usize, seconds: i64, id: String
  }` (bytes: prepared, then
  the signature and initials PNGs if any item uses them) → the copy, and
  `Space` if `space > 0`. Steps: `Document::open(prepared)`; each item to
  `Drawn`; `draw(items, Fonts::load(None), meta)`; with `space > 0`,
  `Document::open(drawn).with_space(space, now)`, then `find_space()` on a
  fresh open and compare, as `finished.rs` does. `now` and the ID come in
  the request.
- `Request::Verify { space: Space }` (bytes: the sealed copy with its
  `/Contents` digits set to `0`) → `bool`: `find_space()` equals `space`.
- `Item` (in `items.rs`, shared by the app and the worker):
  `{ page: u32, rect: Rect, kind: ItemKind }`, where `Rect` is the app's own
  serde type `{ x, y, width, height: f64 }` (`signxline_pdf::Rect` has no
  serde), converted at the call, with
  `ItemKind::{Text { value: String, multiline: bool }, Check { on: bool },
  Radio { on: bool }, Signature, Initials}`. A text field, a choice field's
  display text, a placed text and a placed date are `Text`; a placed check
  mark is `Check { on: true }`.
- To `Drawn`: `Text` → `layout::lay_out(value,
  &fonts.chain("", false), 10.0, area, &fonts)` with `area = Area { x, y,
  width, height, one_line: !multiline }`. `lay_out` itself shrinks the text
  down to 6 pt (`layout.rs`, `smaller`), but a single line only if it is too
  wide. So one that is too high is tried again from each smaller size, in
  steps of 0.5 pt. Every other `LayoutError`, and one at 6 pt, →
  `Reason::Unusable { item: index }`.
  `Signature` and `Initials` → `Drawn::Image` with that PNG, decoded first
  with `signature_pixels` (refused if `None`).
- `Meta { envelope_id: "offline-" + 32 lower-case hex digits, audit_hash:
  None, stamp: false }`. The app makes the ID (`rand`), new per copy.
- `Reason::{Password, Signed, Damaged, TooLarge, TooComplex, Layers,
  CannotDraw, Unusable { item }}`, mapped from `PdfError`:
  `PasswordRequired`, `UnsupportedEncryption` → `Password`; `Signed` →
  `Signed`; `Malformed`, `NoPages`, `CannotRewrite`, `Internal` →
  `Damaged`; `TooComplex`, `ImageTooLarge` → `TooComplex`;
  `LayersNotSupported` → `Layers`; `AnnotationWithoutAppearance`,
  `FieldWithoutAppearance` → `CannotDraw`; `UnusableValue` → `Unusable`;
  anything else but the app's mistakes below → `Damaged`.
- A mistake of the app is no `Reason`, because it says nothing about the
  document: `is_valid` refuses the request before a worker starts (page 0, a
  space over 128 KiB, a time outside the years 1 to 9999, an ID that the
  engine doesn't take), and the worker ends with `EXIT_REQUEST` for what only
  it can know (`PageOutOfRange`) or checks again (`InvalidSize`,
  `UnsupportedText`).
- The app takes an answer only if its file begins with `%PDF-`, or its image
  with the header of a PNG of the width asked for.

- [ ] **Step 1: Write failing tests** (unit, a real worker process each):
  - `prepare_lists_fields`: a PDF with a one-line and a multi-line text
    field, a check box, a radio group of two, a combo box, an unsigned
    signature field, a push button and a hidden text field: the kinds,
    pages and bounds as built; no push button, no hidden field; two widgets
    of one name share a group key.
  - `prepared_file_has_no_fields`: `form_fields()` of the prepared file is
    empty.
  - `signed_is_refused`, `password_is_refused` (`encrypt` of the builder),
    `damaged_is_refused` (bytes that aren't a PDF), `layers_are_refused`
    (a case that `crates/signxline-pdf/tests/flatten.rs` shows `flatten`
    refusing with `LayersNotSupported`, such as an annotation on a layer
    that is off).
  - `empty_password_opens`.
  - `existing_value_that_cannot_be_drawn` (a value in a script the bundled
    fonts lack): its index is in `unusable`.
  - `render_is_a_png`: decodes with `png`; width as asked; `width: 0` and
    `width: 8193` are refused before the call.
  - `build_draws_values`: `Document::text` of the copy holds each text
    value; `form_fields()` of it is empty.
  - `hidden_values_are_absent`.
  - `long_text_shrinks_then_is_refused`: a value that fits only below 10 pt
    is drawn; one that doesn't fit at 6 pt is `Unusable { item }` with its
    index.
  - `signature_png_is_drawn`: a PNG with transparency, built in the test;
    the copy's page renders differently from the prepared page inside the
    item's rectangle and the same outside it.
  - `build_with_space`: `find_space()` of the copy equals the `Space`
    answered; `verify` of that copy with zeros answers yes, and with one
    byte changed outside `/Contents`, no.
  - `meta_id_is_written`: the copy's metadata holds the ID passed.
  - `tests/worker.rs`: the built app as worker renders page 1 of a one-page
    test PDF (made in the test with `lopdf`).
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run again. Expected: PASS. All checks.
- [ ] **Step 5:** Risk review. **Commit** `feat(desktop): prepare, render, build and verify in the worker`

### Task 5: The open document and its commands

Spec §3 steps 1 to 4, §7.1, §8 point 3.

**Files:**
- Create: `src-tauri/src/document.rs`, `notice.rs`, `dialogs.rs`
- Modify: `src-tauri/src/commands.rs`, `lib.rs`, `update.rs` (`may_close`),
  `build.rs`, `capabilities/main.json`, `Cargo.toml`
  (`tauri-plugin-dialog`; `winapi-util` for Windows), `src/api.ts`
- Test: `src-tauri/tests/security.rs`, unit tests in `document.rs`. Risk
  review at the end (`Cargo.toml`).

**Interfaces:**
- `Documents` (Tauri state, a `Mutex` inside): no document, or `Open { id:
  u32, name: String, original: same_file::Handle, prepared: Arc<Vec<u8>>, pages,
  fields, values: Values, unsaved: bool }`; and, beside it, because they outlast
  the document, `signature` and `initials` (`Option<Vec<u8>>`), and a flag
  `saving: bool`. `Debug` shows sizes only.
- `name` is the file name without folder. The path is not kept after the
  file is read.
- `fn open_regular(path) -> Result<File, DocumentError>` (used for a PDF, a key file
  to import and a save target that exists, whose open file then goes to
  `same_file::Handle::from_file`): `std::fs::metadata(path)` must be a regular file (a stat doesn't
  block), then the file is opened with `O_NONBLOCK` on Linux and macOS
  (`OpenOptionsExt::custom_flags`), and the handle's `metadata()` must be a
  regular file again; else `Damaged`. So a FIFO or a device can't block. On
  Windows, where `is_file()` is also true for a pipe, the open handle must be
  a disk file as well (`winapi-util`, already in the desktop lock).
  The PDF is then read with `take(256 MiB + 1)`; more than 256 MiB is
  `Reason::TooLarge`. Then `prepare` in a worker.
- `Values` start from the file: each visible field's existing value (text,
  the selected choice, check and radio state), since `remove_form_fields`
  deletes them. A save without edits keeps them.
- A read-only field whose existing value can't be drawn refuses the file at
  open (`CannotDraw`): it could neither be edited nor saved (spec §3 step 1
  lists that reason).
- `configure()` gets a `Hooks` argument beside `open_url`: the
  `WorkerCommand`, the deadlines, and a `Dialogs` trait object with `pick_pdf`,
  which returns `Option<PathBuf>` (Task 6 adds `save_target`, Task 7 what the
  key needs). `run()` passes the real dialogs (`tauri-plugin-dialog`, from
  Rust); tests pass stubs.
- Commands: `open_document()`, `document()`, `page_image(document, page, width)`
  (`tauri::ipc::Response` with the PNG), `set_values(document, values)`
  (`document` is the `id` in the view: values meant for the document before
  must not get on this one),
  `set_signature(which: Which, png: Vec<u8>)` (at most 4 MiB; not decoded
  here; a refusal drops the image before, which counts as a change if the
  document uses it), `close_document(force: bool)`, `watch(channel)`.
- `open_document` asks `Dialogs::pick_pdf` (the real one calls
  `app.dialog().file().add_filter(..., &["pdf", "PDF"]).blocking_pick_file()` in
  `spawn_blocking`). A cancel answers `Ok(Cancelled)`. With unsaved work
  open, it answers `Ok(Unsaved)` without a dialog; the page asks and calls
  `close_document(true)` first. "Nothing to do" outcomes (cancelled, no
  document, no key) are `Ok` values; errors are for real failures.
- `Values { fields: BTreeMap<String, FieldValue>, placed: Vec<Placed> }`.
  `set_values` checks every group key, page and rectangle against the
  document and refuses a value for a read-only field that differs from the
  file's. A text value longer than its field's `max_length` is refused. A
  refusal keeps the values and marks the document unsaved: the page then has
  work that the app doesn't have.
- `Notice` (sent over the channel): `Arrived { token }`, `CloseAsked`. Task 5
  sends only `CloseAsked`; Task 9 adds `Arrived`. Notices sent before
  `watch` is called (a file given at start, a drop during load) are kept, at
  most 8, and sent in order when `watch` is called.
- `may_close` becomes a closure in the updater's options that reads
  `Documents`: `None` while unsaved or `saving`. Otherwise it returns a
  guard, and until that is dropped (the update failed) or the app starts
  again, opening and changing a document answer `Updating`. Values and images
  that come meanwhile aren't kept, but they are work that the app doesn't have:
  other values count as refused ones, and another image takes the one before
  away. So after a failed update no copy is made with what the person replaced.
  Closing the window asks if there are other values, or another image that the
  document uses. The test in `update.rs` that sets it keeps its assertion.
- The window's `CloseRequested`, and `RunEvent::ExitRequested` without a code
  (in `run()`): while unsaved, `prevent_close()` or `prevent_exit()`, and send
  `CloseAsked`. The second is a precaution: with Tauri 2.13 it comes only
  after the window is gone. On macOS neither comes before Cmd+Q ends the app, so the
  app's menu has a Quit of its own that asks in the same way. Quit in the
  Dock and logging out can't be stopped with Tauri 2.13. `close_document(true)` after a `CloseAsked` closes the
  window (or exits) as well.
- `build.rs` `COMMANDS`, `generate_handler!` and `main.json` list the new
  commands. The capability grants none of the dialog plugin's permissions.

- [ ] **Step 1: Write failing tests.**
  - `capability_is_exactly_the_commands` (existing) now covers the new
    commands; `plugin_commands_are_refused` (existing) gets
    `plugin:dialog|open`, `plugin:dialog|save` and `plugin:dialog|message` added.
  - `every_listed_command_is_allowed` (existing) keeps its assertion that
    each listed command succeeds. Its `TestApp` passes stub `Hooks` (the
    PDF picker returns a test PDF built in the test with `lopdf` and written
    to a temporary folder, the other dialogs cancel; the worker is
    `CARGO_BIN_EXE_signxline-desktop`; deadlines of 10 minutes), and
    `args()` gets an entry for each new command, with values that succeed
    in the loop's order. If a new command can't succeed there, the work
    stops and the Director is asked; the assertion isn't changed. Before
    Step 3, check that the test's `call()` helper turns the raw
    `ipc::Response` of `page_image` into a `Value` without a panic; if it
    can't, the helper (not an assertion) is changed, and the commit says so.
  - With the mock runtime and a test `WorkerCommand`:
    `document_is_none_at_start`; `open_reads_and_prepares` (an internal
    `open_bytes(name, bytes)`, which `open_document` calls after the dialog);
    `too_large_is_refused` (a file of 256 MiB + 1 by
    `set_len`, sparse); `a_fifo_is_refused` (Linux, macOS; made with the program `mkfifo`,
    because `rustix` can't on macOS; refused without blocking);
    `values_start_from_the_file`; `set_values_marks_unsaved`;
    `refused_values_mark_unsaved`;
    `set_values_refuses_unknown_groups_pages_and_rectangles_off_the_page`;
    `read_only_value_cannot_change`; `max_length_is_enforced`;
    `page_image_is_png`; `close_refused_while_unsaved`; `close_forced`;
    `may_close_follows_the_document`; `open_over_unsaved_is_refused`;
    `notices_before_watch_are_kept`;
    `read_only_value_that_cannot_be_drawn_is_refused_at_open`.
  - `document_debug_shows_no_content`: `format!("{:?}")` of an open state
    with the value `"secret-value-1"` doesn't contain it.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run again. Expected: PASS. All checks.
- [ ] **Step 5:** Risk review. **Commit** `feat(desktop): open a PDF and keep its values`

### Task 6: Saving the copy

Spec §3 step 6, §4.1 step 2.

**Files:**
- Create: `src-tauri/src/save.rs`
- Modify: `commands.rs`, `dialogs.rs`, `document.rs`, `lib.rs`, `build.rs`,
  `main.json`, `tests/security.rs`,
  `src/api.ts`, `Cargo.toml` (`same-file`, already in the desktop lock;
  `tempfile` to the normal dependencies; `rand`, for the copy's ID). Risk
  review at the end.

**Interfaces:**
- `save_copy(document: u32)`: `document` is the `id` in the view, as for
  `set_values`, and another one is `NoDocument`. Task 8 adds the seal.
- It builds the items from `Values` (fields by their widgets' bounds, then
  placed items), asks for `build`, then shows the save dialog from Rust with
  the default name `<stem>-signed.pdf`. A cancelled dialog writes nothing
  and leaves the document unsaved.
- The app keeps a `same_file::Handle` of the original, taken from the open
  file when it is read, without keeping the path. A target that exists is
  refused when the `Handle::from_file` of the opened target equals it (device and inode, or
  volume and file index on Windows; the standard library's Windows fields
  are unstable). A link to the original is refused too, which errs on the
  safe side.
- `fn write_atomically(target: &Path, bytes: &[u8]) -> io::Result<()>`: a
  temporary file in the target's folder (`tempfile::Builder` with
  `permissions(0o666)`, so the kernel applies the umask as for any new
  file, or `0o600` when it replaces a file; on Windows there are no
  permissions to set), `sync_all`, then `persist`. On failure the temporary file is removed. A target that is
  replaced hands on its permission bits (Linux, macOS); if the new file has
  another group, that group and the others get only what both had. Task 7 adds
  a `Mode`.
- The save target is checked with `open_regular` first where it exists.
- After a write, `unsaved` is false, unless the person went on working since
  the build began. `saving` is true from the build to the end of the write.
- While the page has work that the app refused (`set_values`), nothing is
  saved (`Refused`): the copy would lack that work. The next values that the
  app accepts end this.

- [ ] **Step 1: Write failing tests.**
  - `same_file_by_link_and_by_name` (unit): the original by its own path, a
    hard link and, on Linux and macOS, a symlink to it are the same file; a
    copy isn't.
  - `target_that_is_the_original_is_refused` (the stub `save_target`
    returns the original's path): the
    original's bytes are unchanged afterwards.
  - `copy_is_written_and_document_saved`: the written file opens with no
    form fields and holds the values.
  - `a_replaced_file_keeps_its_rights` (Linux, macOS): with fewer and with
    more permissions than a new file gets.
  - `another_group_gets_what_all_had` (unit) and
    `a_replaced_file_of_another_group` (Linux, macOS).
  - `failed_build_writes_nothing`: an item that can't be drawn leaves no
    file and no temporary file in the folder, and the answer names the item.
  - `default_name` (unit): `a.pdf` → `a-signed.pdf`, `a` → `a-signed.pdf`,
    `a.PDF` → `a-signed.pdf`.
  - `each_copy_gets_a_new_id`.
  - `work_during_a_save_stays_unsaved`: values, refused values or a signature
    that come between the start of the build and the end of the write leave
    `unsaved` true.
  - `refused_values_are_not_left_out`: after refused values, saving answers
    `Refused` without a worker or a dialog; after accepted ones it saves.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run again. Expected: PASS. All checks.
- [ ] **Step 5:** Risk review. **Commit** `feat(desktop): save a flattened copy`

### Task 7: The personal seal key

Spec §6.1, §6.2. Safety-critical: keys.

**Files:**
- Create: `src-tauri/src/seal_key.rs`
- Modify: `commands.rs`, `dialogs.rs`, `save.rs`, `lib.rs`, `build.rs`, `main.json`,
  `tests/security.rs`, `src/api.ts`,
  `Cargo.toml` (`p12-keystore`, `x509-cert` with `builder`, `p256`, `der`,
  `p384`, `zeroize`, `rustls-pki-types` (PEM); `rcgen` as a
  dev-dependency; `[profile.dev.package]` `opt-level = 3` for `sha2`, `hmac`
  `pbkdf2`, `pkcs5`, `pkcs12` and `p12-keystore`, as the root does for
  `sha2`, so that 600,000 iterations don't make debug tests crawl; one write
  and read is timed once by hand, not in a test)

**Interfaces:**
- Files in the app's data folder (`app.path().app_data_dir()`):
  `seal-key.p12` and `seal-key.pem`. Both are written with
  `write_atomically(.., Mode::Private)`, so the temporary file has
  mode `0600` from its creation. This task adds the `mode` to the function of
  Task 6: `Mode::Private` (`0600`, for the key files and the exported key) or
  `Mode::Normal` (the copy, as before). `Mode::Private` always ends at `0600`,
  also when it replaces a file with other permission bits. On Windows the mode is ignored. The `.pem` is written
  first, then the `.p12`; if that fails, the old `.pem` goes back, so a failed
  request leaves the key that was there. Deleting removes the `.p12` first. Before
  anything is written, the new `.p12` is read back in memory, so a key that can't
  be opened never replaces one.
  One lock covers every use of the two files.
- `const MIN_PASSPHRASE: usize = 10` (characters, not bytes); no control
  character and none above U+FFFF (`BadPassphrase`), since PKCS#12 takes the
  passphrase of the MAC in UTF-16 without surrogates;
  `const ITERATIONS: u32 = 600_000` (the crate reads at most 1,000,000).
- Writing: `p12-keystore` 0.4 `KeyStore::writer(passphrase)` with
  `.encryption_algorithm(PbeWithHmacSha256AndAes256)`,
  `.encryption_iterations(ITERATIONS)`, `.mac_algorithm(HmacSha256)` and
  `.mac_iterations(ITERATIONS)`; a test reads the counts back (Step 1).
- `make_seal_key(name, email: Option<String>, passphrase)`: a P-256 key
  (`p256::ecdsa::SigningKey::generate`), a self-signed certificate with `x509-cert`'s
  builder: subject and issuer built as a `Name` value, not from a string
  (one RDN `CN` as UTF8String, and one `emailAddress` as IA5String if
  given), so `,`, `+` or `=` in a name add no RDN; the address is also an
  `rfc822Name` in a subject alternative name, not critical (RFC 5280 §4.1.2.6);
  a random positive 16-byte serial, valid for 3 years (3 × 365 days) from an hour before now, as
  the server's, key usage
  `digitalSignature` and `nonRepudiation` (critical), basic constraints
  `CA:false`. `name` 1 to 64 characters, no control characters, not only spaces
  (`BadName`); `email` printable ASCII with one `@` inside, at most 255
  (`BadEmail`).
- `import_seal_key(file_password, passphrase)`: the open dialog from Rust,
  `.p12`, `.pfx`, `.pem` (at most 1 MiB, opened with `open_regular`). A `.pem` holds the chain and a
  PKCS#8 key. Loaded with `SealIdentity::from_pkcs12` or `from_pem`, then
  `check_validity(now)`. `OperatorError::Rsa` → `RsaNotSupported`; others by
  kind. `SealIdentity` doesn't expose its key, so the app reads the key from
  the file itself (`p12-keystore` for PKCS#12; `rustls-pki-types` for PEM,
  a SEC1 key converted to PKCS#8 with `p256` or `p384`) and checks it with
  `PrivateKey::from_pkcs8_der(..)?.matches(&chain()[0])`. A file with more than
  32 certificates is `Unusable`, and so is a chain of more than 112 KiB, which no
  seal can hold (Task 8). The key is then
  written as above, encrypted with the new passphrase.
- `seal_key()` → `None` or `{ subject, issuer, not_after, self_signed }`,
  read from `seal-key.pem`, and `None` unless `seal-key.p12` exists too. A name is
  its common name, else all of it. With the `.p12` but no certificate that can be read:
  `Unusable`, so that the page can still offer to replace or delete the key.
- `export_seal_key()`: the save dialog from Rust; copies `seal-key.p12` with
  `write_atomically(.., Mode::Private)`; refuses a target that is one of the
  app's own two files or their place (`IsOwnFile`).
- `delete_seal_key()`: deletes both files.
- Import, export and delete answer `done`, `cancelled` or `noKey`.
- `SealKeys` (Tauri state) has the folder and the lock, and
  `pub(crate) fn unlock(&self, passphrase, now) -> Result<SealIdentity, KeyError>`:
  reads the `.p12`, `from_pkcs12`, compares `seal-key.pem` with `chain()` and
  rewrites it if they differ (spec §6.2), then `check_validity(now)`, so that the
  settings are right for an expired key too. Since the review of the pull request, it then
  fails with `OtherCertificate` if the file was rewritten, or if `seal_key()` last answered
  with something else than this certificate (`Shown`, kept behind the lock).
- Since that review too, `is_own_file(target, found)` says whether a copy would replace one of
  the two files, also under another name, and `save_copy` refuses that target (`IsKeyFile`).
- Passphrases and PKCS#8 bytes are `Zeroizing<String>` and
  `Zeroizing<Vec<u8>>` from the command's arguments on; the archive is
  dropped right after use. No passphrase is in a log or an error.
- `KeyError::{NoKey, WrongPassphrase, TooShort, BadPassphrase, BadName, BadEmail,
  Expired, NotYetValid, RsaNotSupported, Unusable, OtherCertificate, IsOwnFile, IsOriginal, Io}`; `Debug` and `Display` name the kind only.

- [ ] **Step 1: Write failing tests** (unit, in a temporary folder):
  - One key is made once and shared by the tests that only read it.
  - `made_key_unlocks`: `make` then `unlock` with the passphrase gives an
    identity whose `sealer_without_timestamp()` works; the certificate's
    subject, key usage, validity of 3 years and serial are as above.
  - `made_key_loads_with_from_pkcs12` (spec §9).
  - `wrong_passphrase_is_refused`, `refused_input_changes_nothing` (names,
    addresses, and passphrases: 9 characters are too few and 10 pass, counted in
    characters: `"ääääääääää"` passes).
  - `a_failed_write_leaves_the_key_that_was_there`.
  - `iteration_counts_are_600000`: the `.p12` is parsed with `der`
    (`MacData.iterations`, and the PBKDF2 parameters of each encrypted
    bag) and each count is 600,000; the algorithms are PBES2,
    HMAC-SHA256 and AES-256-CBC.
  - `import_p12_p256`, `import_pem_p384` (`rcgen` makes both),
    `import_refuses` (RSA, expired, not yet valid, a key that isn't the
    certificate's, and more), `import_takes_32_certificates`,
    `import_refuses_certificates_that_no_seal_can_hold`,
    `name_with_comma_is_one_rdn` (`"Doe, Jane+x=y"`).
  - `pem_without_p12_is_no_key`.
  - `export_reads_back` with the same passphrase.
  - `pem_is_rewritten_from_the_identity` when it was changed by hand.
  - `files_are_0600` (Linux, macOS): new files, and each of them (the exported
    key too) written over a file that had `0644`.
  - `delete_removes_both`.
  - `errors_show_no_passphrase`: the `Debug` and `Display` of each error,
    and every log line during these tests (captured with the 4.1 log test
    helper), lack the passphrase used.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run again. Expected: PASS. All checks.
- [ ] **Step 5:** Risk review. **Commit** `feat(desktop): a personal seal key`

### Task 8: Sealing the copy

Spec §4.1 steps 3 and 4, §6.3. Safety-critical: signatures.

**Files:**
- Modify: `save.rs`, `seal_key.rs`, `commands.rs`, `worker_protocol.rs` (its
  `MAX_SPACE` becomes visible in the crate), `src/api.ts`, `tests/security.rs` (the calls of
  `save_copy` get the new arguments, no assertion changes; new tests), `Cargo.toml` (`cms`
  and `sha2`, the versions already in the lock, as dev-dependencies)

**Interfaces:**
- `save_copy(document, seal: bool, passphrase: Option<Passphrase>)`: this task adds
  the last two, also in `api.ts`. `seal` without a passphrase is an error
  (`WrongPassphrase`), never a copy without a seal. It comes where a wrong passphrase
  is found, so after the checks of `begin_copy`, which have their own answers. A
  passphrase without `seal` is dropped unused. A call that lacks `seal` is an error too, never `false`.
- With `seal`, `unlock` comes first, after the checks of `begin_copy` and before
  any build. It runs with `spawn_blocking`: it hashes 600,000 times for each of
  three uses, reads the disk and waits for the lock of `SealKeys`.
- `SaveError::SealKey { error: KeyError }`, displayed as `SealKey: <name>`, so that
  the log has names only. The page gets `{ kind: "sealKey", error: { kind } }`, in
  `api.ts` `{ kind: "sealKey"; error: KeyError }`. `unlock` can give `noKey`,
  `wrongPassphrase`, `expired`, `notYetValid`, `unusable`, `rsaNotSupported` (a file
  put there by hand) and `io`, also for a panic. `io` also comes
  when the passphrase is right but `seal-key.pem` can't be written again: nothing is
  sealed while the settings could show another key (spec §6.2). `unusable` is also
  the answer when the certificates are too large for a seal or the sealer refuses
  the key.
- `build` with `space = 16 * 1024 + sum of the chain's lengths` (as
  `complete.rs`; a size over `128 * 1024` is refused before any build), then
  `sealer_without_timestamp()?.seal(&mut bytes,
  &space)` on Tauri's runtime. `TooSmall { needed }` → `build` again, with all items
  and images as the first time (today `build` takes them out of `Copying`), and with
  `space = max(2 * space, needed)`, at most `128 * 1024` (the crate's
  limit), then fail as `SealKey` with `Unusable`.
- `fn sealed_matches(built: &[u8], sealed: &[u8], space: &Space) -> bool`:
  same length, equal outside `space.contents`, and inside it `<`, hex
  digits, `>`. With zeros only, nothing was sealed, so that doesn't match either.
- Then `verify` in a fresh worker with a copy of `sealed` whose
  `/Contents` digits are `0`. Only if both checks pass is the file written. If one
  fails, or the sealer gives `BadSpace` or an error that the app doesn't know, the
  answer is the new `SaveError::BadSeal` (`badSeal`). A verify worker that crashes is
  `Crashed`. Every one of these writes nothing.
- The identity is dropped once the sealer is made, and the sealer as soon as the seal
  is made: before the checks, and so before the save dialog opens (spec §6.2).

- [ ] **Step 1: Write failing tests.**
  - `sealed_copy_verifies`: the CMS in `/Contents` parses (`cms`:
    `ContentInfo` → `SignedData`), its
    signature verifies with the certificate's public key over the signed
    attributes, and their message digest is SHA-256 of the two byte ranges.
  - `sealed_copy_has_no_timestamp`.
  - `one_byte_outside_contents_fails_the_byte_check` (unit on
    `sealed_matches`); `bad_digit_inside_contents_fails`.
  - `verify_refuses_a_different_space`.
  - `wrong_passphrase_builds_nothing`: no worker is started (the count of
    Task 3).
  - `expired_key_is_refused_at_seal`.
  - `other_reasons_come_before_a_wrong_passphrase` (unit): `updating`, `saving` and
    `noImage`, also when the copy is to be sealed.
  - `seal_without_passphrase_is_refused` (`tests/security.rs`): no dialog, no file, and
    `noDocument` and `refused` come first. That no worker starts is shown by
    `wrong_passphrase_builds_nothing`: both answers come from the same place.
  - `a_passphrase_without_seal_is_not_used` (`tests/security.rs`): the copy has no seal,
    and the key's files aren't touched.
  - The names of the new errors, in the test of the others.
  - `too_small_space_is_retried`: with real workers and a first space that is too
    small. The copy is sealed and still has every value and signature.
  - `next_space` (unit): the size of the next try, and none at the limit.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run again. Expected: PASS. All checks.
- [ ] **Step 5:** Risk review. **Commit** `feat(desktop): seal the copy with the personal key`

### Task 9: Opening from outside

Spec §7.3, §8 points 1 and 2.

**Files:**
- Create: `src-tauri/src/arrivals.rs`, `src-tauri/installer.nsh`,
  `release/open-test.mjs` and its test
- Modify: `lib.rs`, `commands.rs`, `notice.rs`, `build.rs`, `main.json`,
  `tauri.conf.json` (`bundle.fileAssociations`, `installerHooks`), `Cargo.toml`
  (`tauri-plugin-single-instance`), `document.rs` (`OpenOutcome::Gone`), `src/api.ts`
  (`openDropped`, the outcome `gone`, the notice `arrived`), `tests/security.rs`
  (`args()` gets an entry for `open_dropped`; new tests), `release/start-test.mjs`,
  `start-test.test.mjs`, `lib/app.mjs`, `update-test.mjs` (the session bus, and a step
  after `page ready` for `startTest`), the root
  `Makefile` (`desktop-start-test` also runs the new script), `apps/desktop/README.md`
  (what the start tests need)

`open-test.mjs` gets its sample PDF in Task 10: only the page fetches page images, and
it doesn't do that before.

**Interfaces:**
- `fileAssociations`: `[{ "ext": ["pdf"], "contentTypes": ["com.adobe.pdf"],
  "mimeType": "application/pdf", "role": "Viewer", "rank": "Alternate",
  "name": "signxline.pdf", "description": "PDF" }]`. The keys are
  checked against Tauri's configuration schema of the version in the lock
  file before use; a key the schema lacks is left out and named in the
  pull request. On Windows, `name` is the key of the file type in the registry, so it
  must be the app's own.
- **Not the default on Windows** (spec §7.3). `rank` is for macOS only. The template of
  Tauri's installer (`FileAssociation.nsh`) writes `signxline.pdf` into the default value
  of `Software\Classes\.pdf`, and what was there into the value `signxline.pdf_backup`.
  Windows uses that default value where the user has made no choice of their own; such a
  choice ranks above it, and the template doesn't touch it.
  So `src-tauri/installer.nsh` (`bundle.windows.nsis.installerHooks` in the base
  configuration, which `check-config.mjs` allows) gives the value back. *Giving back*
  means: if the default value is `signxline.pdf`, it becomes the backup again, or is
  deleted if the backup is missing, empty or `signxline.pdf` too. Any other default value
  stays.
  - Before the installation: give back. It changes something only if an earlier
    installation broke off between the template and the hook. Without this, the template
    would now write `signxline.pdf` over the backup, and the earlier value would be lost.
  - After it: give back, and delete the backup. `OpenWithProgids` gets `signxline.pdf`,
    so that the app is offered under "Open with".
  - Before the uninstallation: give back, then write the backup from the default value,
    so that the template restores what is there now, and not something old.
  - After it: the backup, the entry in `OpenWithProgids` and a default value that is
    empty or `signxline.pdf` are deleted.

  Only the Windows job of `desktop.yml` can build it, and nothing tests the registry. The
  pull request says so.
- `tauri-plugin-single-instance` (Linux and Windows) is registered in `run()` only, first,
  never in `configure()`: a second test app must not exit the test process
  or reach a running app. Its callback takes the arguments: exactly one
  after the program, not starting with `-`, a path (or a `file://` URL, as
  file managers pass for `%u`/`%U`) that is an existing regular file → it is
  handed on; a relative path is resolved against the `cwd` the plugin
  forwards, and ignored if that isn't absolute. Anything else is ignored. The window is
  shown and focused either way. The file is looked at on a thread of its own, because
  the callback can run on the window's thread.
- Known limits of the plugin on Linux, for the pull request: a second start waits without
  a limit for a first app that is stopped as a whole, and it ends with an error and
  without a window if the first app ends just then.
- **Not on macOS.** The system itself brings the running app to the front, and hands files
  over as below. That holds for the Finder, the Dock and `open`. Whoever starts the
  program inside the bundle, or uses `open -n`, gets a second app (spec §8 point 2). The
  plugin would use a socket at a fixed place in `/tmp`, which another user of the computer
  could take first: the app would then give that user its arguments, and end.
- **The built app and the plugin.** The plugin is registered in `run()` only, so only the
  tests that start the built app reach it. A signxline that is running already would take
  such a start, and the tested app would end:
  - On Linux, `start-test.mjs` and `update-test.mjs` (also in its call of `startTest`) give
    the app a dead `DBUS_SESSION_BUS_ADDRESS`: a socket that isn't there. With the variable
    only removed, `zbus` looks in `XDG_RUNTIME_DIR`. So they also show that the app works
    without a session bus.
  - `startTest` gets an option `whenReady`: a step that runs once `page ready` is there, while
    the app is watched on, and that gives back problems. It can read the lines that were
    added to the log since the start. Without it nothing changes.
  - `open-test.mjs <executable>` (new) starts the app with `startTest`, and in that step the
    same program again. The second must end by itself with
    exit code 0, and the first must go on. On Linux, the plugin gives that code only once
    the first app has the arguments. On Windows also if they didn't arrive, so there only
    Task 10 shows that they do. It is a script of its own, because the tests of
    `start-test.mjs` stay as they are and expect one start. The target `desktop-start-test`
    of the root `Makefile` runs it after `start-test.mjs`, so it runs in CI without a change
    there.
  - On Linux, both starts get a session bus of the test's own: `/usr/bin/dbus-daemon` with a
    configuration that names no folders for services, and with a socket in the test's
    folder. The test ends it afterwards. Without that program the test fails and says so.
  - On Windows there is no such separation. So signxline must not be running there, which
    the README already asks for. On macOS the script only says that there is nothing to
    test yet, and succeeds; Task 10 gives it something to do there.
- The first start's own arguments are handled the same way. After an update, the new
  version is started with the arguments of the old one. So a file that was given at the
  start can open again, if the argument still leads to it: the working folder isn't kept.
  That is fine: an update waits for unsaved work, and a file that isn't found is ignored.
- macOS: `RunEvent::Opened { urls }`: the first `file:` URL that converts
  to a path is handed on.
- Drops: `WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. })`: exactly
  one path, and a regular file is there, else ignored: with unsaved work, the page would
  ask to give it up for something that can't be opened. The same goes for `Opened`.
- `Arrivals` (Tauri state): a map from an opaque token (32 hex digits,
  `rand`) to a path, at most 8 entries, oldest dropped first. Handing on a
  path stores it and sends `Notice::Arrived { token }`. If the same path is still waiting,
  it isn't stored again, and the notice has its token once more. macOS may give the app a
  path from the command line in both ways, as an argument and as `Opened`. If the second
  comes while the path still waits, both notices have one token: the page opens the file
  once, and a call with the token after that gets `Gone`. If it comes after the token was
  taken, it has a new one, and the file opens again.
- Paths are compared as they are, so two spellings of one file are two files here, and it
  opens twice. That isn't only so for a start from a terminal: a file manager or a drop can
  also bring another spelling, on any system (a folder reached through a link; `/tmp` and
  `/private/tmp` on macOS; a drive letter and the network name on Windows).
- No work is lost when a file opens twice: `open_dropped` answers `unsaved` if the app has
  unsaved work, and the document stays. The page sees to it that the app has it (Task 10:
  it waits for the last `set_values`, and takes no input while a file opens). Comparing
  the files themselves would mean opening them again, on a disk that can be slow, for
  something that is rare and does no harm.
- `open_dropped(token)`: with unsaved work it answers `Ok(Unsaved)`, and during an
  update `Updating`, as `open_document` does, and the token still works after that.
  Else it takes the path out of the map (a token works once), and opens it as
  `open_document` does after its dialog. That looks again once the file is prepared,
  and can still answer `Unsaved` or `Updating`: then the token goes back into the map,
  because the page asks and calls again. An unknown token, or one the bound has
  dropped, answers `Ok(Gone)`, a new "nothing to do" outcome (Task 5), so
  `every_listed_command_is_allowed` holds. That also comes before `Unsaved` and
  `Updating`: else the person could give up work, or the page wait for the end of an
  update, for a file that can't be opened any more.
- The app logs `document ready` once per start, when the first page image has been made
  for the page (no name, no content). `open-test.mjs` waits for that line from Task 10 on.
- The page's side comes with Tasks 10 and 11. Until then nothing calls `watch`, and
  the app keeps the notices.

- [ ] **Step 1: Write failing tests.**
  - `capability_is_exactly_the_commands` covers `open_dropped`.
  - Unit: `a_path_that_waits_keeps_its_token` (two notices, one token, one file; a new
    token once it was taken); `forwarded_arguments` (one file, a relative one with a `cwd`, a
    `file://` URL → handed on; two files, a flag, a folder, a missing
    file → ignored); `token_works_once`;
    `unknown_token_is_gone`; `tokens_are_bounded`;
    `notice_carries_no_path` (the JSON of `Arrived` has only its kind and `token`).
  - Unit, with the mock runtime, a channel and a worker: `open_dropped` with the token of
    the notice opens the file, once; with unsaved work it answers `Unsaved`, and the
    token works after `close(true)`, also if the work came while the file was being
    prepared; an unknown one is `Gone` also with unsaved
    work and during an update; a known one is `Updating` then, and works after that. No
    name, path or token is in the log. `document ready` is logged once.
  - Unit, with the mock runtime and a worker: the command `page_image` logs `document
    ready` when it gives an image, and not when it fails. Not in `tests/security.rs`: its
    log is that of all its apps, so the line could come from another test.
  - `tests/security.rs`: `open_dropped` answers `gone`.
  - `start-test.test.mjs`: on Linux the app gets a dead bus address, not the caller's.
  - `open-test.test.mjs`, with made-up apps: a second start that stays, that ends
    with another exit code, or after which the first app ends, is a failure each, and so
    is a missing `dbus-daemon`. On Linux, both have the same bus, which is not the
    caller's and is gone after the test.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run again. Expected: PASS. All checks, and
  `make desktop-package` (it needs `cargo-about`; where that isn't installed,
  `tauri build --bundles deb` without the licence texts, and the pull request says so),
  then `make desktop-start-test`.
  On Linux, the
  `.deb`'s desktop file lists `application/pdf` in `MimeType`, and its
  `Exec` line ends in `%f`, `%F`, `%u` or `%U`; if it doesn't, stop and look
  at Tauri's bundler template before going on.
  By hand on Linux, with the built app under `dbus-run-session`: a second start with a
  PDF ends, and the first window comes to the front. (Run on a virtual screen: the second
  start ended with exit code 0 and the first app went on. Without a window manager there,
  nothing shows which window is in front, so that part wasn't run.)
- [ ] **Step 5:** Risk review. **Commit** `feat(desktop): open PDFs from the file manager, a second start and drops`

### Task 10: The page: document, fields and placed items

Spec §3 steps 2 and 3, §7.2.

**Files:**
- Create: `src/document/DocumentView.vue`, `PageCanvas.vue`,
  `FieldInput.vue`, `PlacedItem.vue`, `Toolbar.vue`, `geometry.ts`,
  `values.ts`, `update.ts` (the one loop that waits for the end of an update), and a test
  file beside each `.vue` and `.ts`
- Modify: `src/App.vue`, `src/strings.ts`, `src/api.ts`, `src/style.css`, `App.test.ts`,
  `release/open-test.mjs`, `open-test.test.mjs`, `src-tauri/src/arrivals.rs` and
  `commands.rs` (comments only: `keep` compares paths as they are, and `open-test.mjs`
  waits for `document ready` now), `src-tauri/src/document.rs` (`unusable`, below)
- Create: `src/test/document.ts` (documents and answers for the tests)
- Create: `apps/desktop/release/sample.pdf` (a one-page PDF with one text
  field, made once by the ignored test `write_sample` in `src-tauri/src/test_pdfs.rs`,
  which says how, and committed)

**Interfaces:**
- When `App.vue` is mounted, it reads `document()` once and shows the document that is
  there: a page that was loaded again has lost it, but the app hasn't, and it can hold
  unsaved work. Nothing is opened, and no notice dealt with, before that has answered. If it
  fails, the page says so, and goes on as without a document.
- Whenever the app answers `unsaved` and the page shows no document, the page reads
  `document()` again and shows it. Else the person would be told to save or close something
  that isn't there, and could never open a file.
- A document that the page finds in one of these two ways, and that is unsaved, comes with
  `strings.loadedAgain`: the last entries may be missing, because the app keeps no values
  that it refused or that came during an update, and `document()` doesn't say so. The page
  shows what the app has, and that is what a copy gets. `save_copy` would answer `refused`
  until values were sent again. So the page sends all of them before the first copy of such a
  document, also if nothing has changed. It doesn't send them when it is mounted: the app
  would take that for work, and forget that the person wanted to end it.
- `App.vue` calls `watch` once, after it is mounted. On `arrived` it calls
  `open_dropped(token)` and then shows the document as after `open_document`. If the
  answer is `unsaved`, the document stays, and `strings.unsaved` says that it has to be
  saved or closed first; the question is in Task 11. `gone` changes nothing. On
  `closeAsked` the same message is shown, because the window stays open, and the page
  answers with `close_document(false)`: the app goes on, or ends if the work was saved in
  that moment. Task 11 makes a question of it too. Whenever `close_document` answers
  `closed`, the page shows no document any more, because the app has none.
- Two cases in which `closeAsked` isn't answered. After a copy that failed, a `closeAsked`
  that came during it is dropped: else the app would end at once, and nobody could read that
  there is no copy. And while the last `set_values` failed in a way that isn't one of its
  errors, the app may not know that there is work. So nothing is opened or closed then, and
  the page says that there is unsaved work. In both cases the app goes on remembering that the
  person wanted to end it, until it accepts values, refuses to close over unsaved work, or
  opens a document. If the document is closed before that, the app ends.
- If a file waited for the end of a copy that failed, the reason stays on the page beside
  what is said about the file.
- One file from outside at a time. `App.vue` keeps at most one token that waits: while a
  file is being opened, a copy is being saved, or an update is being installed, a newer token
  takes the place of the one that waits, because only the last file would stay open. A
  second `arrived` with the token that is being dealt with changes nothing. That ends with
  any answer but `updating`, `unsaved` included: if the person opens the same file later, it
  comes with the same token, and must open then. (While a copy is being saved, `open_dropped`
  would answer `unsaved` also without unsaved work.)
- Before the page calls `open_document`, `open_dropped` or `close_document` itself, it waits
  for the last `set_values`: else the app wouldn't know yet that there is unsaved work. From
  before that wait until the page shows the new document, or none, or says why the old one
  stays, all inputs and placed items are locked: what the person changed in that time would
  come too late, with the document already gone. An answer that changes nothing (`cancelled`,
  `gone`) or an error ends the lock too. The focus is where it was after that, if the document
  stays.
- `open_dropped` can answer `updating`. The token still works then, so the page shows
  `strings.updating`, asks `get_update_state` as below, and calls `open_dropped` again once
  the update has failed. Else the file that the person opened would never come. If the
  page also has values to send again, they go first: then the answer is `unsaved`, and not
  a document that takes the place of theirs. There is one loop that asks for the state, for
  the values and the token together (`document/update.ts`), beside the one that
  `UpdateNotice.vue` has for what it shows. If the update succeeds, the app starts again and
  the file has to be opened again: tokens aren't kept.
- `Toolbar`: open, save, close (`close_document(false)`; on `unsaved` the message above),
  and the five items to place. While a copy is being saved, open, save and close do nothing.
- `open-test.mjs` (Task 9) makes two runs, each with a new app. The first run is on Linux
  and Windows, and as in Task 9: the app is started without a file, then again. Now the
  second start gets the sample PDF, and `document ready` of the first app has to follow. The
  second run is on all three systems: the app is started once and gets the sample itself, and
  `document ready` has to follow. If the first run fails, there is no second one. They are
  two runs because the app logs that line only once per start. So both ways to hand a file
  over, the notice, `open_dropped`, a worker and the page all work in the built app. On
  Linux, each run has folders and a session bus of its own. The script finds
  the sample beside itself, so only a comment in the root `Makefile` changes. `start-test.mjs` and its
  tests stay as they are.
- Saving calls `saveCopy(id, false, null)`. The choice to seal comes with Task 11.
- `geometry.ts`: `toPixels(rect, pageWidthPt, canvasWidthPx)` and back; one
  scale per page, no rotation (the worker's sizes include it).
- `PageCanvas`: fetches `page_image(document, page, round(viewWidth * devicePixelRatio))`
  for pages in view and the next two (`IntersectionObserver`), decodes with
  `createImageBitmap`, draws on a canvas. No `blob:` or `data:` URL. The
  width asked for keeps the image under the crate's 32 million pixels for
  tall pages; a refusal shows `strings.pageTooLarge`.
- `FieldInput`: one input per field kind as spec §3 step 2's table; a radio
  group shares a name; read-only shown as such; required marked; a field in
  `unusable` marked until changed or cleared; `maxlength` from the field.
  A multiple-selection choice keeps the first value. The field shows
  `strings.firstValueOnly` while it has the focus, because the text would cover what is
  beside it. So that nobody misses it, a document with such a field also has
  `strings.firstValueNote` above its pages.
- `unusable` of a field in `document()` means that its value is still that of the file. So
  a page that was loaded again doesn't mark what the person has already replaced.
- `PlacedItem`: text, date (today, `YYYY-MM-DD`, editable), check mark,
  signature, initials. Moved by mouse and by arrow keys (1 pt, 10 pt with
  Shift), resized by its corner and by Shift+Alt+arrows, deleted by Delete
  and by its button. It stays inside its page.
- `values.ts`: the page's `Values`; `set_values` is called after each change,
  at most one call in flight, the last value wins. `save_copy` is called only
  after the last `set_values` and `set_signature` have answered.
- Answers that the page has to act on: `refused` (from `set_values`, and from
  `save_copy` until values are accepted) and `unusable` say what to do, and
  `unusable` marks the field or item it names; `noImage` leads to the
  signature. `updating` means that an update is being installed, and the app
  didn't take the last values. The page then asks `get_update_state` until it is
  neither `downloading` nor `installing`: the update failed, and only now the
  page sends all values again. Until they are accepted it saves nothing. If the
  update succeeds, the app restarts instead. It asks once a second, one call at
  a time. From `updating` until the values are accepted, all inputs and placed
  items are locked and `strings.updating` says why.
- After `saved`, the page reads `document()` again: the document can still be
  unsaved, because the person went on working. If the app didn't take the last values, also
  because the call failed in a way that isn't one of its errors, the document is unsaved
  whatever `document()` says.
- `strings.refused` is also shown after such a failure, where nothing may be wrong with the
  values. So it says first that saving tries it once more, which sends them again.
- Saving with an empty required field asks first.
- Focus order: toolbar, then pages in order, fields and items by position
  (top to bottom, then left to right). Each input has a label (the field's
  name, else `strings.unnamedField` and its number).

- [ ] **Step 1: Write failing tests** (Vitest, happy-dom, `api.ts` mocked):
  - `geometry.test.ts`: points to pixels and back at two widths.
  - `FieldInput.test.ts`: one test per kind; read-only can't change;
    `maxlength`; required mark; `unusable` mark cleared by a change.
  - `PlacedItem.test.ts`: place, move by keys, resize, delete; stays on the
    page.
  - `update.test.ts`: it waits a second before it asks, asks once a second and one call at a
    time, also for two callers; it ends with the first state that is neither `downloading`
    nor `installing`; a question that fails is asked again.
  - `values.test.ts`: two quick changes send at most two calls, the last
    with both; a save waits for the call in flight and for the one after it;
    after `updating`, nothing is sent and nothing is saved while the state is
    `downloading` or `installing`; once it is neither, all values are sent
    again, and a save waits for their answer. The state is asked for once a
    second (fake timers), and never while a call is in flight.
  - `DocumentView.test.ts`: after `updating`, the inputs are locked and the
    message is shown, until the values are accepted; the required prompt
    before saving; the `unusable` block before saving; `refused`, `noImage` and `unusable` (a
    field, a placed item) each show their text, and `unusable` its mark;
    after `saved`, a document that is still unsaved is shown as such; saving asks
    for no seal; the first copy of a document with `strings.loadedAgain` comes after all
    values were sent, also without a change, and the next one doesn't send them again.
  - `App.test.ts`: a document that is open when the page is mounted is shown, with its
    values and as unsaved if it is, then with `strings.loadedAgain`; a file that arrives, a
    `closeAsked` and the open button wait until `document()` has answered; if it fails, the
    page says so, and a file that waits opens then; after `unsaved` without a document on
    the page, it is read again and shown, with `strings.loadedAgain`. While a file opens or
    the document closes, the inputs are locked, and not after
    that, whatever the answer is. `arrived` opens the
    file; with the answer `unsaved` the document stays and the message is shown; `gone`
    changes nothing; `closeAsked` shows the message and answers `close_document(false)`.
    After `updating`, the message is shown, and `open_dropped` is called again with the same
    token once the update has failed, not before, and after the values if there are any; a
    token that comes meanwhile takes the place of the one that waits; one that comes during
    a save waits for its end; two `arrived` with one token open once; after `unsaved`, the
    same token works again. Open, close and a file from outside wait for the call of
    `set_values` in flight. `closed` clears the page. One existing assertion gets the new
    button (the Director's yes of 2026-12-29): the build that doesn't update itself has
    exactly the buttons to open a file and for the licences.
  - `open-test.test.mjs`: the sample PDF is passed to the second start of the first run and
    to the only start of the second run, and to no other; without `document ready` either
    run fails, also if an older one is in the log; a failed first run ends the test. Two
    existing tests change (the same yes): `command_does_nothing_on_macos_yet` becomes one
    that shows that the app gets the sample there and that a missing `document ready` fails,
    also by the exit code of the command itself, which takes a minute, on a Mac only; and
    `command_sets_the_exit_code` expects three starts and the new success line.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement. Components that the signing page has
  (`apps/signing-ui/src/fields/FieldControl.vue`, `layout.ts`) are copied
  and adapted, with a comment naming their source file (spec §7.2,
  question 5).
- [ ] **Step 4:** Run again. Expected: PASS. All checks, and
  `make desktop-start-test`. Then by hand with `tauri build --no-bundle`: open the
  sample PDF and a form with each kind, fill, place, save; keyboard only.
- [ ] **Step 5:** Risk review (`commands.rs`, though only a comment). **Commit**
  `feat(desktop): show, fill and place on the page`

### Task 11: The page: signature, seal and key settings

Spec §3 steps 4 to 6, §6.1, §7.1.

**Files:**
- Create: `src/sign/SignatureEditor.vue`, `Draw.vue`, `Type.vue`,
  `strokes.ts`, `image.ts`, `fonts.ts`, `fonts/` (the three `.woff2` files of
  `apps/signing-ui/src/adopt/fonts`, copied), `src/save/SaveDialog.vue`,
  `src/settings/SealKey.vue`, `src/parts/Confirm.vue`, and tests beside them
- Create: `src/sign/images.ts`, `src/parts/Modal.vue` (from `apps/signing-ui/src/parts`,
  adapted), and tests beside them
- Modify: `src/App.vue`, `src/UpdateNotice.vue`, `src/document/DocumentView.vue`,
  `FieldInput.vue`, `PlacedItem.vue` and `values.ts`, `strings.ts`, `api.ts` (comments),
  `style.css`, the tests of these (existing ones only as listed below), `index.html` only if
  the font loading needs it (the content policy doesn't change)
- Modify: `NOTICE`, item 13: its heading names the desktop app too, and it says that
  `apps/desktop/src/sign/fonts` has the same files. The app's package has the texts of both
  licences already (Task 2).

**Interfaces:**
- The editor is copied from `apps/signing-ui/src/adopt/` (`Draw.vue`,
  `Type.vue`, `strokes.ts`, `image.ts`, `fonts.ts`) and adapted: it ends in
  `set_signature(which, png)` instead of HTTP. `Upload.vue` isn't copied.
  When the image is `refused`, the app has none any more: the editor stays
  open and says so, and the page shows no signature. After `updating` the
  image is sent again as the values are (Task 10): once the update has failed,
  and nothing is saved before it is accepted.
- `SaveDialog`: "Save signed copy…"; with a key, a choice to seal and a
  passphrase field (`autocomplete="off"`, cleared after the call either
  way); the message of spec §6.3 that `/M` is the computer's clock. The errors of
  `sealKey` have messages of their own, because the same kind says something else
  here: `unusable` is a key that can't seal, `wrongPassphrase` asks to type it again,
  and `io` isn't a wrong passphrase. `noKey` says that the key is gone, `expired` and
  `notYetValid` name the certificate and the computer's clock, and `rsaNotSupported`
  says that only ECDSA keys on the curves P-256 and P-384 work. `badSeal` says that the sealed copy failed its check
  and that nothing was written. The choice to seal is also there when
  `seal_key()` calls the key `unusable`.
- `SealKey`: shows `seal_key()`; make (name, email, passphrase twice, at
  least 10 characters, the warning about unknown signers of spec §6.1),
  import, export, delete (asks first).
  - Making and importing also ask first when there is a key, also one that
    `seal_key()` calls `unusable`: the app replaces it for good, and the
    question says so and names the export.
  - The messages are per command, not per kind: `unusable` from an import is a file
    without a key that can seal.
  - `unusable` from `seal_key()` says only that the app can't read the
    certificate beside the key. The key itself can still work, and sealing with it
    writes the certificate again. So the page says that, still offers export and
    sealing, and doesn't push the person to delete or replace it.
  - An export without a key comes as the outcome `noKey`, or as the error of the
    same name if the key goes while the dialog is open. Both get the same message.
  - After `wrongPassphrase` from an import, the person chooses the file again: the
    app keeps no path. The message says so.
- `Images` (`src/sign/images.ts`) is to the two images what `values.ts` is to the values,
  but for the whole run, because they outlive a document. For each one it knows whether the
  app has an image (at first from `document()`), and it keeps the last PNG, to send it again
  and to show it.
  - One `set_signature` at a time, and the last image wins. Its `settled` and `readyToCopy`
    are waited for wherever those of the values are: before `open_document`, `open_dropped`,
    `close_document` and `save_copy`, and after `saved`. If the app lacks an image then that
    the document uses, the document is unsaved whatever `document()` says, as with values.
  - After `updating`, everything is locked as after `updating` from the values, and the
    image is sent again once the update has failed.
  - After `refused`, there is none, neither the new one nor the one before.
  - A page that was loaded again has no PNG, though the app can have the image. The first
    answer of `document()` with a document says so. The places that use it then show its
    name, as in Task 10, and the page says beside the buttons that the image from before is
    used, and that a new one can be made.
  - After a failure that isn't one of its errors, the app can still have the image before.
    So no copy is made until the new one is accepted, and the document is `isUnheard` as for
    values, if it uses the image.
  - A new image is a change of a document that uses it, as in the app: a placed item of that
    kind, or for the signature a signature field that is switched on. The document counts as
    unsaved then, and a copy that was begun before doesn't have it.
- The editor is a dialog of `App.vue`. It opens by the buttons "Signature…" and "Initials…",
  which are in `App.vue` too, outside `DocumentView.vue`, and only while a document is
  shown. It also opens after the person has placed such an item or switched on a signature
  field while the app has no image for it. Closing it changes nothing. The image is drawn in
  the places that use it.
- New props of `DocumentView.vue`, `FieldInput.vue`, `PlacedItem.vue` and `UpdateNotice.vue`
  are optional. Without them, these are as before this task, and so are their tests.
- `copy()` in `DocumentView.vue` always calls `saveCopy(id, false, null)` until now. It gets
  the choice and the passphrase from `SaveDialog`. Without a key there is no dialog of the
  page, and saving is as in Task 10. `App.vue` reads `seal_key()` when it is mounted, after
  each command for the key, and after each copy that was to be sealed. An error counts as
  `unusable`. So saving needs no further call.
- Until now, `explain()` shows `sealKey` and `badSeal` as `other`. That stays so for a copy
  without a seal, where neither can happen. The texts for them are for a copy that was to be
  sealed. `sealKey` keeps `SaveDialog` open, also if `seal_key()` finds no key any more: it
  then offers only a copy without a seal. Every other error closes it, and is then shown as
  in Task 10, because the page behind the dialog couldn't get the focus.
- `Confirm`: the one dialog for giving up unsaved work, and for deleting and replacing a
  key.
- **Questions about unsaved work.** `App.vue` has at most one question, and it knows what
  the person wanted: to end the app, to close the document, to open a file with the button,
  or the file of a token.
  - A question isn't part of `alone()`. That ends when the question is there, and each
    answer begins a new one. Else `busy` would hold back a `closeAsked` until the question
    is answered, and the question of the app's end could never take its place.
  - `Confirm` is modal, so nothing can be typed, placed or saved meanwhile. The document
    also gets to know of the question, and then takes no change, places nothing and saves
    nothing; and the buttons of `App.vue` do nothing. After "no", the focus is where it was.
  - The web view of macOS 12 can lack `showModal`. Then the page behind a dialog could still
    be used, and an input would show a text that no value has. So where it is missing, and
    only there, everything behind a dialog does nothing while any dialog of the page is open,
    this one, the editor, `SaveDialog` or a form for the key: the inputs of the document are
    disabled, its placed items and its toolbar are locked. For all buttons and switches,
    wherever they are, `Modal.vue` does it: only without `showModal`, and only while a dialog
    is open, a listener on the document stops and prevents each `click` outside the dialog
    before anything else gets it (`capture`). A key that presses a button is a `click` too. So
    the toolbar, "save anyway", "go back", the buttons of `App.vue` and of `SealKey.vue`, the
    notice of updates, the switch for automatic checks and `Licences` don't change for it.
    Only the copy that `SaveDialog` begins isn't stopped, so this isn't the `locked` that
    `write()` looks at.
  - Without `showModal`, nothing keeps the focus in the dialog either. So `Modal.vue` does it
    itself, only then: Tab on the last element that can have the focus goes to the first, and
    Shift+Tab on the first, or on the heading, to the last. If the focus is outside, the next
    Tab brings it back. If two dialogs are open for a moment, only the one that was opened
    last does all this, and the other one is behind it.
  - While any dialog is open, with `showModal` or without, nothing in `DocumentView.vue` moves
    the focus, or it would take it from the dialog: not the code in `onUpdated`, and not
    `focusEntry()`, which `explain()` calls when a copy has failed while the editor is open.
    What had the focus when the inputs were locked (`lockedOut`) is kept until the dialog is
    closed. The place that `explain()` names doesn't get the focus later either: the person
    is somewhere else by then. Where Task 10 marks it, it is marked.
  - What the page says while a dialog is open can't be heard. So the last such text is said
    again when the last dialog is closed, unless something newer is said in that step. After a
    "yes" nothing is said again: what follows says what has happened.
  - `strings.unsaved` is still said on the page, as in Task 10, and after "no" it stays.
  - While a question is there, `App.vue` begins nothing else: what comes from outside only
    changes the question. So an answer never meets a `busy` page. And while another dialog
    is open (the editor, `SaveDialog`, the forms for the key), no question comes: a file or
    the end of the app waits until that is closed, and the dialog says that it has to be
    closed first. So no dialog outlives its document.
  - Nobody gives up work that they can't see: if the page shows no document, it first reads
    `document()` and shows it (Task 10). If there is still none, it says so and doesn't ask.
    Only for the end of the app it asks all the same, and the question says that the
    document can't be shown. Else the app could never be ended.
  - Is there something to ask? After the last values and images have answered, there is if
    the document is `isUnheard`, or if `document()` says `unsaved`, or doesn't answer.
  - *Close*, by the button: if there is nothing to ask, `close_document(false)`, else the
    question. Yes → `close_document(true)`. No → nothing.
  - *Open*, by the button: `open_document()` asks the app itself, and on `unsaved` comes the
    question; if the document is `isUnheard`, the question comes first, because the app
    would open a file over the work. Yes → `close_document(true)`, then `open_document()`.
    The question says that the document is closed also if no other one is chosen then. No →
    nothing.
  - *A file* from outside: the same with `open_dropped(token)`. It is called before the
    question, so that nobody gives up work for a file that is `gone`. If the document is
    `isUnheard`, the values and images are sent again before that, as before a copy. Only if
    it is `isUnheard` still, the question comes first. `openArrived` forgets the token on
    `unsaved` until now. Now the question keeps it. Yes → `close_document(true)`, then
    `open_dropped(token)`. If that answers `updating`, the page waits as in Task 10 and asks
    no second time; if it answers `gone`, the page says `strings.openFailed`, because the
    work is gone for it. No → the token is forgotten.
  - *The end of the app*, after `closeAsked`: if there is nothing to ask,
    `close_document(false)`, which ends the app. Else the question comes first, and
    `close_document(false)` isn't called before it: the app would forget the wish, and a yes
    would then only close the document.
  - Yes to the end → `close_document(true)`, which ends the app. But the app forgets the
    wish when it accepts values, also some from before the wish that are sent again after an
    update. Then only the document is closed. So after `closed`, a file that waits is
    forgotten, and the page says that the document is closed, and that the window has to be
    closed once more if the app is still there. The same goes where a
    `closeAsked` had nothing to ask, and `close_document(false)` answers `closed`; but not
    for the button to close, after which a file that waits is opened.
  - No to the end → if the document is `isUnheard`, the values and images are sent again, as
    before a copy. Then `close_document(false)`, but only if `document()` says `unsaved`:
    else the app would end. After that call the app has forgotten the wish, and a file that
    waits is dealt with. If `document()` says that there is no unsaved work, or doesn't
    answer, nothing is called. If the values were sent again and accepted, the app has
    forgotten the wish all the same, and a file that waits is dealt with. Else the wish is
    left in the app (next point), a file that waits is forgotten, and the page says
    `strings.unsaved`.
  - The app remembers the wish until it accepts values, opens a document, or answers
    `unsaved` or `saving` to `close_document(false)`. Where the person has gone on without
    any of these, `App.vue` remembers that the wish may be left: after a "no" as above, after
    a failed copy without unsaved work (below), after a yes to the end that `saving` or an
    error answered, and after a `close_document(false)` that failed. Before the next
    `close_document` that isn't about the end (the button to close, or a "yes" to the button
    to open or to a file), it makes the app forget the wish. So closing a document doesn't
    end the app.
    - It reads `document()`. If that says `unsaved`, `close_document(false)` does it: the app
      answers `unsaved`, closes nothing and forgets the wish, also if it takes no values. It
      forgets it with `saving` too. Should it answer `closed`, because a copy from before the
      page was loaded again has just ended, nothing was unsaved any more, and that is dealt
      with as each `closed`.
    - If `document()` says that there is no unsaved work, that call would end the app. So
      then, and also if `document()` or that call failed, the values are sent again, also if
      the app has them. The app takes the same values as no work, but forgets the wish.
    - `values.ts` gets a function of its own for that, `sendAgain()`: it sends the values
      once and waits as `settled()` does. `readyToCopy()` sends nothing that the app has, and
      `resend()` is only for after `updating`.
    - For the button to close, it comes before the look whether there is something to ask.
    - The wish isn't left any more, and nothing extra is called, once the app has accepted
      values that were sent after `App.vue` noted it, has opened or closed a document, or has
      answered `unsaved` or `saving` to `close_document(false)`. An image doesn't count: the
      app remembers the wish then. Values that were already on their way don't count either,
      because they can have come before the wish. `values.ts` numbers its calls of
      `set_values` for that, and says the number of the last one that was sent and of the
      last one that was accepted.
    - A new `closeAsked` takes the place of the wish that was left: it is dealt with as
      above, and nothing is sent before its `close_document`.
    - Nothing is sent at once after a failed copy, because `the app doesn't end when the save
      failed for which that waited` expects no further call.
    - If the app doesn't take the values then either, the app ends with the document: a known
      limit, and nothing is lost that nobody was asked about. That is left only where the app
      takes no values and either knows of no unsaved work, or `document()` or
      `close_document(false)` has failed.
  - Yes doesn't go through `mayLeave()`: its rule that nothing is closed or opened while a
    document is `isUnheard` holds only where nobody was asked. Until this task, such work
    can only be left by ending the process.
  - If `close_document(true)` answers `saving`, or fails, the page says so, the document
    stays, nothing is opened, and a token is forgotten. That can be after the page was
    loaded again during a save.
  - Before `install_update`, the page waits for the last values and images. If the document
    is `isUnheard`, it says `strings.unsaved` and doesn't install.
  - Known limits: if a call has failed without one of its errors and the app knows of no
    unsaved work, the app ends without asking the page when the person closes the window,
    and an update that was already being downloaded then is installed. And a page that is
    loaded again while a wish is left gets `closeAsked` once more (`notice.rs`), because the
    app can't know that the person has said no. With unsaved work the question comes again.
    Without, the app ends. What only the page had is gone by then anyway.
  - If `close_document(false)` answers `unsaved` although there was nothing to ask, the page
    says `strings.unsaved` and asks nothing: something came between, and the app has
    forgotten the wish to end.
  - One question at a time. `closeAsked` goes first, whichever comes first: its question
    takes the place of any other. A file whose question it was waits, and one that comes
    meanwhile takes its place; after a no to the end, it is dealt with. Otherwise a yes to
    that file would end the app. A question about the button to open or to close isn't asked
    again. A second `closeAsked` during its own question changes nothing.
  - An `arrived` with the token that the question is about changes nothing. One with another
    token makes the question one about that file, also if it was about a button. After a no,
    each token counts as new.
- **While a copy is being saved**, no question comes: it waits until `save_copy` has
  answered. So a yes never meets `saving`, and never gives up work that the person did after
  it or that a failed save has left.
  - After `saved`, a `closeAsked` that waited is dealt with as above, with one difference:
    if there is something to ask because the person changed a value or an image after the
    last `closeAsked`, it is dropped, because they went on working. The page then does what
    it does after a "no" to the end, but goes on with a file only if the app has forgotten
    the wish.
  - After a copy that was cancelled, or that failed, the same. But after one that failed, an
    app without unsaved work doesn't end either: as in Task 10, `closeAsked` is dropped, or
    nobody could read that there is no copy. The wish may be left in the app then (above).
    If there is a question, about the end or a file, it also has the reason why the copy
    failed, because nothing outside a modal dialog is read out.

**Existing tests that change** (all in `App.test.ts`). The Director is asked before the task
begins; nothing else may change.
- `has no switch in a build that doesn't update itself` (on upstream main): the exact list
  of buttons gets those for a seal key: "Open PDF…", "Make a seal key…", "Import a seal
  key…", "Licences".
- `everything waits until the app has said what is open`: it expects `close_document(false)`
  and then `open_dropped`. With unsaved work, the question about the end comes first now. It
  expects no call until the "no", and these two after it.
- Only a "no" (one or two) is added, and every assertion stays: `after "unsaved" without a
  document on the page, it is read again` (before the focus is looked at and the copy is
  saved); `works again with the same token after "unsaved"` (before the second `arrived`);
  `the reason for a failed save is still there when it comes over unsaved work` (before the
  next file; it is one row of a table, and the other two rows, which get no question, stay as
  they are); `refused values are said beside it only until the app accepts some` (before the
  change that the app accepts); `work that the app may not know of stays, whatever is
  asked` (before the change that the app accepts).
- The answers of the mocked app get `seal_key`, and the helper `commands()`, which lists the
  calls about the document, leaves it out as it does `app_info` and `get_settings`.

- [ ] **Step 1: Write failing tests:**
  - `SignatureEditor.test.ts`: typed name gives a PNG call (the canvas is
    mocked, since happy-dom has none); drawing with no stroke is refused; a
    refused image keeps the editor open, and the one before isn't shown any
    more; after `updating`, the image is sent again only once the update has
    failed, and nothing is saved before that.
  - `SaveDialog.test.ts`: with a key, also an `unusable` one, the passphrase is sent once
    and cleared; an error of `sealKey` keeps the dialog open, and any other closes it;
    `unusable`, `wrongPassphrase`, `io`, `noKey`, `expired`, `notYetValid` and
    `rsaNotSupported` have the texts for sealing, and `badSeal` has its own; without a key
    there is no dialog (`DocumentView.test.ts`);
    it saves only after the last `set_values` and `set_signature` answered.
  - `SealKey.test.ts`: passphrase under 10 characters and two that differ
    are refused before the call; the warning is shown when making;
    delete asks first; make and import ask first when there is a key or
    `unusable`, "no" calls nothing, and without a key they don't ask; `unusable`
    still offers the export; `noKey` as outcome and as error shows one message.
  - `images.test.ts`: as `values.test.ts`: one call at a time and the last image wins; after
    `updating`, sent again only once the update has failed; after `refused`, none is kept;
    after a failure without a kind, no copy until it is accepted, and `isUnheard` only if
    the document uses the image.
  - `DocumentView.test.ts`: a new image makes a document unsaved only if it uses it, and
    also one that comes during a copy; after `saved`, one that never reached the app leaves
    the document unsaved; a copy waits for the image in flight; placing a signature without
    an image asks for the editor, and with one it doesn't; while a question is open, nothing
    changes, is placed or saved.
  - `App.test.ts`: with an image from before the page was loaded again, that is said, and
    placing a signature doesn't open the editor.
  - `UpdateNotice.test.ts`: nothing is installed while the app may lack work.
  - `Modal.test.ts`: without `showModal`, Tab and Shift+Tab stay in the dialog, also from its
    heading and from outside, and a click outside it presses no button and turns no switch.
    With two, only the last one that was opened can be used, and after it the other. Once all
    are closed, the page works again. With `showModal`, `Modal.vue` leaves both to the browser.
  - `values.test.ts`: the numbers of the last call that was sent and of the last that was
    accepted, also when an earlier one is refused, and while one is on its way.
  - `App.test.ts`, for each of the four things that the person can want:
    - "yes" gives the work up and does it, also when the document is `isUnheard`; "no" keeps
      the document and its inputs. The calls and their order are as above:
      `close_document(true)` after `closeAsked` with no `close_document(false)` before it.
      After "no" to the end when the document is `isUnheard`, the values are sent again: if
      they are accepted, a yes to the file that waited opens it. If they aren't and
      `document()` says `unsaved`, `close_document(false)` is called, and the file is asked
      about. If they aren't and it says that there is no unsaved work, there is no
      `close_document` at all, and the file is forgotten. If they are accepted and there is
      no unsaved work, there is no `close_document` either, and the file is opened. All four
      are tested.
    - Where the wish may be left in the app (after such a "no" without unsaved work, after a
      failed copy without it, after a yes to the end that `saving` or an error answered, after
      a `close_document(false)` that failed, and after a "no" when `document()` didn't
      answer), the app forgets it before the next `close_document` for something else. Each
      of these five is tested with the button to close, and one of them with a "yes" to a file
      and with a "yes" to the button to open. If `document()` says `unsaved`,
      `close_document(false)` comes before `close_document(true)`, and no values are sent; if
      it doesn't, or if that call fails, the values are sent, and then comes the call that the
      person wanted.
    - Nothing extra is called without a wish that is left, nor after one that is over: once
      values that were sent later are accepted, once a document was opened, and when a new
      `closeAsked` has come. An image that is accepted doesn't end it.
    - For a file while the document is `isUnheard`, the values go first: if they are
      accepted, or refused with a kind, `open_dropped` comes before the question, and `gone`
      asks nothing; if the document is `isUnheard` still, the question comes first.
    - Without `showModal`, while a question or another dialog is open, the inputs of the
      document are disabled, a placed item doesn't move by its keys, and these do nothing: the
      button to close, "save anyway", "go back", the buttons for a seal key, the button to
      install, the switch for automatic checks and `Licences`. The focus is in the dialog,
      and after it where it was. `SaveDialog` still saves. With `showModal`, the inputs aren't
      disabled.
    - A copy that fails while the editor is open marks the place and leaves the focus in the
      editor, and why it failed is said again once the editor is closed.
    - After "yes" to the end, `closed` is said on the page, and a file that waited isn't
      opened. After "yes", `saving` and an error leave the document, and nothing is opened.
    - Without a document on the page, it is read and shown before the question; if that
      fails, only the end of the app is asked about.
    - The same token again asks only once, also after "yes" while the file is being opened;
      after "no", it asks again. Another token is the one that "yes" opens. `updating` after
      "yes" opens the file once the update has failed, without a second question. `gone`
      before the question asks nothing, and after "yes" it is said.
    - `closeAsked` during each of the other questions takes its place; the file comes after
      the "no", and the buttons' questions don't. A file that comes during the question
      about the end waits. While the editor or `SaveDialog` is open, both wait.
    - During a save nothing is asked. After `saved` without unsaved work the app ends
      without a question. After a cancelled save it asks if there is unsaved work, and after
      a failed one too, with the reason in the dialog. A change after the last `closeAsked`,
      a value or an image, drops its question and calls `close_document(false)`, but not if
      the app has no unsaved work. A question about a file is still asked.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run again. Expected: PASS. By hand, with the network
  switched off: open, fill, sign, save without a key; make a key, seal a
  copy, open it in a PDF viewer at hand; keyboard only; contrast checked
  against WCAG 2.2 AA as 4.1 does.
- [ ] **Step 5:** Risk review (passphrases, the seal key, questions about unsaved work,
  `NOTICE`).
  **Commit** `feat(desktop): sign, seal and manage the seal key on the page`

### Task 12: Error reports without content

Spec §8 point 4.

**Files:**
- Modify: `src/api.ts`, `src/main.ts`, `App.test.ts` (or a new
  `api.test.ts`)

**Interfaces:**
- `reportError(error: unknown, where: string)`: sends
  `page_error("<kind> at <file>:<line>:<column>")`. `kind` is the
  constructor name (`Error`, `TypeError`, …) or `"unknown"`; the place is
  taken from the first stack frame that points into the app's bundle
  (`/assets/…`), file name only; none → `where`, a
  name from the code, such as the command. The message is never sent.
- A `securitypolicyviolation` sends `"csp <effectiveDirective>"` only.
- Unhandled rejections go through `reportError`.
- `page_error` in Rust and its tests don't change.

- [ ] **Step 1: Write failing tests:** an `Error("secret-text")`, a
  `TypeError` and a thrown string each send no `secret-text`; the kind and
  place are as above; a policy violation sends its directive only.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run again. Expected: PASS. `make desktop-lint`,
  `make desktop-test`.
- [ ] **Step 5: Commit** `fix(desktop): report page errors without their text`

### Task 13: Documentation and the pyHanko check

**Files:**
- Modify: `apps/desktop/README.md`, `src-tauri/tauri.conf.json`
  (`longDescription`), `README.md` (the desktop section; not `CHANGELOG.md`,
  which is for the server only, as its first lines say), `docs/compat/matrix.md` only if it
  lists the desktop app
- Create: none

- [ ] **Step 1:** Document: what the app does offline; that the saved copy
  can't be filled again; the seal key (self-signed means unknown signer; the
  passphrase is not recoverable; export is the backup); the worker and its
  limits per system, and that Windows has a deadline only. `longDescription`
  in `tauri.conf.json` no longer says that the app can't open or sign
  documents.
- [ ] **Step 2: pyHanko, by hand.** With a key made in the app, seal a copy
  of the sample PDF (`tauri build --no-bundle`, by hand, or a test with
  `#[ignore = "by hand: pyHanko"]` that writes the copy to a folder named
  on its command line). Then run pyHanko from the image of
  `tests/validators/pyhanko/` (`tests/validators/image.sh pyhanko`), with
  the self-signed certificate as the trust root, and the command
  `tests/validators/validate.sh` uses for B-B. Expected: the signature is
  intact and valid, level B-B. Record the command and its output for the
  pull request. If the image isn't on the machine, ask first (see "Before
  starting").
- [ ] **Step 3:** All checks.
- [ ] **Step 4: Commit** `docs(desktop): offline fill and sign`

## Done when

| Spec §1.1 | Shown by |
|---|---|
| Open, fill, sign, save flattened, with or without a key, with no network | Tasks 4 to 8, 10, 11; by hand with the network off (Task 11 Step 4) |
| Open from the app, a drop, the file manager, the command line | Tasks 5, 9, and 10 for the page's part; the command line by `open-test.mjs`, of the first start and of a second one |
| No form fields left; looks as shown; pyHanko B-B | Tasks 4, 6, 13 |
| A hostile PDF ends only a worker | Task 3 (`a_panic_is_crashed`, `a_killed_worker_is_crashed_and_the_next_works`), Task 4 |
| The four points of 4.1 §1.3 | Tasks 5 (`may_close`), 9 (file manager; second start, on Linux and Windows by `open-test.mjs` once Task 10 gives it a file, with the exceptions of spec §8 point 2), 12 (errors) |

The pull request lists what was never run: macOS and Windows outside CI,
real installation of the file association on macOS and Windows, opening from the
file manager on Linux, a drop on a real window, the window coming to the front, and any
question of spec §10 still open. It names each new crate with its licence and
reason, the test of Task 1 added to `make test`, and how the spec and this
plan were made and reviewed.
