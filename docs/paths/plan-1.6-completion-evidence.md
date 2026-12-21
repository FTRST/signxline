# Plan 1.6 — Completion and evidence

Issue: [#8](https://github.com/occupysaas/signxline/issues/8)

## Track and dependencies

- **Track:** P — PDF
- **Needs:** [Plan 1.4b](plan-1.4b-pdf-server.md), [Plan 1.5](plan-1.5-signing-experience.md)
- **Sources:** [breakdown §2, Plan 1.6](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#2-sub-project-1-core-api-server); [sub-project 1 design](../superpowers/specs/2026-11-06-signxline-sp1-core-api-design.md), §10

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- Flattening.
- The certificate of completion.
- The PAdES B-B/B-T seal, with an optional timestamp authority.
- The hash-chained audit trail.
- The `combined`, `certificate` and `archive` downloads.
- pyHanko and EU DSS validation in CI.
- Seal keys are ECDSA only in sub-project 1 (D-0009).
- *Milestone, not the acceptance line:* milestone M1, "first envelope", is reached partway through this plan: an SDK sends a PDF through the JWT grant, someone signs it on a phone, and the sealed PDF downloads (breakdown §2).
- *Done when:* a signed envelope yields the `combined`, `certificate` and `archive` downloads, and in CI the sealed `combined` PDF gets a full pass in both pyHanko and the EU DSS validator, as B-T with a test timestamp authority and as B-B without one (design §1.1).

## Out of scope

- PAdES B-LT/B-LTA and LTV (sub-project 5).
- Operator-supplied RSA seal keys (deferred by D-0009).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `crates/signxline-pdf` (flattening, incremental save, sealing)
- `crates/signxline-core` (audit chain)
- `crates/signxline-api` (downloads)
- CI validator jobs
- Prior work: `spikes/pades` and `spikes/incremental`.

## Decisions needed

- The certificate-of-completion wording and layout are original placeholders that the maintainer must review before 1.0 (roadmap §9.1).

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0160 to D-0169. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Spec: `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-1.6-completion-evidence-design.md`
3. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-1.6-completion-evidence.md`
4. Branch on your fork: `plan-1.6-completion-evidence`. The pull request says `Closes #8`.
