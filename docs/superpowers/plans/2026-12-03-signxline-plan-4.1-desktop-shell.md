# Plan 4.1 — Desktop Shell and Packaging Implementation Plan

> **For whoever implements this:** work task by task, in order. Each task is
> one commit. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** the app `apps/desktop`, which:
- starts on Linux, macOS and Windows and shows what it is
- updates itself on macOS and Windows, and reports a new version on Linux
- is packaged for the three platforms by CI
- has release workflows that sign, notarise, draft and go live, and that
  refuse to run without the maintainer's keys

**Architecture:** a Tauri 2 app in a Cargo workspace of its own. Rust does
everything that matters. The Vue page displays state and calls a fixed list of
commands (spec §4.3). The release logic is in Node scripts with tests, and the
workflows only call them (spec §2 to §4, §7).

**Tech Stack:** Rust 1.98.0 from the root's `rust-toolchain.toml`; `tauri`
2.13, `tauri-build` 2.8, `tauri-plugin-updater` `~2.14`, `tauri-plugin-opener`
2; Node 22.12 or later; Vue 3.5, Vite 8, TypeScript, `vue-tsc` 3, `vitest` 5,
`happy-dom` 21.

**Spec:** `docs/superpowers/specs/2026-12-03-signxline-plan-4.1-desktop-shell-design.md`.
"Spec §n" below refers to it. The spec wins where this plan and it differ.

## Before starting

- **Open questions.** Spec §9 has eight. Work goes on with the assumed answers.
  Questions 1 (WebKitGTK) and 2 (`target-lexicon`) must be answered before the
  pull request can merge. Until question 2 is answered, `make desktop-deny`
  fails for exactly that crate, and the pull request says so.
- **On Linux:** `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `librsvg2-dev`,
  `pkg-config`, `build-essential`, `xvfb`, and Node 22.12 or later.
- **CI trials** (Tasks 8 to 10) run on a throwaway branch of the fork,
  `desktop-ci-trial`, whose workflows also start on a push. It is never merged.
  The item's branch gets only the finished state, as one commit per task.
  Nothing is force-pushed. The first push of each branch needs the go-ahead of
  the fork's owner.
- **What only CI can show:** everything on macOS and Windows. A task isn't
  finished there before CI has run it. Tasks 1 to 7 are finished on Linux, and
  Task 8 is the first to run on the other two.

## Global Constraints

- `CLEAN_ROOM.md` applies to every Rust and npm package. A licence that isn't
  in its list stops the task. No exception is added without the maintainer's
  answer.
- Nothing outside `apps/desktop` changes, except the root `Cargo.toml`
  (`exclude`), `Makefile`, `.gitignore`, `NOTICE`, `README.md`,
  `CONTRIBUTING.md`, the three new workflows and `docs/`.
- `make lint`, `make deny` and `make test` behave as before. They never need
  Node, GTK or WebKitGTK.
- No real key, certificate or password is in the repository, a test, a log or
  a command line. Tests make their own keys when they run.
- The app has `#![forbid(unsafe_code)]`.
- No log line contains a file name, a document's content, or an address other
  than the fixed ones.
- Text for users is in `src/strings.ts` only.
- The release scripts use Node's own modules only, no package.
- Every commit is signed off. Before each one, `make lint`, `make deny` and
  `make test` pass, and `make desktop-lint` and `make desktop-test` too.

## Review Focus

1. **A build that updates itself when it shouldn't,** or takes updates from
   somewhere else. Task 4 adds `no_updater_without_release_config`. Task 10
   checks the merged release configuration.
2. **A check that passes because something else failed.** Every refusal in the
   update test names its expected error (Task 9).
3. **The page reaching more than the listed commands.** Task 3 adds
   `capability_is_exactly_the_commands`.
4. **A release that strands installed apps:** a changed key, a wrong entry in
   `latest.json`, a signature without a version (Tasks 6 and 10).
5. **A workflow job with more rights or secrets than spec §7.2 gives it.**
   Task 10 adds a test that reads the workflow files.

---

### Task 1: Workspace, page and licence checks

**Files:**
- Modify: `Cargo.toml` (`exclude = ["spikes", "apps/desktop"]`), `Makefile`,
  `.gitignore` (`apps/desktop/node_modules/`, `apps/desktop/dist/`,
  `apps/desktop/src-tauri/target/`, `apps/desktop/src-tauri/gen/`)
- Create in `apps/desktop`: `package.json`, `package-lock.json`,
  `vite.config.ts`, `tsconfig.json`, `index.html`, `src/main.ts`,
  `src/App.vue`, `src/strings.ts`, `release/npm-licences.mjs`
- Create in `apps/desktop/src-tauri`: `Cargo.toml`, `Cargo.lock`, `deny.toml`,
  `build.rs`, `tauri.conf.json`, `src/main.rs`, `src/lib.rs`, `icons/`
- Test: `release/npm-licences.test.mjs`, `src/App.test.ts`

**Interfaces:**
- `node release/npm-licences.mjs <package-lock.json>`: exit code 0, or 1 with
  one line per rejected package
- `make desktop-lint`: `cargo fmt --check`, `cargo clippy --all-targets
  -- -D warnings`, `vue-tsc --noEmit`
- `make desktop-test`: installs the npm packages if needed, then `cargo test`,
  `vitest run`, `node --test release/*.test.mjs`
- `make desktop-deny`: `cargo deny check` in `src-tauri`, and the npm check
- `make desktop-dev`: `tauri dev`

Details:
- `deny.toml` is the root file with `targets` set to the four shipped ones
  (spec §6). Everything else is the same, and a comment says so.
- `package.json` has `"private": true`, `"engines": {"node": ">=22.12"}`, exact
  versions, and no install scripts. The targets run `npm ci --ignore-scripts`
  when `package-lock.json` is newer than `node_modules`.
- If `vue-tsc` doesn't work with the newest TypeScript, use the newest major
  version that works, and say in the commit message which and why.
- A simple icon comes with this task, because Tauri doesn't build without one.
  Its source is `icons/icon.svg`: a plain geometric mark, drawn for this plan.
  `tauri icon` makes the other sizes.

- [ ] **Step 1: Write failing tests** for the licence script, on small lock
  files written in the test:
  - `accepts_the_listed_licences`: each one of `CLEAN_ROOM.md`, `MIT OR
    GPL-3.0` (one side is enough), `(MIT AND Zlib)`
  - `rejects_what_is_not_listed`: `BlueOak-1.0.0`, `GPL-3.0`, `MIT AND
    GPL-3.0`, `Apache-2.0 WITH LLVM-exception`
  - `rejects_a_missing_or_unreadable_licence`: none, an object, `SEE LICENSE
    IN x`, `UNLICENSED`
  - `counts_dev_and_optional_packages`
  - `skips_only_the_root_package`
- [ ] **Step 2:** Run `node --test release/*.test.mjs`. Expected: FAIL.
- [ ] **Step 3:** Implement the script. Make the workspace and a page that
  shows the product name from `strings.ts`. `App.test.ts` mounts it with
  Vue's `createApp` in happy-dom and finds the name.
- [ ] **Step 4:** Run the script on the real lock file. Expected: PASS. A
  rejected package stops the task: find a replacement, or ask.
- [ ] **Step 5:** Run `make desktop-deny`. Expected: the only error is
  `target-lexicon` (spec §9, question 2).
- [ ] **Step 6:** Run `cargo metadata --no-deps` at the root. Expected:
  nothing of `apps/desktop` in it. Run `make desktop-dev`. Expected: a window
  with the name.
- [ ] **Step 7: Commit** `feat(desktop): Tauri app skeleton with licence checks`

### Task 2: Settings and log

**Files:**
- Create: `src-tauri/src/settings.rs`, `src-tauri/src/log.rs`
- Modify: `src-tauri/src/lib.rs`

**Interfaces:**
- `Settings { auto_check: bool, last_auto_check: Option<OffsetDateTime>,
  update_started: Option<String> }`, with `auto_check` true by default
- `SettingsStore::open(dir: &Path) -> SettingsStore`, which never fails
- `SettingsStore::get(&self) -> Settings` and
  `update(&self, f: impl FnOnce(&mut Settings)) -> io::Result<()>`
- `log::init(dir: &Path)`: a `tracing` writer with one previous file

- [ ] **Step 1: Write failing tests** *(unit, with `tempfile`)*.
  - `missing_file_is_defaults`
  - `saved_settings_are_read_back`
  - `unknown_fields_are_ignored` and `missing_fields_are_defaults`, so that an
    older and a newer version can read each other's file
  - `damaged_file_is_kept_and_defaults_are_used`: the file is renamed to
    `settings.json.bad`, with its content
  - `failed_write_leaves_the_old_file`: the folder is made read-only (Unix)
  - `log_is_limited`: after 3 MB of lines there are two files, each at most
    1 MB plus one line
  - `log_continues_an_existing_file`
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement. A write goes to a temporary file in the same
  folder, is synced, and then renamed.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5: Commit** `feat(desktop): settings and log file`

### Task 3: Commands and what the page may do

**Files:**
- Create: `src-tauri/src/commands.rs`, `src-tauri/capabilities/main.json`,
  `src/api.ts`
- Modify: `build.rs`, `tauri.conf.json`, `src-tauri/src/lib.rs`, `src/App.vue`
- Test: `src-tauri/tests/security.rs`, `src/App.test.ts`

**Interfaces:**
- The commands of spec §4.3 except the update ones and `licences`:
  `page_ready`, `page_error`, `app_info`, `get_settings`, `set_auto_check`,
  `open_download_page`
- `AppInfo { version: String, platform: Platform, updates: UpdateMode }` with
  `UpdateMode::{InPlace, Notice, Off}`. Until Task 4 it is always `Off`.
- `src/api.ts`: one typed function per command, the only file that imports
  `@tauri-apps/api`
- `pub(crate) const DOWNLOAD_PAGE: &str`, the address of the `desktop-stable`
  release
- `pub(crate) fn navigation_allowed(url: &Url) -> bool`

Details:
- The version comes from `package_info().version`, not `CARGO_PKG_VERSION`,
  because the configuration can set it (Task 9).
- The page reports every `securitypolicyviolation`, uncaught error and
  unhandled rejection with `page_error`, which logs at level `ERROR`. Its text
  is cut to 500 characters, and at most 20 are logged per start.
- `build.rs` lists the commands in `AppManifest::commands`. Without it, Tauri
  lets every local page call every command.
- `open_download_page` calls the opener from Rust. The opener's own commands
  aren't granted to the page.
- The window is made in Rust, so that it has the navigation handler and a
  handler that refuses new windows.

- [ ] **Step 1: Write failing tests.**
  - `capability_is_exactly_the_commands`: the permissions in `main.json` are
    the app's `allow-…` ones, one for each command in `build.rs`, and nothing
    else. There is one window and no remote address.
  - `there_is_one_capability_file`
  - `policy_is_strict`: `tauri.conf.json` has a content security policy with
    `default-src 'self'`, and without `unsafe-inline`, `unsafe-eval`, `*` or an
    address other than Tauri's own for messages. `withGlobalTauri` isn't on.
  - `navigation_stays_in_the_app` *(unit)*: the app's own address on each
    platform is allowed; `https://example.com`, `file:///`, `javascript:` and
    `data:` aren't
  - With Tauri's mock runtime and the **real** `generate_context!()`. The
    ready-made `mock_context` has no permissions and a fixed version, so it
    would prove nothing:
    - `every_listed_command_is_allowed`: each one answers in the window `main`
    - `commands_answer`: `set_auto_check(false)` is in `get_settings`, and
      `app_info` has the version that the test put into the context (9.8.7)
    - `other_window_is_refused`: the same commands from a window with another
      label
    - `plugin_commands_are_refused`: `plugin:opener|open_url`,
      `plugin:updater|check` and `plugin:event|listen`
  - `page_errors_are_limited` *(unit)*
  - In `App.test.ts`: version and switch are shown; the switch calls
    `set_auto_check`; `page_ready` is called once, after mounting; an error from
    a command is shown
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement. `page_ready` logs `page ready`.
- [ ] **Step 4:** Run again. Expected: PASS. Then `tauri build --no-bundle`
  and start the result. Expected: `page ready` and no `ERROR` in the log. Let
  the page add an inline script while it runs, call `eval`, go to another
  address and open a window, and start it again. Expected: errors about the
  policy, and the page is still there. An inline script in `index.html` proves
  nothing, because Tauri allows those by their hash when it builds.
  `make desktop-dev` can't show this, because Vite serves the page there.
- [ ] **Step 5: Commit** `feat(desktop): commands, permissions and content policy`

### Task 4: Checking for updates and installing them

**Files:**
- Create: `src-tauri/src/update.rs`, `src-tauri/tauri.release.conf.json`
- Modify: `src-tauri/src/commands.rs`, `lib.rs`, `build.rs`,
  `capabilities/main.json`
- Test: unit tests in `src-tauri/src/update.rs`

**Interfaces:**
- `check_for_update() -> Option<UpdateInfo { version, notes }>`,
  `install_update(version)` and `get_update_state() -> UpdateState`
- `UpdateState`: idle, available, downloading with a percentage, failed,
  unfinished. The page asks for it once a second. It can't be an event:
  listening needs a permission for a plugin, and the page has none.
- `pub(crate) async fn auto_check_loop(clock, first: Duration, every: Duration,
  …)`: looks at `due` 5 seconds after the start and then every hour
- `pub(crate) fn due(now, last: Option<OffsetDateTime>, auto: bool) -> bool`.
  A `last` in the future counts as due, or a wrong clock would stop the checks.
- `pub(crate) fn unfinished(started: Option<&str>, running: &Version) -> bool`
- `pub(crate) fn mode(config: &Config, os: Os) -> UpdateMode`
- `pub(crate) fn may_close() -> bool`, true in this plan
- `UpdateError`, with one variant for each text the user can see: `Offline`,
  `BadSignature`, `TooLarge`, `Insecure`, `Busy`, `InstallFailed`,
  `AppMoved(PathBuf)` for macOS (spec §5.2), `Other`
- `pub(crate) fn file_address_allowed(url: &Url) -> bool`: HTTPS only

Details:
- `tauri.release.conf.json` has the address, an empty `pubkey`,
  `requireSignedVersion: true`, and the Windows `signCommand`. It has no
  `dangerous…` option and no `allowDowngrades`.
- `mode` is `Off` when the configuration has no updater or its key is empty.
  Then the plugin isn't registered.
- The HTTP client gets `https_only(true)` through `configure_client`. The
  check has 30 seconds, and the download 30 minutes, set on the `Update` again.
- The address of the update file goes through `file_address_allowed` before the
  download, so that the user gets `Insecure` and not a general network error.
- Size: the progress callback adds up the bytes and signals past 300 MB. The
  download future is raced against that signal and dropped.
- Only one check or installation runs at a time. A second one is `Busy`.
- `install_update` refuses on Linux, whatever the page asks.

- [ ] **Step 1: Write failing tests** *(unit)*.
  - `due_after_a_day`: never checked, 23 h 59 min, 24 h, switched off, and a
    last check in the future
  - `failed_check_counts`: after a check that fails, `last_auto_check` is set
  - `manual_check_does_not_move_the_automatic_one`
  - `unfinished_only_when_lower`: started 0.2.0 and running 0.1.0 is
    unfinished; running 0.2.0 or 0.3.0 isn't; nor is an unreadable version
  - `started_is_cleared_at_start`
  - `no_updater_without_release_config`: `tauri.conf.json` alone, and merged
    with an empty key, give `Off`; with a key, `InPlace` on macOS and Windows
    and `Notice` on Linux
  - `release_config_is_strict`: the rules of the first detail above
  - `file_address_must_be_https`: the function alone
  - `http_manifest_is_refused`: the client, against a local server that counts
    requests. The error comes and the count is 0.
  - For the loop, with paused time and a check that is counted:
    `first_look_is_after_the_start`, `looks_again_after_an_hour`,
    `checks_again_after_a_day`, `switching_off_stops_it_while_it_runs`
  - `automatic_failure_is_only_logged` and `manual_failure_is_shown`
  - Against a local server, with the HTTPS rule off. Keys and signatures come
    from the locked Tauri command line (`signer generate --ci`, `signer sign`),
    so `cargo test` needs the npm packages. It fails and says so without them.
    `newer_version_is_found`, `same_and_older_are_not`,
    `too_large_is_stopped` (the limit is a parameter, and the server never
    ends the file), `slow_server_times_out` (as a parameter too),
    `changed_file_is_bad_signature`, `signature_without_version_is_refused`
  - `install_is_refused_on_linux`
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement in the order of spec §5.2: download and verify,
  `may_close`, save *started*, install. If the installation returns an error,
  clear *started*.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5: Commit** `feat(desktop): check for updates and install them`

### Task 5: The update notice

**Files:**
- Create: `src/UpdateNotice.vue`, `src/style.css`
- Modify: `src/App.vue`, `src/strings.ts`, `src/api.ts`
- Test: `src/UpdateNotice.test.ts`

- [ ] **Step 1: Write failing tests.**
  - One for each state: off, up to date, available in place, available as a
    notice, downloading, each error of `UpdateError`, and unfinished
  - `notes_are_plain_text`: notes with `<img onerror>` show as text, and no
    element is made
  - `install_is_pressed_once`: the button is disabled while it runs
  - `linux_offers_the_download_page`: there is no install button
  - `notice_is_announced`: it is in a live region that exists before the text
  - `keyboard_reaches_everything`: only native buttons and inputs, each with a
    name
  - `strings_are_in_one_file`: no text between tags in the `.vue` files, except
    from `strings.ts`
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement. Colours are CSS variables for light and dark.
  Contrast is at least 4.5:1. Calculate it for each pair and write the numbers
  in a comment in `style.css`.
- [ ] **Step 4:** Run again. Expected: PASS. Look at both themes in
  `make desktop-dev`, and at the window at its smallest size and 200% text.
- [ ] **Step 5: Commit** `feat(desktop): update notice`

### Task 6: Release scripts

**Files:**
- Create in `apps/desktop/release`: `lib/minisign.mjs`, `verify.mjs`,
  `manifest.mjs`, `check-tag.mjs`, `pack-macos.sh`, `check-archive.mjs`,
  `check-config.mjs`
- Test: one `*.test.mjs` beside each

**Interfaces:**
- `verify.mjs --pubkey <string> --version <v> <file>...`: checks `<file>.sig`
  for each file. It uses Ed25519 and BLAKE2b-512 from `node:crypto`.
- `manifest.mjs --version <v> --notes <file> --base-url <url> --dir <dir>`:
  writes `latest.json` with the four entries of spec §7.2, and `SHA256SUMS`
- `manifest.mjs --check <latest.json> …`: the published manifest is exactly
  what the published files give, apart from the date and the notes
- `check-tag.mjs <tag>`: the tag is `desktop-v` plus the version in
  `src-tauri/Cargo.toml`
- `pack-macos.sh <signxline.app> <out.app.tar.gz>` and
  `check-archive.mjs <file> [<signxline.app>]`: every entry starts with
  `signxline.app/`, and none has a part that starts with `._` or is `..`.
  There are only files and folders, with the rights they need. With the app,
  the archive has all of it and nothing else
- `check-config.mjs`: the base, packaging (Task 7) and release configurations,
  merged as Tauri does, follow the rules of Task 4 and have a key

What `verify.mjs` checks, in this order: the algorithm is the one with a hash
(`ED`), the key number is the public key's, the signature of the file, the
signature of the comment, and the version in the comment is `--version`.

- [ ] **Step 1: Write failing tests.** The keys and signatures come from the
  locked `tauri signer generate --ci` and `tauri signer sign` at test time, so
  the format is the real one.
  - `real_signature_is_accepted`
  - Each alone is refused: one changed byte in the file, another key, a
    changed comment, no version, another version, no signature file, an empty
    file list
  - `manifest_has_the_four_entries`: both macOS entries have one address, and
    all addresses start with the base
  - `manifest_needs_every_file`: one missing file is an error
  - `manifest_check_finds_each_change`: the version, an address and a
    signature, each alone
  - `tag_must_match`: `desktop-v0.1.0` passes for 0.1.0; `v0.1.0`,
    `desktop-v0.1.1` and `desktop-v0.1.0-rc1` don't
  - `archive_with_a_dot_folder_is_refused`, `…_with_apple_files_…`,
    `…_with_a_parent_path_…`
  - `config_rules`: each rule, broken alone
- [ ] **Step 2:** Run `node --test release/*.test.mjs`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run again. Expected: PASS. Also give the same files and
  signatures to the script and to the updater plugin, in a Rust test of the
  app. Both must accept and refuse the same ones.
- [ ] **Step 5: Commit** `feat(desktop): release scripts with signature checks`

### Task 7: Packages and licence texts

**Files:**
- Create: `apps/desktop/release/notices.mjs`, `release/licence-texts/`,
  `src-tauri/about.toml`, `release/clean-deb.mjs`, `release/start-test.mjs`,
  `src-tauri/tauri.package.conf.json`
- Modify: `tauri.conf.json` (bundle section), `vite.config.ts`, `Makefile`
  (`desktop-package`, `desktop-start-test`), `NOTICE`, `check-config.mjs`
- Test: one `*.test.mjs` beside each script

**Interfaces:**
- `vite.config.ts`: each build of the page writes the names of its modules to
  `src-tauri/gen/page-modules.json`
- `notices.mjs`: writes `THIRD-PARTY.txt` from the JSON of `cargo about` and
  from the npm packages in the built page, and copies the notices of Rust's
  standard library to `RUST-STANDARD-LIBRARY.html`. Both are in
  `src-tauri/gen`. It fails if a package has no text for its licence.
- `clean-deb.mjs <file.deb>`: removes the GStreamer library that Tauri's bundler
  puts into each `.deb`, and fails unless the package then has exactly the files
  it should have
- `start-test.mjs <executable>`: starts it, waits up to 60 s for `page ready`
  in the log, waits 5 s more, ends it, and fails on any line with level `ERROR`.
  It reads only what was added to the log since the start, and deletes nothing,
  so it is safe on a developer's computer.

Details:
- Bundle targets: `deb`; `app` and `dmg`; `nsis` for the current user, with
  WebView2 mode `downloadBootstrapper`. `createUpdaterArtifacts` is off.
- Both files are bundle resources in `tauri.package.conf.json` and not in
  `tauri.conf.json`. Tauri's build script fails when a resource is missing, so
  every plain `cargo test` would need them. All packages are built with this
  second file: Tasks 7 to 10.
- Some crates come without their licence text. `licence-texts/` has it, and a
  table in `notices.mjs` has the addresses. An entry that no crate needs any more
  is an error.
- Notices that are only in a subfolder or in a comment of the source code are
  collected too. `cargo about` finds few of them.
- `about.toml` leaves out build and test dependencies, which aren't in the app,
  and names the four targets.
- macOS: `minimumSystemVersion` 12.0, hardened runtime, target
  `universal-apple-darwin`.
- The npm packages in the page come from Vite's module list and not from
  `package.json`, so tools aren't listed.
- The app's window gets a link "Licences" that shows the file. It is read
  from Rust by the command `licences()`. A build without the file says so.

- [ ] **Step 1: Write failing tests.**
  - `page_packages_are_listed`: `vue` is in the result, `vitest` isn't
  - `missing_text_is_an_error`
  - `licences_without_the_file` *(unit, Rust)*: a message, not an error
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `make desktop-package` on Linux. Expected: one `.deb`.
  `dpkg-deb -I` shows the dependencies on `libdbus-1-3`, `libwebkit2gtk-4.1-0`
  and `libgtk-3-0`. `dpkg-deb -c` shows no shared library. `THIRD-PARTY.txt` and
  `RUST-STANDARD-LIBRARY.html` are in it.
- [ ] **Step 5:** Run `xvfb-run node release/start-test.mjs` on the built
  executable. Expected: PASS. Run it on a build whose page throws before it is
  ready, and on one that throws just after. Expected: FAIL for both.
- [ ] **Step 6: Commit** `feat(desktop): packages, licence texts and a start test`

### Task 8: CI on three platforms

**Files:**
- Create: `.github/workflows/desktop.yml`,
  `apps/desktop/release/check-node.mjs` with its test,
  `src-tauri/tauri.ad-hoc.conf.json`

| Job | Runner | Does |
|---|---|---|
| `checks` | `ubuntu-22.04` | `make desktop-lint desktop-test`, under `xvfb` |
| `deny` | `ubuntu-22.04` | `make desktop-deny` |
| `package` | `ubuntu-22.04`, `macos-latest`, `windows-latest` | The unit tests, the packages, the start test |

Details:
- Paths as in spec §7.2. `permissions: contents: read`. No secrets, and nothing
  is uploaded.
- Actions: `actions/checkout@v4` only. The job fails with a clear message if
  the runner's Node is older than `engines` says.
- `tests/security.rs` runs on Linux only. The unit tests run on all three, also
  those with the mock runtime. Tauri's manifest isn't linked into test programs,
  but they start on Windows without it.
- Every job checks the lock file before anything could change it.
- The licence texts must be in the installed app. The start test doesn't read
  them.
- `cargo-deny` and `cargo-about` are installed with `cargo install --locked`
  and a fixed version. `cargo-about` needs `--features cli`.
- macOS is signed ad hoc (`signingIdentity` `-`), through a configuration file
  that only this workflow uses. Apple Silicon doesn't start unsigned apps.
- The start test runs on the app from the package: installed on Linux and
  Windows, copied from the `.dmg` on macOS.

- [ ] **Step 1:** Write the workflow.
- [ ] **Step 2:** Run it on the trial branch. Expected: `checks` and `package`
  pass on all runners. `deny` fails for `target-lexicon` only, until question 2
  is answered.
- [ ] **Step 3:** Break the page on purpose on the trial branch. Expected: the
  start test fails on all three.
- [ ] **Step 4: Commit** `ci: build, package and start the desktop app`

### Task 9: The update test

**Files:**
- Create: `apps/desktop/release/update-test.mjs`,
  `src-tauri/tauri.update-test.conf.json`
- Modify: `src-tauri/Cargo.toml` (feature `update-test`),
  `src-tauri/src/update.rs`, `.github/workflows/desktop.yml`

**Interfaces:**
- Feature `update-test`: the HTTPS rule is off, the app checks at once and
  installs without a click, and it logs `signxline-update-test-mode` (the
  marker) and the running version. Every refusal logs the `UpdateError` and
  the plugin's error in their `Debug` form. The display texts don't have the
  names that the test looks for.
- `update-test.mjs`: the whole test of spec §8 for the platform it runs on

Steps of the script: make a key; build and package 0.1.0 and 0.1.1 with the
feature, the packaging and test configurations and that key. The version of
the second comes from `--config '{"version":"0.1.1"}'`. Then pack and sign
with the scripts of Task 6; then run each case in a fresh installation of
0.1.0, with a server on `127.0.0.1` at a free port.

| Case | Served | Expected version | Expected in the log |
|---|---|---|---|
| good | 0.1.1 | 0.1.1 | — |
| changed | 0.1.1 with one byte changed | 0.1.0 | `BadSignature`, and minisign's `InvalidSignature` |
| old | 0.1.0 announced as 0.1.1 | 0.1.0 | `SignedVersionMismatch` |
| no version | 0.1.1, signed without `--app-version` | 0.1.0 | `MissingSignedVersion` |
| other key | 0.1.1, signed with a second key | 0.1.0 | `BadSignature`, and minisign's `UnexpectedKeyId` |

- Settings and log are in a temporary folder, through Tauri's
  `appDirectoriesOverride` in the test configuration.
- The version is read from the installed app: `Info.plist` on macOS, the
  executable's version on Windows, and then from its log after a start.
- The port must be in the configuration before the build. The script reserves
  it first.

- [ ] **Step 1:** Write the script and the feature. Add a unit test,
  `marker_only_with_the_feature`.
- [ ] **Step 2:** Run it on the trial branch as job `update` on all three
  platforms. Expected: all five cases pass on macOS and Windows. On Linux
  there is one case: the app finds 0.1.1, says so in the log, and installs
  nothing.
- [ ] **Step 3:** Prove that it can fail: turn `requireSignedVersion` off in a
  trial. Expected: *no version* fails, because 0.1.1 is installed. Put the
  run's result in the commit message.
- [ ] **Step 4: Commit** `test(desktop): update an installed app, and refuse bad updates`

### Task 10: Release and publish workflows

**Files:**
- Create: `.github/workflows/desktop-release.yml`,
  `.github/workflows/desktop-publish.yml`,
  `apps/desktop/release/publish.mjs`, `release/sign-windows.ps1`,
  `release/check-secrets.mjs`, `release/check-files.mjs`,
  `release/find-marker.mjs`, `release/signer/package.json` and its lock file
- Modify: `release/manifest.mjs` (the kind of each file)
- Test: `release/workflows.test.mjs`, and one `*.test.mjs` beside each script

**Interfaces:**
- `publish.mjs <tag>`: everything in spec §7.3. It calls `gh` through one
  function, which the tests replace with a pretend GitHub in memory.
- `check-secrets.mjs <NAME>...`: fails and names the empty ones, never a value
- `check-files.mjs <folder> <name> <sha256> [...]`: the folder has exactly these
  files, with these hashes
- `sign-windows.ps1 <file>`: fails with "no signing provider is configured"
  (spec §7.1)

Details:
- Jobs, environments, secrets and permissions exactly as in spec §7.2.
- macOS secrets reach only the step that runs `tauri bundle` and the step that
  notarises the `.dmg`. Windows secrets reach only `tauri bundle`.
- The update key reaches only the step that signs. Before it, the job runs
  `npm ci --ignore-scripts` in `release/signer`, which has the Tauri command
  line and nothing else.
- The checks after signing are those of spec §7.1, each in a step of its own.
  The bundler only warns when notarisation is skipped, so `stapler validate`
  must be there.
- `check-config.mjs` runs before the build. After it, `find-marker.mjs` searches
  the executables for the marker of Task 9. The job `update` runs the same script
  on its own build and must find it there, or a broken search would look like a
  good release.

- [ ] **Step 1: Write failing tests.**
  - For `publish.mjs`: `first_release_creates_stable`,
    `newer_version_goes_live`, `lower_version_is_refused`,
    `same_version_can_be_repeated`, `same_version_changed_is_refused`,
    `changed_key_is_refused`, `missing_manifest_or_key_is_an_error`,
    `changed_file_is_refused`, `not_a_prerelease_is_refused`,
    `server_release_is_ignored`
  - `can_be_repeated_after_any_step`: the pretend GitHub fails at each call in
    turn, and the run is then repeated. It must end in the same state as a run
    without a failure. One failure may end in the "missing file" error instead:
    the one between deleting and uploading `latest.json` in a published
    `desktop-stable`. An incomplete first draft is completed.
  - `signer_has_the_same_version`: `release/signer` and `package.json` name the
    same version of the command line, and the signer's lock file has no package
    but that one and its platform parts
  - For the workflow files, read as text: the permissions and environments of
    each job are those of spec §7.2; every `secrets.` name is in the job that
    may have it; every action is one of the three allowed; no
    `pull_request_target`; no event text is inside a `run:` script
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5:** On the fork, push a tag `desktop-v0.1.0`, **only if the
  fork's owner agrees**. Expected: `check` fails, because the public key is
  empty. Delete the tag. No release is made.
- [ ] **Step 6: Commit** `ci: release and publish workflows for the desktop app`

### Task 11: Documentation

**Files:**
- Create: `docs/desktop-release.md`, `apps/desktop/README.md`
- Modify: `README.md`, `CONTRIBUTING.md` (prerequisites and the `desktop-*`
  commands)

- [ ] **Step 1:** Write `docs/desktop-release.md` for the maintainer: creating
  the update key and keeping it offline; the three environments, their rules
  and each secret by name; filling in the public key; a release step by step;
  withdrawing a version; a run that stopped (spec §7.3); an expired
  certificate; a lost and a leaked key.
- [ ] **Step 2:** Write `apps/desktop/README.md`: what it is, building it on
  each platform, the tests, and how a new command is added (`commands.rs`,
  `build.rs`, the capability file, `api.ts`).
- [ ] **Step 3:** Check every command in both by running it, or say in the
  pull request which ones couldn't be run. Check every link.
- [ ] **Step 4: Commit** `docs(desktop): build and release guides`

---

## Done when

| Spec §1.1 | Shown by |
|---|---|
| 1. Builds and starts on three platforms | Task 8, job `package` |
| 2. An installer for each | Task 8, job `package` |
| 3. Updates, and refuses bad ones | Task 9 |
| 4. Release workflow, and refuses without secrets | Task 10, as far as it can be shown without keys |
| 5. Server checks are independent | Task 1, Step 6; the unchanged `ci.yml` |

The pull request lists what was never run: signing and notarising with real
certificates, a real release, going live, and the systems and events that spec
§8 lists as not covered.
