# Plan 1.2 — OAuth and accounts

Issue: [#3](https://github.com/occupysaas/signxline/issues/3)

## Track and dependencies

- **Track:** A — API
- **Needs:** [Plan 1.1](plan-1.1-foundation.md)
- **Sources:** [breakdown §2, Plan 1.2](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#2-sub-project-1-core-api-server); [sub-project 1 design](../superpowers/specs/2026-11-06-signxline-sp1-core-api-design.md), §2.1 and §5

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- `/oauth/auth` (authorization code with PKCE), `/oauth/token` (code, JWT bearer, refresh), `/oauth/userinfo`, consent.
- Built-in users with password and TOTP.
- Integration keys and RSA keys.
- Multi-account isolation tests.
- The dev TLS helper.
- The commands Plan 1.1 left for this plan: `keys rotate`, `consent grant`, `dev certs`.
- *Done when:* the authorization-code, refresh and JWT grants, `userinfo` and consent pass their HTTP tests, built-in login works with password and TOTP, and every operation repeated with a foreign account's token is refused (design §15.1).

## Out of scope

- Bring-your-own OIDC, groups and permission profiles (sub-project 3).
- Self-serve sign-up and quotas (Plan 3.6).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `crates/signxline-oauth` (new)
- `apps/signxline` (routes, commands)
- `crates/signxline-store` (queries and a migration)

## Decisions needed

- None listed in the design. Already decided and binding here: D-0001 (host mapping) and D-0009 (ECDSA for access-token signing; RSA only to verify JWT-grant assertions). Not settled: D-0007 (RS256 alias) and D-0008 (impersonation scope); their entries in [`docs/compat/decisions.md`](../compat/decisions.md) say what is built and what is still open.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0120 to D-0129. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-1.2-oauth-accounts-design.md`
3. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-1.2-oauth-accounts.md`
4. Branch on your fork: `plan-1.2-oauth-accounts`. The pull request says `Closes #3`.
