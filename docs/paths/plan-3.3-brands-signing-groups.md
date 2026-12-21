# Plan 3.3 — Brands and signing groups

Issue: [#19](https://github.com/occupysaas/signxline/issues/19)

## Track and dependencies

- **Track:** I — Accounts and identity (independent: only the dependencies below limit it)
- **Needs:** all of sub-project 1 ([Plan 1.8](plan-1.8-conformance-release.md))
- **Sources:** [breakdown §4, Plan 3.3](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#4-sub-project-3-accounts-and-identity); [roadmap §7.3](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#73-sub-project-3-accounts-and-identity)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- Brands on envelopes and templates.
- Signing groups.
- *Done when:* a brand applies to an envelope and to a template, a signing group can be used as a recipient, and the matching `code-examples-*` scenarios pass (roadmap §7.3).

## Out of scope

- Copying DocuSign's branding or assets (roadmap §2.3).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `crates/signxline-api`
- `apps/signing-ui` and email (brand application)
- `crates/signxline-store` (migrations)

## Decisions needed

- Sub-project 3 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- Which brand resources are supported. Sub-project 1 accepts `brandId` and ignores it.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0330 to D-0339. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 3 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-3.3-brands-signing-groups-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-3.3-brands-signing-groups.md`
5. Branch on your fork: `plan-3.3-brands-signing-groups`. The pull request says `Closes #19`.
