# Plan 2.5 — Workflow features

Issue: [#15](https://github.com/occupysaas/signxline/issues/15)

## Track and dependencies

- **Track:** T — Templates and console (independent: only the dependencies below limit it)
- **Needs:** all of sub-project 1 ([Plan 1.8](plan-1.8-conformance-release.md))
- **Sources:** [breakdown §3, Plan 2.5](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#3-sub-project-2-templates-sending-console-responsive-signing); [roadmap §7.2](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#72-sub-project-2-templates-sending-console-responsive-signing)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- Reminders and expiration.
- Scheduled sending.
- Delayed routing.
- Conditional recipients.
- Pause and unpause.
- In-person signing.
- Document visibility.
- Bulk send.
- *Done when:* each feature in scope works through the API with tests, and the matching `code-examples-*` scenarios your spec lists pass (roadmap §7.2).

## Out of scope

- Templates (Plan 2.1).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `crates/signxline-core` (routing, state machine)
- the job queue
- `crates/signxline-api`
- `apps/signing-ui` (in-person signing)

## Decisions needed

- Sub-project 2 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- Whether this lands as one pull request or one per feature; the breakdown estimates it, with Plan 2.3, as the largest in the sub-project.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0250 to D-0259. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 2 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-2.5-workflow-features-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-2.5-workflow-features.md`
5. Branch on your fork: `plan-2.5-workflow-features`. The pull request says `Closes #15`.
