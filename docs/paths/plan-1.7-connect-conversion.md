# Plan 1.7 — Connect and conversion

Issue: [#9](https://github.com/occupysaas/signxline/issues/9)

## Track and dependencies

- **Track:** A — API
- **Needs:** [Plan 1.3](plan-1.3-contract-envelopes.md)
- **Sources:** [breakdown §2, Plan 1.7](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#2-sub-project-1-core-api-server); [sub-project 1 design](../superpowers/specs/2026-11-06-signxline-sp1-core-api-design.md), §7 and §11

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- Account-level Connect configurations and envelope-level `eventNotification`.
- JSON payloads, HMAC and secret management, retries.
- A Gotenberg sidecar client for HTML, Word and Excel.
- A PDF-only fallback: without a sidecar, other formats are rejected with a documented error.
- *Done when:* the envelope and recipient events of design §11 reach a test receiver with a valid HMAC and are retried after a failure, HTML, Word and Excel documents convert through the sidecar, and without a sidecar they are refused with the documented error.

## Out of scope

- Connect's XML format and SOAP.
- Linking any LGPL or other copyleft converter into the binary; converters run only as separate processes.
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `crates/signxline-connect` (new)
- `crates/signxline-convert` (new)
- `crates/signxline-api` (Connect endpoints)
- the job queue (delivery and retries)

## Decisions needed

- None listed in the design.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0170 to D-0179. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-1.7-connect-conversion-design.md`
3. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-1.7-connect-conversion.md`
4. Branch on your fork: `plan-1.7-connect-conversion`. The pull request says `Closes #9`.
