# Plan 3.1 — Bring-your-own OIDC

Built. See the [spec](../superpowers/specs/2026-12-29-signxline-plan-3.1-byo-oidc-design.md), [plan](../superpowers/plans/2026-12-29-signxline-plan-3.1-byo-oidc.md) and [guide](../sign-in.md).

Issue: [#17](https://github.com/occupysaas/signxline/issues/17)

## Track and dependencies

- **Track:** I — Accounts and identity (independent: only the dependencies below limit it)
- **Needs:** all of sub-project 1 ([Plan 1.8](plan-1.8-conformance-release.md))
- **Sources:** [breakdown §4, Plan 3.1](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#4-sub-project-3-accounts-and-identity); [roadmap §7.3](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#73-sub-project-3-accounts-and-identity)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- External OIDC login and identity mapping.
- zeroauthy as the reference identity provider in tests.
- *Done when:* a user who logs in through zeroauthy completes the SDK flows (roadmap §7.3).

## Out of scope

- SAML or other federation protocols.
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `crates/signxline-oauth`
- `apps/signxline` (config)

## Decisions needed

- Sub-project 3 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- How an external identity maps to a signxline user and account.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0310 to D-0319. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 3 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/2026-12-29-signxline-plan-3.1-byo-oidc-design.md`
4. Plan: `docs/superpowers/plans/2026-12-29-signxline-plan-3.1-byo-oidc.md`
5. Branch on your fork: `plan-3.1-byo-oidc`. The pull request says `Closes #17`.
