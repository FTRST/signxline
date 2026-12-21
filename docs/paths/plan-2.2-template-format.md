# Plan 2.2 — Template format

Issue: [#12](https://github.com/occupysaas/signxline/issues/12)

## Track and dependencies

- **Track:** T — Templates and console (independent: only the dependencies below limit it)
- **Needs:** all of sub-project 1 ([Plan 1.8](plan-1.8-conformance-release.md))
- **Sources:** [breakdown §3, Plan 2.2](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#3-sub-project-2-templates-sending-console-responsive-signing); [roadmap §7.2](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#72-sub-project-2-templates-sending-console-responsive-signing)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- The `signxline-templates` crate.
- JSON rich text.
- Variables.
- Role-bound signing spots.
- Typst rendering.
- Generated tabs.
- *Done when:* a template in the settled format, with its variables filled in, renders to a PDF, and its signing spots become tabs for the right roles.

## Out of scope

- The template editor UI (Plan 4.3).
- The starter templates themselves (Plan 4.4).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `crates/signxline-templates` (new)

## Decisions needed

- Sub-project 2 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- The template JSON format. The roadmap proposes a ProseMirror-style format and Typst (§9, a call open to change). Plans 2.3, 2.4, 4.3 and 4.4 all build on what you settle.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0220 to D-0229. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 2 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-2.2-template-format-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-2.2-template-format.md`
5. Branch on your fork: `plan-2.2-template-format`. The pull request says `Closes #12`.
