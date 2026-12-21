# Plan 1.4a — PDF engine library

Issue: [#5](https://github.com/occupysaas/signxline/issues/5)

## Track and dependencies

- **Track:** P — PDF
- **Needs:** Plan 1.0 (merged). This can start now.
- **Sources:** [breakdown §2, Plan 1.4](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md#2-sub-project-1-core-api-server); [sub-project 1 design](../superpowers/specs/2026-11-06-signxline-sp1-core-api-design.md), §3.2 and §8

## Scope

Restated from the sources above. If anything here seems to need more, raise it under "Decisions needed" rather than widening the plan.

- The `signxline-pdf` crate, as a library with no dependency on any other signxline crate.
- Page rendering at several resolutions.
- Text extraction with positions.
- Anchor matching: finding each anchor string and reporting the position of its first glyph (design §8).
- Reading AcroForm fields, the PDF half of `transformPdfFields`.
- Envelope-ID stamping as a PDF operation.
- A corpus of 200 or more PDFs, real-world and malformed, with the parser fuzzed in CI (roadmap §9.1).
- *Done when:* the golden renders, anchor positions, form-field reading and stamping pass their tests, and the corpus of at least 200 files runs without a parser crash, with a fuzzing target in CI (design §1.1).

## Out of scope

- Everything in [Plan 1.4b](plan-1.4b-pdf-server.md): the tab model for the 18 tab types, anchors and `transformPdfFields` on envelope create, the page and page-image endpoints, the sandboxed render worker.
- Flattening, the certificate and the PAdES seal (Plan 1.6).
- Reading, adapting or consulting AGPL/GPL PDF code (iText, MuPDF, Ghostscript, Poppler).
- Anything learned from a DocuSign account, web app, signing page or email. Sources are the public documentation, the published specs and the MIT-licensed SDKs and examples only; see [CLEAN_ROOM.md](../../CLEAN_ROOM.md).

## Code areas

Likely to touch:

- `crates/signxline-pdf` (new). It must not depend on any other signxline crate: it is also the desktop app's engine (design §3.2).
- A PDF corpus directory and a fuzz target.
- Prior work to build on: `spikes/anchors` (hayro glyph positions) and `spikes/incremental` (lopdf), with their records under `docs/superpowers/spikes/`.

## Decisions needed

- Where exactly the line between 1.4a and 1.4b falls for the tab geometry types (positions, units, sizes). The rule is: anything that compiles and tests with only PDF files as input is 1.4a.
- Which corpus files may be committed, given their licences.

## Decision IDs

New entries in [`docs/compat/decisions.md`](../compat/decisions.md) from this item use D-0140 to D-0144. See [Decision IDs](README.md#decision-ids).

## How to start

1. Claim the issue (see [Claiming](README.md#claiming)).
2. Your spec covers **all of Plan 1.4** (both halves), so the crate's public API is designed with its consumer in view. Name it `docs/superpowers/specs/YYYY-MM-DD-signxline-plan-1.4-pdf-engine-design.md`. Your plan covers 1.4a only.
3. Plan: `docs/superpowers/plans/YYYY-MM-DD-signxline-plan-1.4a-pdf-library.md`
4. Branch on your fork: `plan-1.4a-pdf-library`. The pull request says `Closes #5`.
