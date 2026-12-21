# Plan 4.4 — Starter library

Issue: [#26](https://github.com/occupysaas/signxline/issues/26)

## Track and dependencies

- **Track:** D — Desktop (independent: only the dependencies below limit it)
- **Needs:** [Plan 2.2](plan-2.2-template-format.md)
- **Sources:** [breakdown §5, Plan 4.4](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#5-sub-project-4-desktop-app); [roadmap §7.4](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#74-sub-project-4-desktop-app)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- Six to ten templates, original or adapted from CC BY 4.0 sources.
- A "not legal advice" note on each.
- *Done when:* six to ten templates ship in the Plan 2.2 format, each renders, carries the "not legal advice" note and names its source where it is adapted.

## Out of scope

- Presenting templates as legal advice or promising enforceability (roadmap §2.3).
- Text from sources that are not original or CC BY 4.0.
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- a templates directory in the Plan 2.2 format
- `NOTICE` (attribution for adapted sources)

## Decisions needed

- Sub-project 4 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- The list of templates; the roadmap names contractor agreements, NDAs and offer letters as examples.
- The templates need legal review before 1.0 (breakdown §7); the maintainer arranges it.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0440 to D-0449. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 4 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-4.4-starter-library-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-4.4-starter-library.md`
5. Branch on your fork: `plan-4.4-starter-library`. The pull request says `Closes #26`.
