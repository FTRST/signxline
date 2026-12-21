# Plan 2.6 — Conformance (sub-project 2)

Issue: [#16](https://github.com/occupysaas/signxline/issues/16)

## Track and dependencies

- **Track:** T — Templates and console (independent: only the dependencies below limit it)
- **Needs:** [Plan 2.1](plan-2.1-templates-api.md), [Plan 2.2](plan-2.2-template-format.md), [Plan 2.3](plan-2.3-sending-console.md), [Plan 2.4](plan-2.4-responsive-signing.md), [Plan 2.5](plan-2.5-workflow-features.md)
- **Sources:** [breakdown §3, Plan 2.6](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#3-sub-project-2-templates-sending-console-responsive-signing); [roadmap §7.2](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#72-sub-project-2-templates-sending-console-responsive-signing)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- The `code-examples-*` scenarios that match sub-project 2's features.
- PHP and Ruby SDK smoke tests.
- *Done when:* the agreed `code-examples-*` scenarios for sub-project 2 and the PHP and Ruby smoke tests pass against signxline (roadmap §7.2).

## Out of scope

- Patching example source (roadmap §9.1).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- the conformance harnesses from Plan 1.8
- `docs/compat/matrix.md`

## Decisions needed

- Sub-project 2 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- The list of scenarios that must pass; roadmap §7.2 says only "the matching scenarios".

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0260 to D-0269. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 2 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-2.6-conformance-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-2.6-conformance.md`
5. Branch on your fork: `plan-2.6-conformance`. The pull request says `Closes #16`.
