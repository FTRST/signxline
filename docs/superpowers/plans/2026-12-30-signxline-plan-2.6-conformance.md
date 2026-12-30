# Conformance of Sub-project 2 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** DocuSign's template examples run in the conformance harness in four languages, and the PHP and Ruby SDKs have a smoke test there.

**Architecture:** Five scenarios join `scenarios.mjs` and the four drivers. A fourth result, "not offered", needs the exact refusal. PHP and Ruby are clients with one own check, `smoke`.

**Tech Stack:** Node (harness), Playwright (signer), the drivers' languages, PHP 8.4, Ruby 3.4, Docker or Podman.

**Spec:** [design](../specs/2026-12-30-signxline-plan-2.6-conformance-design.md)

## Global Constraints

- No example's source changes. A driver only calls it, with the arguments its own page gives.
- The server gets no special case for an example. A server fault found here is fixed in the server, with a test there.
- Every result rests on a plain request too. Never "pass" for something that didn't run.
- Containers that run examples or SDKs have no way out of their network.
- No test depends on speed. Each GitHub job stays under 15 minutes.
- One pull request, `Closes #16`. Commits are signed off.

## Review Focus

- An example that finds an older template: must not count as created.
- A tab that arrives without label and place: left out, the envelope still goes out.
- The same signer address in several envelopes: the browser must open the right mail.
- An SDK that swallows an error and returns nothing: the client must not go on.
- A refusal that names another field than `formulaTabs`: red, not "not offered".

---

### Task 1: The result "not offered"

**Files:** modify `tests/conformance/lib/results.mjs`, `run.mjs`, `lib/ci.mjs`, `lib/weekly.mjs`; test `lib/results.test.mjs`, `lib/ci.test.mjs`.

**Produces:** `NOT_OFFERED: Record<"<scenario>, <language>", {field: string, reason: string}>` in `results.mjs`; `class NotOffered extends Error` in `scenarios.mjs`; result `"not_offered"`, shown as `not offered`; `isSettled` accepts it.

- [x] Tests: a cell in the list with this result is settled and shown with its reason; a cell outside the list is a problem; the list names only real cells; a release check passes with it.
- [x] `run.mjs` gives the result only for `NotOffered`, thrown by the scenario after it compared the server's `errorCode` and field.
- [x] `node --test` on both files passes. Commit.

### Task 2: Create and use a template (examples 8 and 9), in Node

**Files:** modify `lib/scenarios.mjs`, `lib/results.mjs` (`SCENARIOS`, `USES`), `node/driver.js`, `run.mjs` (range of numbers), `signer/sign.mjs`; test `lib/scenarios.test.mjs`, `lib/node.test.mjs`.

**Produces:** `templates(number, call, api, made, browser, language)`; scenario 8 returns `{templateId, name, tabs}`, which `USES` hands to 9, 13 and 17.

- [x] Test `a_template_without_a_tab_fails`: a stored template that lacks one tab turns 8 red.
- [x] Test: the second call must give the same ID and the list must hold one template of that name.
- [x] Driver: the arguments of the example's page.
- [x] 9: compare recipients, roles and tab labels with the template, sign by mail, wait for `completed`, wait for the copy's mail.
- [x] Run `node tests/conformance/run.mjs run --lang node --scenario N` for both. Fix server faults in the server. Commit.

### Task 3: Composite template and tab values (examples 13 and 17), in Node

**Files:** as task 2.

- [x] 13: documents 1 and 2 in order with their names, tabs on both, signed in the browser.
- [x] 17: `list` is `green`, `ckAuthorization` and `ckAgreement` are chosen, `radio1` is `white`, `text` is `Jabberwocky!`, the custom field `app metadata item` is `1234567`: stored, then in `form_data`.
- [x] The browser fills a required field only if it is empty. Commit.

### Task 4: Example 38, in Node

- [x] Driver as the example's page. `NotOffered` only for `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming `formulaTabs`.
- [x] Tests: another refusal and a success are both failures. Commit.

### Task 5: Python, Java and C#

**Files:** modify `python/driver.py`, `java/driver/`, `csharp/Driver/`; tests `lib/{python,java,csharp}.test.mjs`.

- [x] The five examples per language, one commit per language. Where a page keeps a template ID in the person's session, the driver gives the one of 8.
- [x] An example that can't work goes into `FAULTY` only with a check that sees its fault.

### Task 6: PHP and Ruby

**Files:** create `tests/conformance/php/{Dockerfile,composer.json,composer.lock,smoke.php}` and `tests/conformance/ruby/{Dockerfile,Gemfile,Gemfile.lock,smoke.rb}`; modify `pins.toml`, `lib/pins.mjs`, `lib/results.mjs`, `lib/scenarios.mjs`, `run.mjs`; tests beside them.

**Produces:** `CLIENTS = ["php", "ruby"]` in `pins.mjs`; `OWN[check] = {title, languages}`; `smoke <json>` prints `{"step", "envelopeId"?, "url"?}` per step and `{"done": true}` last.

- [x] Tests: missing `done` fails; a step whose envelope the server doesn't have fails; `settings` isn't asked of PHP.
- [x] The eight steps of spec §4, in order. Ruby's lock file has checksums; Composer's names commits.
- [x] `make conformance-prepare LANG=php`, `make conformance LANG=php`, and the same for Ruby. Commit.

### Task 7: On GitHub

**Files:** modify `.github/workflows/conformance.yml`, `conformance-weekly.yml`, `lib/harness-ci.mjs`, `lib/weekly.mjs`; tests `lib/workflow.test.mjs`, `lib/harness-ci.test.mjs`, `lib/ci.test.mjs`.

- [x] Tasks `php` and `ruby` on pull requests, pushes and weekly. Split a language when its job nears 15 minutes.
- [x] Push the plan branch and read every job. Commit.

### Task 8: Documents, review and follow-ups

- [x] D-0260 to D-0262 and what the runs found, in `docs/compat/decisions.md`; the matrix from a full run by `make conformance-matrix`; the two SDKs in prose; `CHANGELOG.md`; `docs/paths/README.md`; test dependencies in `CLEAN_ROOM.md` where an exception is needed (ask the maintainer first).
- [x] Spec §3.1 says what the runs really showed.
- [x] A ticket for formula tabs and merged cells, naming scenario and matrix row.
- [x] A review of the whole branch by someone who didn't build it. Then the pull request.
