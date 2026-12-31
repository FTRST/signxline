# Plan 4.6 — Server Connection Implementation Plan

> **For whoever implements this:** work task by task, in order. Each task is
> one commit with its tests, written before the code. All of it is one pull
> request, which says `Closes #28`.

**Goal:** a person connects the desktop app to a signxline server, sends the
open PDF for signature, follows its status and downloads the result.

**Spec:** `docs/superpowers/specs/2026-12-31-signxline-plan-4.6-server-connection-design.md`.
"§n" below refers to it. The spec wins where this plan and it differ.

**Architecture:** a new Rust module `apps/desktop/src-tauri/src/server/` holds
everything that touches the network, the login and the records of sends. The
page gets commands for it and three new views in `apps/desktop/src/server/`.

**New direct dependencies:** `keyring` 4; `reqwest` 0.13, `sha2` 0.11 and
`base64` 0.23 at the versions in the lock file; `fs`, `net` and `sync` parts
of `tokio` as needed.

## Constraints

- Nothing outside `apps/desktop` changes, except `.github/workflows/desktop.yml`
  (Task 12) and texts in `docs/`, `README.md` and `CHANGELOG.md` (Task 13). No
  crate of the server changes. What the server lacks becomes an issue (§10).
- `#![forbid(unsafe_code)]` and the page's content policy stay as they are. The page gets no
  permission of Tauri or a plugin.
- No token, code, verifier, raw server error or path goes to the page; none of these and no
  name, address, subject or content goes to the log. Each task tests this for what it adds.
- Every new command is in `commands.rs`, `configure`, `build.rs`, `capabilities/main.json` and
  `api.ts`.
- No test depends on speed; ports, folders, the store, the browser and time limits are parameters.
- Unit tests that must run on all three systems are in `src/`, because CI runs `cargo test --lib`
  there.
- Plan 4.3 is being built in the same app by a contributor. Keep changes to `App.vue`,
  `strings.ts`, `commands.rs` and `lib.rs` small, and put new code into new files.
- After each task: `make desktop-lint` and the task's own tests. The full suites run on GitHub.

## Tasks

### Task 1: files, the lock and addresses

`server/files.rs`, `server/lock.rs`, `server/address.rs` (§3.2, §4, §4.1)

- [ ] Private files, replaced as a whole: `0600` from creation, the temporary file too. Reading tells
      "not there" from "can't be read".
- [ ] `server.lock` with `File::try_lock`, taken at the first use and kept.
- [ ] The rules for a typed address and for `base_uri`, as a table of cases.

### Task 2: requests

`server/client.rs` (§5)

- [ ] A `reqwest` client without redirects, with limits for connecting, for silence and for sizes.
- [ ] The error kinds of §5. A lost answer can be told from a request that never left.
- [ ] A test server as in `update.rs`. A token never goes to another host.

### Task 3: the password store

`server/vault.rs` (§4)

- [ ] A trait with the system's store and one in memory. Entries hold address, key ID and token.
- [ ] Calls run on a blocking thread. "No store", "locked" and "refused" are one case for the caller.
- [ ] An ignored test against the real store of the system.

### Task 4: logging in

`server/login.rs` (§3)

- [ ] PKCE and `state`; the listener with its limits, its fixed pages and its end in every case.
- [ ] The exchange and `/oauth/userinfo`. Every case of §9, "login".

### Task 5: the connection

`server/connection.rs` (§4.1 to §4.3)

- [ ] `connection.json`, the order of writes, account choice, logging out.
- [ ] Refresh: one at a time, the new token stored first, what each answer means.
- [ ] A late answer of an old login changes nothing.

### Task 6: the document's side

`document.rs`, `save.rs`, `lib.rs` (§6.1, §6.2 "Unsaved work", §7 "save dialog")

- [ ] The entries for sending with their revision and their own mark, in every place that asks
      `is_unsaved` or `may_close` today.
- [ ] An unsealed copy for sending, which never marks the document as saved.
- [ ] The check of a target without a copy of the open document.

### Task 7: sending

`server/sent.rs`, `server/send.rs` (§6.3)

- [ ] `sent.json` with its three states and its limit.
- [ ] The request with signers and tabs, checked against `signxline-core`'s own reading of tabs.
- [ ] Every row of the table, "Send the draft", a restart between any two steps, one revision once.

### Task 8: status and download

`server/envelopes.rs` (§7)

- [ ] The list by `envelope_ids` in the app's order; one envelope with its signers.
- [ ] The download, only with the entry `certificate`, to a temporary file and then to its place.

### Task 9: commands

`server/commands.rs`, `lib.rs`, `build.rs`, `capabilities/main.json`, `api.ts` (§8)

- [ ] All commands of §8, with their errors as types on both sides.
- [ ] `tests/security.rs` covers them. IDs that aren't UUIDs are refused.

### Task 10: the page, connection and list

`src/server/Connection.vue`, `src/server/Sent.vue`, `src/server/Envelope.vue`, `strings.ts`

- [ ] Connect, wait, cancel, choose an account, log in again, disconnect; the three addresses to copy.
- [ ] The list with unsettled records on top, one envelope, refresh, download.

### Task 11: the page, sending

`src/server/Send.vue`, `src/server/Signers.vue`, `src/server/SignerField.vue`, `src/document/moving.ts`

- [ ] Moving by pointer and keyboard comes out of `PlacedItem.vue` and is used by both.
- [ ] Signers, fields, message, summary, the questions of §6.3.
- [ ] Reloading the page brings the entries back.

### Task 12: CI

`.github/workflows/desktop.yml`, `apps/desktop/src-tauri/tests/server.rs`

- [ ] One step per system for the real password store.
- [ ] A job with the real server: from login to the sealed file (§9). Aim: under 15 minutes.

### Task 13: texts, notices, issues

- [ ] `apps/desktop/README.md`, `longDescription`, the window's text, `docs/` for operators,
      `CHANGELOG.md`; `make desktop-deny` and `make desktop-notices`.
- [ ] The issues of §10, and one for what nobody could try by hand.
- [ ] By hand on Linux with the packaged app: log in, send, download. The result is in the pull request.
