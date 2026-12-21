# Plan 3.5 — Account settings

Issue: [#21](https://github.com/occupysaas/signxline/issues/21)

## Track and dependencies

- **Track:** I — Accounts and identity (independent: only the dependencies below limit it)
- **Needs:** all of sub-project 1 ([Plan 1.8](plan-1.8-conformance-release.md))
- **Sources:** [breakdown §4, Plan 3.5](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#4-sub-project-3-accounts-and-identity); [roadmap §7.3](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#73-sub-project-3-accounts-and-identity)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- Account settings.
- Password rules.
- Account custom fields.
- Tab settings.
- What is left of the envelope audit-events API after Plan 1.3 (see "Decisions needed").
- *Done when:* the settings in scope can be read and changed through the API, those your spec marks as enforced change behaviour in tests, and the matching `code-examples-*` scenarios pass (roadmap §7.3).

## Out of scope

- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `crates/signxline-api`
- `crates/signxline-store` (migrations)

## Decisions needed

- What is left of the envelope audit-events API for this plan. The breakdown lists it here, but the sub-project 1 design (§17, §2.2) pulled `audit_events` and `GET /envelopes/{id}/audit_events` forward into [Plan 1.3](plan-1.3-contract-envelopes.md).
- Sub-project 3 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- Which account settings change behaviour and which are stored only.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0350 to D-0359. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 3 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-3.5-account-settings-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-3.5-account-settings.md`
5. Branch on your fork: `plan-3.5-account-settings`. The pull request says `Closes #21`.
