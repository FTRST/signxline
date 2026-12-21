# Plan 4.6 — Server connection

Issue: [#28](https://github.com/occupysaas/signxline/issues/28)

## Track and dependencies

- **Track:** D — Desktop
- **Needs:** [Plan 4.1](plan-4.1-desktop-shell.md), all of sub-project 1 ([Plan 1.8](plan-1.8-conformance-release.md))
- **Sources:** [breakdown §5, Plan 4.6](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#5-sub-project-4-desktop-app); [roadmap §7.4](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#74-sub-project-4-desktop-app)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- Log in with OAuth and PKCE.
- Send for signature.
- Status.
- Download.
- *Done when:* someone can log in to a server from the app, send a document for signature, follow its status and download the result.

## Out of scope

- Offline signing (Plan 4.2).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- the desktop app
- no server changes expected; anything missing goes to the maintainer as an issue

## Decisions needed

- Sub-project 4 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- How the app stores tokens on each platform.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0460 to D-0469. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 4 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-4.6-server-connection-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-4.6-server-connection.md`
5. Branch on your fork: `plan-4.6-server-connection`. The pull request says `Closes #28`.
