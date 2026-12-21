# Plan 4.2 — Offline fill and sign

Issue: [#24](https://github.com/occupysaas/signxline/issues/24)

## Track and dependencies

- **Track:** D — Desktop
- **Needs:** [Plan 4.1](plan-4.1-desktop-shell.md), [Plan 1.4a](plan-1.4a-pdf-library.md), [Plan 1.6](plan-1.6-completion-evidence.md)
- **Sources:** [breakdown §5, Plan 4.2](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#5-sub-project-4-desktop-app); [roadmap §7.4](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#74-sub-project-4-desktop-app)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- Open a PDF.
- Fill AcroForms or place fields.
- Sign.
- Flatten.
- An optional personal seal key.
- *Done when:* with no network, someone can open a PDF, fill it in, sign it and save a flattened copy, with or without a personal seal key.

## Out of scope

- Sending for signature through a server (Plan 4.6).
- Qualified electronic signatures (roadmap §2.2).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- the desktop app
- `crates/signxline-pdf`, as a dependency: changes to the crate itself belong to track P

## Decisions needed

- Sub-project 4 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- This item waits for Plan 1.6 as well as 1.4a. The breakdown says 4.2 "needs only sub-project 1's PDF engine, so it can start early"; the paths design took the stricter reading because flattening and sealing are built in 1.6, in the same crate. The maintainer may loosen this.
- How a personal seal key is created and stored.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0420 to D-0429. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 4 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-4.2-offline-fill-sign-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-4.2-offline-fill-sign.md`
5. Branch on your fork: `plan-4.2-offline-fill-sign`. The pull request says `Closes #24`.
