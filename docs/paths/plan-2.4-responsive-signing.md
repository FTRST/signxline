# Plan 2.4 — Responsive signing

Issue: [#14](https://github.com/occupysaas/signxline/issues/14)

## Track and dependencies

- **Track:** T — Templates and console (independent: only the dependencies below limit it)
- **Needs:** all of sub-project 1 ([Plan 1.8](plan-1.8-conformance-release.md)), [Plan 2.2](plan-2.2-template-format.md)
- **Sources:** [breakdown §3, Plan 2.4](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#3-sub-project-2-templates-sending-console-responsive-signing); [roadmap §7.2](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#72-sub-project-2-templates-sending-console-responsive-signing)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- Reflowed mobile signing from template and HTML sources.
- `htmlDefinitions`.
- *Done when:* an envelope made from a template or HTML source can be signed in the reflowed view on a mobile viewport, and `htmlDefinitions` is accepted on envelope create.

## Out of scope

- The guided page view and simple mode (Plan 1.5).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `apps/signing-ui`
- `crates/signxline-templates`
- `crates/signxline-api`

## Decisions needed

- Sub-project 2 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- How reflowed signing fits the Plan 1.5 performance budget.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0240 to D-0249. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 2 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-2.4-responsive-signing-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-2.4-responsive-signing.md`
5. Branch on your fork: `plan-2.4-responsive-signing`. The pull request says `Closes #14`.
