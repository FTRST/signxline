# Plan 1.3 — Contract and envelopes

Issue: [#4](https://github.com/occupysaas/signxline/issues/4)

## Track and dependencies

- **Track:** A — API
- **Needs:** [Plan 1.1](plan-1.1-foundation.md), [Plan 1.2](plan-1.2-oauth-accounts.md)
- **Sources:** [breakdown §2, Plan 1.3](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#2-sub-project-1-core-api-server); [sub-project 1 design](../superpowers/specs/2026-11-06-signxline-sp1-core-api-design.md), §2.2, §2.3, §4, §6 and §7, plus the additions listed in §17

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- Tooling that extracts the implemented operations from DocuSign's MIT-licensed spec into `api/esignature.yaml`, each with `x-source`.
- The error model.
- Envelopes: create, send, get, list and filter, void, delete and restore drafts.
- Recipients: signer, CC, certified delivery; routing order.
- Documents: base64 JSON and multipart.
- Envelope custom fields.
- Minimal folders and the recycle bin.
- `audit_events`.
- The consumer-disclosure endpoints.
- *Done when:* the operations in scope work over HTTP on both storage drivers, every handler response validates against `api/esignature.yaml` in tests, and every operation repeated with a foreign account's token is refused (design §15.1).

## Out of scope

- Tabs, anchors, pages and page images (Plans 1.4a and 1.4b).
- The signing pages and email (Plan 1.5).
- Completion, sealing and the `combined`/`certificate`/`archive` downloads (Plan 1.6).
- Connect and document conversion (Plan 1.7).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `api/` (new)
- `crates/signxline-api` (new)
- `crates/signxline-core` (envelope state machine, routing, validation)
- `crates/signxline-store` (queries and migrations)

## Decisions needed

- This item waits for Plan 1.2 as well as 1.1. The breakdown says only 1.1; the paths design took the stricter reading because the envelope endpoints sit behind the access tokens 1.2 issues. Ask the maintainer if you want to start earlier against a stub.
- D-0004 (recycle-bin edge cases), D-0005 (ignored request fields) and D-0006 (error codes where the docs list none) are yours to write (design §16).

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0130 to D-0139. D-0004 to D-0006, reserved by design §16, also belong to this item. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-1.3-contract-envelopes-design.md`
3. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-1.3-contract-envelopes.md`
4. Branch on your fork: `plan-1.3-contract-envelopes`. The pull request says `Closes #4`.
