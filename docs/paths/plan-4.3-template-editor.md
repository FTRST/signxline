# Plan 4.3 — Template editor

Issue: [#25](https://github.com/occupysaas/signxline/issues/25)

## Track and dependencies

- **Track:** D — Desktop
- **Needs:** [Plan 4.1](plan-4.1-desktop-shell.md), [Plan 2.2](plan-2.2-template-format.md)
- **Sources:** [breakdown §5, Plan 4.3](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#5-sub-project-4-desktop-app); [roadmap §7.4](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#74-sub-project-4-desktop-app)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- A Tiptap/ProseMirror editor.
- Live preview with a side form for the blanks.
- Signing spots.
- *Done when:* someone can write a template with blanks and signing spots, see it in the live preview, and save it in the Plan 2.2 format.

## Out of scope

- The template format itself (Plan 2.2).
- Importing `.docx` or PDF (Plan 4.5).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- the desktop app
- `crates/signxline-templates`, as a dependency

## Decisions needed

- Sub-project 4 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- The editor library; the breakdown names Tiptap/ProseMirror, which follows the roadmap's open call on the template format (§9).

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0430 to D-0439. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 4 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-4.3-template-editor-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-4.3-template-editor.md`
5. Branch on your fork: `plan-4.3-template-editor`. The pull request says `Closes #25`.
