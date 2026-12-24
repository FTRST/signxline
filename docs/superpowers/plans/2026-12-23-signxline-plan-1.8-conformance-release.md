# Plan 1.8 — Conformance and Release Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** DocuSign's unchanged examples pass in four languages against the
Docker image that signxline releases.

**Architecture:** Docker Compose holds the server image, sidecars and one runner
per language on internal networks. `run.mjs` runs suites, drivers, a signing
browser and two validators, and writes one JSON report, from which the matrix is
made.

**Tech Stack:** Docker Compose, Node 24 (no framework), Playwright; Mocha,
unittest, JUnit console, `dotnet test`; pyHanko and EU DSS from Plan 1.6.

**Spec:** [2026-12-23-signxline-plan-1.8-conformance-release-design.md](../specs/2026-12-23-signxline-plan-1.8-conformance-release-design.md)
("spec"). Where the two differ, the spec wins and this plan is corrected.

**Written against** `main` at `2f6c2f4`, before Plans 1.4b, 1.5, 1.6 and 1.7
merged. Reviewed by codex3 on 2026-12-23; its findings are worked in.

## Start conditions

| Tasks | Need |
|---|---|
| 1 to 10, with stand-in envelopes and an image without the signing app | nothing |
| scenario 9, tabs | #6 (1.4b) |
| scenarios 2, 3, 10 | #9 (1.7) |
| 11 | #7 (1.5) |
| 12, scenario 8 | #8 (1.6) |
| 14 to 16 | all of them |

After each of the four merges: merge `main` into the branch, and correct this
plan where the code differs.

## Global Constraints

- Example source is never changed. Pins: Node
  `079c5eb22f931932bc4480d14843071d3a3f2d01`, Python
  `1795aa630c9159c6138f67cdf9a4405a5547aea1`, Java
  `e9aa39ed167cc743486cf0138a1270b884a0cbc5`, C#
  `523695c846123b74ba4deefbef1715c5022414ff`.
  They go into `pins.toml`.
- No contact with DocuSign: runs use internal networks only. Preparing fetches
  from GitHub and package registries.
- The server gets no behaviour that only the examples use.
- `not run` is never shown as a pass. The matrix is written from a full run only.
- No links, codes or tokens in kept logs.
- Jobs that run foreign code have a read-only token and no secrets.
- Nothing is published before the trademark search (spec §7.2).
- Decision IDs D-0180 to D-0185; the others stay free.
- Every commit is signed off. Rust tasks end with `make lint`, `make deny`,
  `make test`. Long runs follow `AGENTS.md`.
- One pull request, `Closes #10`. One commit per task.

## Review Focus

1. **A field name that differs only by case from a refused one**
   (`"TemplateId"`): refused like the known spelling, not ignored. (Task 2)
2. **A contributor without the images or on a slow network:** `make conformance`
   says what is missing, and doesn't hang. (Task 5)
3. **A run stopped with Ctrl-C:** containers, networks and keys are removed, and
   the next run works. (Task 5)
4. **Two runs on one machine:** they don't share names, mail or ports. (Task 5)
5. **First start of the image without a master key or with an unwritable
   `/data`:** one clear sentence, no restart loop without a reason. (Task 4)

## Files

| File | Responsibility |
|---|---|
| `crates/signxline-api/src/names.rs` (new), `json.rs`, `fields.rs` | names in any case |
| `crates/signxline-api/src/{envelopes,intake,folders}.rs`, `crates/signxline-oauth/src/jwt_grant.rs` | the other fixes |
| `tests/conformance/pins.toml`, `compose.yaml`, `run.mjs` | the harness |
| `tests/conformance/lib/{source,network,results,mail,api}.mjs` | its parts |
| `tests/conformance/{node,python,java,csharp}/` | image and driver per language |
| `tests/conformance/signer/sign.mjs` | the browser |
| `Dockerfile`, `examples/compose.yaml` | the image |
| `.github/workflows/{conformance,conformance-weekly,server-release}.yml` | CI and release |

---

### Task 1: What the public pages say

**Files:** Modify: `docs/compat/decisions.md`.

- [ ] **Step 1:** For D-0007, D-0180, D-0181, D-0182 and D-0183, search the
  published OpenAPI files (all APIs), the documentation pages and the public
  support site. Not the community forum.
- [ ] **Step 2:** Write each entry with repository, file, line and commit of the
  example, the pages read with dates, and which it rests on: a page, or the
  maintainer's decision of 2026-12-23.
- [ ] **Step 3:** If a page contradicts one, stop with that one and ask the
  maintainer. The others go on.
- [ ] **Step 4:** Commit: `docs(compat): sources for D-0007 and D-0180 to D-0183`.

### Task 2: Names in any case (D-0180), and `Sent` (D-0181)

**Files:** Create: `crates/signxline-api/src/names.rs`. Modify: `json.rs`
(`parse_json`), `fields.rs`, `envelopes.rs` (`check_definition`,
`check_update`). Test: `tests/names.rs`.

**Interfaces — Produces:**
```rust
/// The body with every known field name in the contract's spelling.
/// Two names of one object that are equal in any case are an error.
pub(crate) fn canonical(bytes: &[u8], body: ContractType) -> Result<Vec<u8>, ApiError>;
```
`parse_json` calls it once. As all probes of `fields.rs` go through
`parse_json`, check and use see the same names.

- [ ] **Step 1: Failing tests**

| Test | Asserts |
|---|---|
| `node_access_code_body` | the JSON that the pinned Node example sends, as a fixture, creates a sent envelope with its signer, access code and document |
| `refused_fields_in_any_case` | every entry of `REFUSED_FIELDS`, `REFUSED_ON_UPDATE` and the `ASKED_*` lists, in capitals: the same answer as in the usual spelling |
| `doubles` | `{"status":"sent","Status":"created"}` and an exact double: `INVALID_REQUEST_BODY`, at any depth, also with an escaped letter (`"\u0053tatus"`) |
| `values_are_untouched` | values, unknown names, and a key `Status` inside a free-form map are byte-equal |
| `status_in_any_case` | `Sent`, `CREATED` on create; `Sent`, `Voided` on update; `CREATED` on an update of a sent envelope is refused like `created`; `sent ` with a space is refused |
| `error_paths` | the path names the contract's spelling |
| `limits_hold` | depth and size limits as before; a 25 MB body takes under 1.5 times the time of before |

- [ ] **Step 2:** `cargo test -p signxline-api --test names` — FAIL.
- [ ] **Step 3:** Implement as a `serde` visitor that writes while it reads, so a
  double is seen before a map exists. `signxline-apitool` generates a table per
  contract type: its field names, and the type of each. The visitor walks this
  table from the body's type, so a name is only matched where the contract has
  it. Below a field that the contract gives no type or a free-form map, every key
  is copied as it is. `parse_json` gets the body's type name through a trait on
  the request types and probes; both of one operation name the same type.
  `status` is made lower-case once, and both the action and `expects_draft` in
  `check_update` use that.
- [ ] **Step 4:** PASS. Add a fuzz workspace `crates/signxline-api/fuzz` with the
  target `json` (through `parse_json`), to `make fuzz` and `fuzz.yml`: no panic,
  and `canonical` twice gives the same as once. Run it for 60 s.
- [ ] **Step 5:** Commit: `feat(api): match field names in any case`.

### Task 3: C# token, unclosed quote, folder names

**Files:** Modify: `jwt_grant.rs` (`header_kid`'s check of `alg`), `intake.rs`
(`part_document_id`), `folders.rs` (`folder_response`), their tests, and
`spikes/sdk-smoke/{README.md,run.sh,csharp/Program.cs}`.

- [ ] **Step 1: Failing tests**
  - `alg`: exactly `http://www.w3.org/2001/04/xmldsig-more#rsa-sha256` is taken
    as RS256 and its signature is still checked; `none`, `HS256`, `rs256`, the URI
    in capitals or with a space, and `…#rsa-sha512` are refused; a wrong signature
    under the URI is refused
  - multipart: `file; filename="a.pdf;documentid=3` → 3;
    `file; filename="a;documentid=9.pdf";documentid=3` → 3;
    `file; filename="a;documentid=9"` → none; `file; filename="a;documentid=x` →
    none; `file; filename="a;documentid=1;documentid=2` → 2; a stored file name
    never contains `;documentid=3`
  - folders: names `Draft`, `Inbox`, `Sent Items`, `Recycle Bin`; IDs and types
    unchanged; a move by ID works, one by name is still refused
- [ ] **Step 2:** FAIL (and `folders_are_their_names` changes with it).
- [ ] **Step 3:** Implement. **Step 4:** `make test` PASS. In the smoke kit a
  successful C# grant is now `SMOKE csharp PASS`, `runner_ok` in `run.sh` requires
  that beside `csharp-envelopes PASS`, a refusal fails, and the script's messages
  about an expected refusal (lines 234 and 246) change too; run `spikes/sdk-smoke/run.sh csharp`.
- [ ] **Step 5:** Commit: `feat: accept what the C# examples send; folder names`.

### Task 4: The image

**Files:** Create: `Dockerfile`, `.dockerignore`, `examples/compose.yaml`,
`examples/compose.config.yaml`, `scripts/test-image.sh`. Modify: `README.md`.

- [ ] **Step 1: Failing test** `scripts/test-image.sh`: runs with
  `--read-only --cap-drop ALL --security-opt no-new-privileges` as a non-root
  user; `/readyz` turns the health check green; no key, password or account
  inside; missing master key and an unwritable `/data` give one sentence and exit
  not 0; a hostile PDF hits the worker's limits, and the next request works; the
  Gotenberg in the example can't reach the outside; the
  README's commands, run as written, start PostgreSQL, Gotenberg and the server
  with secrets from files only (none in the environment or in `docker inspect`),
  and an envelope created there is a row in that PostgreSQL.
- [ ] **Step 2:** FAIL. **Step 3:** Write it: stages signing app, server, Debian
  slim; base images by digest; both platforms; user 10001; volume `/data`.
- [ ] **Step 4:** PASS on `amd64`, and a build for `arm64`. The signing app comes
  in with Task 11, the fonts of Plan 1.6 with Task 12. The harness uses only
  this image. **Step 5:** Commit: `feat: Docker image`.

### Task 5: The harness: sources, network, clean-up

**Files:** Create: `tests/conformance/{pins.toml,compose.yaml,run.mjs}`,
`lib/{source,network}.mjs`, `lib/*.test.mjs`. Modify: `Makefile`.

**Interfaces — Produces:**
- `make conformance-prepare [LANG=…]`, `make conformance [LANG=…] [SCENARIO=…]`
- `checkSource(dir, commit, allowed) → {ok, unexpected: [path]}`, ignored files
  included
- `checkNetworks(project) → {ok, open: [container]}` from `docker inspect`
- `probe(project)`: the reachability check of spec §3.1
- the source check runs before anything is compiled, and the build uses only the
  checked tree; the runner starts only with that check's result
- each run has a random project name; keys and certificates in a temporary folder
  with mode 0700

- [ ] **Step 1: Failing tests** (`node --test`): a changed, an added, an ignored
  and a removed file are found; an allowed one isn't; a container on a second
  network is found, and one with `network_mode: host`; the probe fails if the
  outside server can't be reached by the harness itself; a changed Java or C#
  source file stops the run before the compiler starts; missing images: exit 2
  within 10 s, with the command to run; SIGINT leaves no container, network,
  volume or key; two runs at once don't meet.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. Source is mounted read-only; build
  output has its own volume. No port is published on the host.
- [ ] **Step 4:** PASS. **Step 5:** Commit: `test(conformance): harness`.

### Task 6: Results and the matrix

**Files:** Create: `lib/results.mjs`, `lib/results.test.mjs`. Modify:
`docs/compat/matrix.md` (a marked block), `Makefile` (`conformance-matrix`).

**Interfaces — Produces:** a report with **one cell per scenario and language**,
52 in a full run, each with the runs it needs:

```json
{"pins": {}, "sources": [{"language": "node", "commit": "…", "added": ["config/…"]}],
 "image": "sha256:…", "mode": "dev", "kind": "full|partial|weekly|stand_in",
 "cells": [{"scenario": 1, "language": "node", "result": "pass|fail|not_run", "reason": "",
   "runs": [{"part": "suite|driver", "level": "B-T|B-B|null", "result": "pass",
             "seconds": 3, "tests": ["…"], "log": "logs/1-node-driver-bt.txt"}]}]}
```
`required(scenario) → [{part, level}]` says which runs a cell needs, from spec
§4; `toMatrix(report)`; `check(report, {release|languages})`; `redact(text)`.

- [ ] **Step 1: Failing tests:** a cell passes only if every required run is there
  once and passed: without its suite, or with B-T alone, it fails; a release needs
  exactly the 52 cells; a Node-only report finds a wrong Node cell in the matrix
  and ignores the other languages; each run has a log, and it is redacted; a cell whose source scenario failed is `not_run`;
  `toMatrix` refuses a partial, weekly or stand-in report; the same report gives
  the same bytes; a suite result without exactly the pinned tests is `fail`, a
  skipped one too; `redact` removes signing and download links, bearer tokens,
  JWTs, access codes and authorization codes.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS.
- [ ] **Step 5:** Commit: `test(conformance): results and matrix`.

### Task 7: Node

**Files:** Create: `node/{Dockerfile,suite.sh,driver.js}`, `lib/api.mjs`
(plain HTTP reads). Modify: `pins.toml`, `run.mjs`.

**Interfaces — Produces**, for every language: `suite <scenario>` prints one
JSON line per test; `driver <scenario> <json>` prints
`{"envelopeId","url"?,"data"}` or `{"error"}`. Input: account, base path, token,
signer, `envelopeId?`, `returnUrl`, `folderName?`.

Pinned tests:

| Scenario | File | Test |
|---|---|---|
| 1 | `test/envelopeTests.js` | `sendEnvelopeForEmbeddedSigning method should create an envelope and a recipients view…` |
| 2 | `test/envelopeTests.js` | `signViaEmail method creates the envelope and sends it via email…` |
| 10 | `test/templateTests.js` | `setTabValues method should correctly set the tab values…` |

- [ ] **Step 1:** Write the checks of spec §4's table per scenario in `run.mjs`,
  against `lib/api.mjs`. Run scenarios 4 to 7, 12 and 13 with stand-in envelopes:
  FAIL, no driver.
- [ ] **Step 2:** Write the driver. It `require`s `embeddedSigning.js` at the
  root and the others from `lib/eSignature/examples/`, and only calls exported
  functions. Trust: `NODE_EXTRA_CA_CERTS`.
- [ ] **Step 3:** `make conformance LANG=node` — the six pass, marked as
  stand-ins; the others are `not run` with the plan they wait for.
- [ ] **Step 4:** A failure is fixed in the server, in a commit of its own with a
  test there. A larger gap goes to the maintainer (spec §5).
- [ ] **Step 5:** Commit: `test(conformance): Node`.

### Task 8: Python

**Files:** Create: `python/{Dockerfile,suite.sh,driver.py}`.

Pinned, in `app/tests/esign_tests.py`: 1 `test_embedded_signing_worker`,
2 `test_sign_via_email`, 10 `test_set_tab_values`. Configuration and trust as in
`spikes/sdkstub/run-python.sh`.

- [ ] **Step 1:** Run the Node checks with `LANG=python`: FAIL, no driver.
- [ ] **Step 2:** Driver: the workers of `app/eSignature/examples/`, inside
  Flask's `test_request_context` with the session values that the example reads.
- [ ] **Step 3:** The same six pass. **Step 4:** Commit:
  `test(conformance): Python`.

### Task 9: Java

**Files:** Create: `java/{Dockerfile,suite.sh}`, `java/driver/Driver.java`.

Pinned, in `tests.eSignature`:

| Scenario | Tests |
|---|---|
| 1 | `EmbeddedSigningTest`: `CreateEnvelope_…_EnvelopeId`, `EmbeddedSigning_…_ViewUrl` |
| 2 | `SigningViaEmailTest`: `SigningViaEmail_…_EnvelopeSummary` |
| 10 | `SetTabValuesTest`: `CreateEnvelope_…_EnvelopeSummary`, `CreateRecipientView_…_ViewUrl` |

- [ ] **Step 1:** Checks with `LANG=java`: FAIL.
- [ ] **Step 2:** Driver: compiled beside the examples' classes, never into their
  tree; static methods of `controller/eSignature/services/`. Scenario 13 passes
  `folderName` "Sent Items". JUnit console launcher and truststore as in
  `spikes/sdkstub/run-java.sh`.
- [ ] **Step 3:** The six pass; the suite's token request without
  `impersonation` is accepted (D-0008). **Step 4:** Commit:
  `test(conformance): Java`.

### Task 10: C#

**Files:** Create: `csharp/{Dockerfile,suite.sh}`, `csharp/Driver/`.

Pinned, in `launcher-csharp.Tests/eSignatureUnitTests`:
1 `EmbeddedSigningCeremony_CorrectInputParameters_ReturnsEnvelopeIdAndRedirectUrl`,
2 `SigningViaEmail_CorrectInputParameters_ReturnEnvelopeId`,
10 `SetEnvelopeTabValue_CorrectInputParameters_ReturnsEnvelopeIdAndRedirectURL`.

- [ ] **Step 1:** Checks with `LANG=csharp`: FAIL.
- [ ] **Step 2:** Driver: a project that references the built examples and calls
  `eSignature/Examples/*.cs`. It signs in with the SDK's JWT grant, as the suites
  do (D-0007).
- [ ] **Step 3:** The six pass. **Step 4:** Commit: `test(conformance): C#`.

### Task 11: Signing (after #7)

**Files:** Create: `signer/{Dockerfile,sign.mjs}`, `lib/mail.mjs`,
`lib/mail.test.mjs`.

**Interfaces — Produces:** `sign({url, accessCode?, wrongCode?, values?, expect})`
→ `{finished, seen}`; `waitForInvitation(folder, since, to)` → link.

- [ ] **Step 1:** Add the signing app's stage to the `Dockerfile`;
  `scripts/test-image.sh` then also opens the signing page. **Failing tests** for
  the mail part: a half-written file is waited
  for; an older mail, one for another recipient and a completion mail don't
  count; two matches are an error.
- [ ] **Step 2:** The browser: 390×844, fresh profile, stable selectors of the
  signing app only. Scenario 1 and 10: the returned address, and the return URL
  is reached with the documented event. Scenario 2: the mail's link. Scenario 11:
  a wrong code is refused, then the right one. Scenario 10: the salary is seen.
- [ ] **Step 3:** Afterwards the API shows that recipient of that envelope as
  finished. Scenarios 1, 2, 10 and 11 sign in all four languages. Scenario 9 then
  reads the values of scenario 10's signed envelope and signs nothing.
- [ ] **Step 4:** Commit: `test(conformance): sign in a browser`.

### Task 12: Sealed files (after #8)

**Files:** Modify: `run.mjs`, `compose.yaml` (second server without a timestamp
authority, test authority); reuse `tests/validators`.

- [ ] **Step 1:** Wait up to 60 s for `completed`; then fetch. Scenario 8's four
  files are checked as in spec §4.
- [ ] **Step 2:** `validate.sh` for 1, 2, 10 and 11, both levels, each language:
  32 passes, each by both validators. veraPDF's verdict goes into the report.
- [ ] **Step 3:** Add the Noto fonts of Plan 1.6 to the image, with their notices.
  `scripts/test-image.sh` also completes an envelope with "李" in a value.
- [ ] **Step 4:** The production run: Node, scenarios 1 to 8, `https` return
  address, `server.mode: prod`.
- [ ] **Step 5:** Stand-in envelopes are gone from `run.mjs`. A full run gives 52
  passes; `make conformance-matrix` writes the table.
- [ ] **Step 6:** Commit: `test(conformance): sealed files and matrix`.

### Task 13: The harness can fail

**Files:** Create: `tests/conformance/selftest.mjs`; Modify: `Makefile`
(`conformance-selftest`).

- [ ] **Step 1:** One case for each line of spec §10: a small proxy that answers
  with another envelope's ID; a changed line in a copy of an example; a filter
  that matches nothing, and one that matches only `makeEnvelope`; a sealed file
  with one changed byte; a download before `completed`; a runner on a normal
  network. Each must end in `fail` with the right reason, and exit not 0.
- [ ] **Step 2:** Run it; every case is red for its own reason. **Step 3:**
  Commit: `test(conformance): prove that the harness can fail`.

### Task 14: CI

**Files:** Create: `.github/workflows/{conformance,conformance-weekly}.yml`.

- [ ] **Step 1:** `conformance.yml`: pull requests that touch `crates/`, `apps/`,
  `tests/conformance/` or `Dockerfile`: Node and the self-test. Push to `main`:
  four languages side by side, the production run, then one job that joins the
  reports and compares the matrix. A pull request compares its Node cells. `permissions: contents: read`, no secrets,
  actions by commit, `persist-credentials: false`, image caches keyed by the pins.
- [ ] **Step 2:** `conformance-weekly.yml`: newest commits and SDKs, read-only.
  A second job with `issues: write` checks out nothing, takes the list of cells
  as an artifact, accepts only known scenario numbers, languages and results, and
  opens or updates one issue.
- [ ] **Step 3:** Watch one run of each. Node takes under 15 minutes, or the
  report says why not. **Step 4:** Commit: `ci: conformance`.

### Task 15: The release workflow

**Files:** Create: `.github/workflows/server-release.yml`,
`docs/server-release.md`.

- [ ] **Step 1:** On a tag `server-v*`: check that it is on `main` and equals the
  version in `Cargo.toml`; build both images; run the full harness on that
  `amd64` digest, and a short signing on an `arm64` runner with the built
  `arm64` digest; collect archives, checksums, SBOM and licence texts, those of
  the Debian packages included.
- [ ] **Step 2:** The draft release (`contents: write`) and the registry push
  (`packages: write`) are separate jobs, both only if the repository variable
  `SERVER_PUBLISH` is `true`. Both need both tests, and compare the digests with
  those tested.
- [ ] **Step 3:** `workflow_dispatch` is a rehearsal: it skips the tag check, builds
  and tests everything, and keeps it as files of the run. The publishing jobs also
  require a tag event, so a rehearsal can't publish even with the variable set.
  The tag check is `scripts/check-release-tag.sh`, with tests of its own: a wrong
  version and a commit not on `main` are refused.
- [ ] **Step 4:** `docs/server-release.md`: spec §7.3, the Adobe Reader check and
  how to switch publishing on. Commit: `ci: server release`.

### Task 16: Review of the decisions, and the end

**Files:** Modify: `docs/compat/{decisions,matrix}.md`, `README.md`,
`docs/paths/README.md`.

- [ ] **Step 1:** Write D-0184 and D-0185 (spec §11). Give every entry in `decisions.md` its basis (spec §9). List
  those still "Proposed" for the maintainer, and wait for the answers.
- [ ] **Step 2:** Compare matrix and code: every refused or ignored field and
  every difference a caller can notice is in it.
- [ ] **Step 3:** Collect spec §7.3's evidence for this commit: corpus, fuzzing,
  signing page, validators. Someone who hasn't worked here goes from a clone to
  green tests with README and CONTRIBUTING alone; note where they got stuck.
- [ ] **Step 4:** Run everything once more: 52 passes, 32 sealed files, the
  production run, the self-test.
- [ ] **Step 5:** Commit: `docs: compatibility review`. Open the pull request with
  `Closes #10`, the report, new dependencies with licences, and what is left for
  the maintainer before 1.0.
