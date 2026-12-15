# Plan 1.1 — Foundation

Issue: [#2](https://github.com/occupysaas/signxline/issues/2)

## Track and dependencies

- **Track:** F — Foundation
- **Needs:** Plan 1.0 (merged)
- **Sources:** [breakdown §2, Plan 1.1](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#2-sub-project-1-core-api-server); [the Plan 1.1 implementation plan](../superpowers/plans/2026-11-06-signxline-plan-1.1-foundation.md)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- Task 1, workspace, toolchain, CI and contributor docs: **merged** in #1.
- Task 2: core identifiers and envelope encryption.
- Task 3: store traits, migrations, SQLite driver, `storetest`.
- Task 4: PostgreSQL driver.
- Task 5: durable job queue.
- Task 6: blob backends and encrypted blobs.
- Task 7: configuration, CLI skeleton and the master-key check.
- Task 8: HTTP server, health, metrics and worker runtime.
- Task 9: seed, account and user commands.
- Task 10: fresh-clone check and implementation record.
- *Done when:* a fresh clone runs `make dev` and `make test`, and both storage drivers pass the shared `storetest` suite.

## Out of scope

- `keys rotate`, `consent grant` and `dev certs` (Plan 1.2).
- Any OAuth, envelope or PDF behaviour.
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `crates/signxline-core`
- `crates/signxline-store` (including `migrations/sqlite/` and `migrations/postgres/`)
- `apps/signxline`

## Decisions needed

- None open. The [design refresh](../superpowers/specs/2026-12-14-signxline-plan-1.1-foundation-design.md) records what changed since the first plan.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0110 to D-0119. See [Decision IDs](README.md#decision-ids).

## In progress

The maintainer took this item over on 2026-12-14, after the earlier claim had
shown no work for a month (#2). Task 1 merged in #1. The rest follows the
[design refresh](../superpowers/specs/2026-12-14-signxline-plan-1.1-foundation-design.md)
and the plan written from it, in five pull requests. The last one says
`Closes #2`.
