# Plan 3.6 — Hosted operations

Issue: [#22](https://github.com/occupysaas/signxline/issues/22)

## Track and dependencies

- **Track:** I — Accounts and identity (independent: only the dependencies below limit it)
- **Needs:** all of sub-project 1 ([Plan 1.8](plan-1.8-conformance-release.md))
- **Sources:** [breakdown §4, Plan 3.6](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#4-sub-project-3-accounts-and-identity); [roadmap §7.3](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#73-sub-project-3-accounts-and-identity)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- Self-serve sign-up.
- Quotas.
- Abuse controls.
- An external KMS for data keys.
- Per-account metrics.
- *Done when:* someone can sign up without an operator, quotas and abuse controls refuse what goes over their limits in tests, data keys can be protected by an external KMS, and metrics are reported per account.

## Out of scope

- Launching a hosted service; that is the maintainer's decision.
- Multi-account isolation itself, which sub-project 1 delivers (roadmap §9.1, "Hosted mode").
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `apps/signxline`
- `crates/signxline-core` (key wrapping)
- `crates/signxline-store`

## Decisions needed

- Sub-project 3 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- Which KMS interfaces are supported.
- Quota and abuse-control defaults.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0360 to D-0369. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 3 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-3.6-hosted-operations-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-3.6-hosted-operations.md`
5. Branch on your fork: `plan-3.6-hosted-operations`. The pull request says `Closes #22`.
