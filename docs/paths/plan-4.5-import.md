# Plan 4.5 — Import

Issue: [#27](https://github.com/occupysaas/signxline/issues/27)

## Track and dependencies

- **Track:** D — Desktop
- **Needs:** [Plan 4.3](plan-4.3-template-editor.md)
- **Sources:** [breakdown §5, Plan 4.5](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#5-sub-project-4-desktop-app); [roadmap §7.4](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#74-sub-project-4-desktop-app)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- `.docx` to template, through a sidecar when one is configured.
- Fixed PDFs with field placement.
- *Done when:* a `.docx` becomes an editable template when a sidecar is configured, and a fixed PDF can be imported with fields placed on it.

## Out of scope

- Bundling a converter into the app; conversion runs only through a configured sidecar.
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- the desktop app
- `crates/signxline-convert` and `crates/signxline-templates`, as dependencies

## Decisions needed

- Sub-project 4 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- What the app does with `.docx` when no sidecar is configured.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0450 to D-0459. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 4 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-4.5-import-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-4.5-import.md`
5. Branch on your fork: `plan-4.5-import`. The pull request says `Closes #27`.
