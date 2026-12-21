# Plan 1.4b — PDF engine in the server

Issue: [#6](https://github.com/occupysaas/signxline/issues/6)

## Track and dependencies

- **Track:** P — PDF
- **Needs:** [Plan 1.3](plan-1.3-contract-envelopes.md), [Plan 1.4a](plan-1.4a-pdf-library.md)
- **Sources:** [breakdown §2, Plan 1.4](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#2-sub-project-1-core-api-server); [sub-project 1 design](../superpowers/specs/2026-11-06-signxline-sp1-core-api-design.md), §2.2 (Pages, Recipient tabs, Document tabs), §2.3 and §8

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- The tab model for the 18 tab types (design §2.3).
- Anchor tabs resolved on envelope create, using the 1.4a library.
- `transformPdfFields`: AcroForm fields become tabs.
- The page and page-image endpoints.
- The sandboxed render worker (time and memory limits, separate worker).
- *Done when:* all 18 tab types can be created and read back, anchors and `transformPdfFields` place tabs on envelope create, pages and page images are served, and a render that exceeds its time or memory limit fails without taking the server down.

## Out of scope

- The PDF library itself ([Plan 1.4a](plan-1.4a-pdf-library.md)).
- Drawing the stamp and tab values into the final document (Plan 1.6).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `crates/signxline-api` (tab and page endpoints)
- `crates/signxline-core` (tab model, validation)
- `apps/signxline` (render worker)
- `crates/signxline-store` (queries and a migration)

## Decisions needed

- D-0003 (tab default sizes where the docs give none) is yours to write (design §16).
- The 1.4a/1.4b boundary, if the Plan 1.4 spec left it open.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0145 to D-0149, and D-0003, reserved by design §16. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Write your plan from the Plan 1.4 spec the 1.4a claimant wrote (`…-signxline-plan-1.4-pdf-engine-design.md`). If it does not exist yet, write it, covering both halves.
3. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-1.4b-pdf-server.md`
4. Branch on your fork: `plan-1.4b-pdf-server`. The pull request says `Closes #6`.
