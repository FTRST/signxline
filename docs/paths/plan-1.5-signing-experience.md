# Plan 1.5 — Signing experience

Issue: [#7](https://github.com/occupysaas/signxline/issues/7)

## Track and dependencies

- **Track:** U — Signing UI
- **Needs:** [Plan 1.3](plan-1.3-contract-envelopes.md), [Plan 1.4b](plan-1.4b-pdf-server.md)
- **Sources:** [breakdown §2, Plan 1.5](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#2-sub-project-1-core-api-server); [sub-project 1 design](../superpowers/specs/2026-11-06-signxline-sp1-core-api-design.md), §9 and §12

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- The signing web app: guided page view and simple mode.
- Signature adoption: draw, type or upload.
- Consumer disclosure, access code, decline and finish later.
- Email invitations over SMTP.
- `createRecipientView`.
- Playwright tests on mobile viewports and automated accessibility checks.
- The performance budget from roadmap §9.1: under 150 KB of gzipped JS/CSS, and interactive within 5 s on a Moto G-class profile with Fast-3G throttling.
- *Done when:* a Playwright signer completes an envelope's signing steps by email link and by embedded view on a 390×844 viewport, axe reports no WCAG 2.2 AA failures, and the signing page meets the performance budget above (design §1.1).

## Out of scope

- Reflowed (responsive) signing (Plan 2.4).
- SMS delivery and SMS/phone authentication (Plan 3.4).
- Copying DocuSign's UI, wording, styling or assets (roadmap §2.3).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `apps/signing-ui` (new)
- `crates/signxline-api` (recipient view, signing session endpoints)
- email sending and templates

## Decisions needed

- The front-end framework, within design §9.3: Vue 3, Preact or plain TypeScript are acceptable, and the budget favours a light build.
- The default consumer-disclosure wording is an original placeholder that the maintainer must review before 1.0 (roadmap §9.1).

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0150 to D-0159. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-1.5-signing-experience-design.md`
3. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-1.5-signing-experience.md`
4. Branch on your fork: `plan-1.5-signing-experience`. The pull request says `Closes #7`.
