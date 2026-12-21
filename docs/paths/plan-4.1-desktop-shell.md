# Plan 4.1 — Desktop shell and packaging

Issue: [#23](https://github.com/occupysaas/signxline/issues/23)

## Track and dependencies

- **Track:** D — Desktop
- **Needs:** nothing. This can start now.
- **Sources:** [breakdown §5, Plan 4.1](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#5-sub-project-4-desktop-app); [roadmap §7.4](../superpowers/specs/2026-11-06-signxline-roadmap-design.md#74-sub-project-4-desktop-app)

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- A Tauri app on Linux, macOS and Windows.
- Auto-update.
- Signed and notarised builds.
- *Done when:* CI builds packages for Linux, macOS and Windows, the packaged app starts and updates itself from one version to the next on each, and builds are signed and notarised once the maintainer has the certificates.

## Out of scope

- Any PDF, template or server feature (Plans 4.2 to 4.6).
- Native mobile apps (roadmap §2.2).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- a new desktop app under `apps/` (the workspace `Cargo.toml` gains a member)
- release workflows for the three platforms

## Decisions needed

- Sub-project 4 has no design document yet. Your spec settles, with the maintainer, the sub-project-level questions this plan depends on.
- Tauri is a roadmap call that is open to change (§9). Confirm it, and the front-end framework, in your spec.
- Signed and notarised builds need an Apple Developer Program membership and a Windows code-signing certificate (breakdown §7). Only the maintainer can obtain them, so agree early how far this plan goes without them.
- Publishing builds waits on the maintainer's trademark search (roadmap §9.1).

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0410 to D-0419. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Sub-project 4 has no design document yet, so a full spec is required before a plan.
3. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-4.1-desktop-shell-design.md`
4. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-4.1-desktop-shell.md`
5. Branch on your fork: `plan-4.1-desktop-shell`. The pull request says `Closes #23`.
