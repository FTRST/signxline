# Plan 2.1 — Templates API

Issue: [#11](https://github.com/occupysaas/signxline/issues/11)

## Track and dependencies

- **Track:** T — Templates and console (independent: only the dependencies below limit it)
- **Needs:** all of sub-project 1 ([Plan 1.8](plan-1.8-conformance-release.md))
- **Sources:** [breakdown §3, Plan 2.1](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#3-sub-project-2-templates-sending-console-responsive-signing); [roadmap §7.2](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#72-sub-project-2-templates-sending-console-responsive-signing)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- Templates: create, read, update, delete.
- Documents, recipients and tabs on templates.
- `useTemplate` and `setTemplateTabValues`.
- Composite templates.
- *Done when:* an envelope can be created from a stored template and from a composite template through the API, and the matching `code-examples-*` scenarios your spec lists pass (roadmap §7.2).

## Out of scope

- The signxline template format and Typst rendering (Plan 2.2).
- The console (Plan 2.3).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `crates/signxline-api`
- `crates/signxline-core`
- `crates/signxline-store` (migrations)
- `api/`

## Decisions needed

- Sub-project 2 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- Which Templates operations are in scope, as a list like sub-project 1 design §2.2.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0210 to D-0219. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 2 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-2.1-templates-api-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-2.1-templates-api.md`
5. Branch on your fork: `plan-2.1-templates-api`. The pull request says `Closes #11`.
