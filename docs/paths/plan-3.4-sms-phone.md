# Plan 3.4 — SMS and phone

Issue: [#20](https://github.com/occupysaas/signxline/issues/20)

## Track and dependencies

- **Track:** I — Accounts and identity (independent: only the dependencies below limit it)
- **Needs:** all of sub-project 1 ([Plan 1.8](plan-1.8-conformance-release.md))
- **Sources:** [breakdown §4, Plan 3.4](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#4-sub-project-3-accounts-and-identity); [roadmap §7.3](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#73-sub-project-3-accounts-and-identity)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- SMS delivery.
- SMS and phone authentication.
- Pluggable SMS providers.
- *Done when:* SMS delivery and SMS and phone authentication work through a test provider, signxline still runs with no provider configured, and the matching `code-examples-*` scenarios pass (roadmap §7.3).

## Out of scope

- A required paid component: signxline must run without an SMS provider (roadmap §2.3).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- a provider interface and adapters
- `crates/signxline-api`
- `apps/signing-ui`

## Decisions needed

- Sub-project 3 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- Which SMS providers ship first.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0340 to D-0349. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 3 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-3.4-sms-phone-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-3.4-sms-phone.md`
5. Branch on your fork: `plan-3.4-sms-phone`. The pull request says `Closes #20`.
