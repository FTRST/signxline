# Plan 2.3 — Sending console

Issue: [#13](https://github.com/occupysaas/signxline/issues/13)

## Track and dependencies

- **Track:** T — Templates and console (independent: only the dependencies below limit it)
- **Needs:** all of sub-project 1 ([Plan 1.8](plan-1.8-conformance-release.md)), [Plan 2.2](plan-2.2-template-format.md)
- **Sources:** [breakdown §3, Plan 2.3](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#3-sub-project-2-templates-sending-console-responsive-signing); [roadmap §7.2](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#72-sub-project-2-templates-sending-console-responsive-signing)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- A web console for non-developers: log in, upload, add recipients, drag fields onto PDFs, send, track, download.
- Embedded sending and embedded console views.
- *Done when:* someone can log in, upload a PDF, place fields, send it, track it and download the result in the browser without using the API, and the embedded sending and console views open.

## Out of scope

- Copying DocuSign's UI, wording, styling or assets (roadmap §2.3).
- The desktop app (sub-project 4).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- a new console app under `apps/`
- `crates/signxline-api` (view endpoints)

## Decisions needed

- Sub-project 2 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- The front-end framework and whether it is shared with `apps/signing-ui` (roadmap §10).

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0230 to D-0239. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 2 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-2.3-sending-console-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-2.3-sending-console.md`
5. Branch on your fork: `plan-2.3-sending-console`. The pull request says `Closes #13`.
