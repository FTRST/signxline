# signxline — Breakdown and Estimates

- **Status:** Approved by the maintainer on 2026-11-06 (sub-project 1 design, §18)
- **Date:** 2026-11-06
- **Companion to:** `2026-11-06-signxline-roadmap-design.md` (section numbers below refer to it)

## 1. How to read the estimates

Who is working on which plan, and what is free to claim, is tracked in
[`docs/paths/`](../../paths/README.md) (added 2026-11-15). Plan 1.4 is split
there into 1.4a (the library) and 1.4b (the server half).

Each sub-project is split into **plans**: units of work that each get one
implementation plan and one implementation record, as in zeroauthy's
`docs/superpowers/plans/`. Each plan gets two estimates:

- **Solo:** one experienced Rust developer working without AI agents, in
  working weeks.
- **AI-assisted:** one developer driving AI agent sessions the way
  zeroauthy was built, in working days. Calibration: zeroauthy
  (https://github.com/occupysaas/zeroauthy) went through about 35 plans
  between 2026-10-13 and 2026-11-05. signxline's PDF and signing work is
  less familiar ground for agents than OAuth, so these figures carry
  roughly 50% more buffer than that pace suggests.

Both are ranges for planning, not commitments. They include tests, docs
and review, but not waiting on outside parties (legal review, app-store
certificates), which are listed separately in §7.

## 2. Sub-project 1: Core API server

| Plan | Contents | Solo | AI-assisted |
|------|----------|------|-------------|
| 1.0 Spikes | Throwaway proofs, each with a pass/fail result in its record: hayro text positions for anchor tabs; lopdf incremental update and flattening; PAdES B-B seal validated by pyHanko; each of the four SDKs against a non-DocuSign OAuth host over local TLS | 1.5–2 wk | 1–2 d |
| 1.1 Foundation | Cargo workspace, CLI (`serve`/`migrate`/`seed`/`keys`), config; SQLite and PostgreSQL drivers with a shared store test suite; disk and S3 blob store; envelope encryption; durable job queue; CI, `cargo-deny`; README, CONTRIBUTING, CLEAN_ROOM.md, PR template | 3–4 wk | 2–3 d |
| 1.2 OAuth and accounts | `/oauth/auth` (code + PKCE), `/oauth/token` (code, JWT bearer, refresh), `/oauth/userinfo`, consent; built-in users with password + TOTP; integration keys and RSA keys; multi-account isolation tests; dev TLS helper | 3–4 wk | 2–3 d |
| 1.3 Contract and envelopes | Tooling that extracts implemented operations from DocuSign's MIT spec into `api/esignature.yaml` with `x-source`; error model; envelopes (create, send, get, list/filter, void, delete/restore drafts); recipients (signer, CC, certified delivery, routing order); documents (base64 JSON and multipart); envelope custom fields; minimal folders and recycle bin; `audit_events`; consumer-disclosure endpoints | 5–7 wk | 4–5 d |
| 1.4 PDF engine I | `signxline-pdf`: page rendering at several resolutions, text extraction with positions, anchor-tab resolution, the tab model (18 types per the sub-project 1 design §2.3); `transformPdfFields`; page and page-image endpoints; envelope-ID stamping; sandboxed render worker; corpus of 200+ PDFs and fuzzing | 6–9 wk | 4–6 d |
| 1.5 Signing experience | Signing web app: guided page view and simple mode, signature adoption (draw/type/upload), consumer disclosure, access code, decline and finish later; email invitations via SMTP; `createRecipientView`; Playwright mobile tests, accessibility checks, the performance budget (roadmap §9.1) | 5–7 wk | 4–6 d |
| 1.6 Completion and evidence | Flattening; certificate of completion; PAdES B-B/B-T seal with an optional TSA; hash-chained audit trail; `combined`/`certificate`/`archive` downloads; pyHanko and EU DSS validation in CI | 4–5 wk | 3–4 d |
| 1.7 Connect and conversion | Account Connect configurations and envelope `eventNotification`, JSON payloads, HMAC and secret management, retries; Gotenberg sidecar client for HTML/Word/Excel, with a PDF-only fallback | 2.5–3.5 wk | 2 d |
| 1.8 Conformance and release | Harnesses for the `code-examples-*` scenarios in Node, Python, Java and C# (roadmap §7.1); compatibility matrix; `decisions.md` review; release build and Docker image | 3–4 wk | 3–4 d |
| **Total** | | **33–45 wk (≈8–11 months)** | **25–35 d (≈5–7 weeks)** |

**Order and parallel work:**

- 1.0 → 1.1 come first.
- After that, 1.2 (OAuth) and 1.4 (PDF engine) can run in parallel. They are the natural split for a second contributor.
- 1.3 needs 1.1. 1.5 needs 1.3 and 1.4. 1.6 needs 1.4 and 1.5. 1.7 needs 1.3. 1.8 comes last.

**Milestone M1, "first envelope":** an SDK sends a PDF through the JWT
grant, someone signs it on a phone, and the sealed PDF downloads. That
point is reached partway through 1.6, after more than 70% of the
sub-project 1 estimate: Plans 1.0 to 1.5 alone are 71% to 73% of the solo
weeks.

## 3. Sub-project 2: Templates, sending console, responsive signing

| Plan | Contents | Solo | AI-assisted |
|------|----------|------|-------------|
| 2.1 Templates API | Templates CRUD, documents, recipients and tabs on templates, `useTemplate`, `setTemplateTabValues`, composite templates | 3–4 wk | 2–3 d |
| 2.2 Template format | `signxline-templates`: JSON rich text, variables, role-bound signing spots, Typst rendering, generated tabs | 3–4 wk | 2–3 d |
| 2.3 Sending console | Web console for non-developers: log in, upload, add recipients, drag fields onto PDFs, send, track, download; embedded sending and embedded console views | 5–7 wk | 4–5 d |
| 2.4 Responsive signing | Reflowed mobile signing from template/HTML sources, `htmlDefinitions` | 3–4 wk | 2–3 d |
| 2.5 Workflow features | Reminders and expiration, scheduled sending, delayed routing, conditional recipients, pause/unpause, in-person signing, document visibility, bulk send | 5–7 wk | 4–5 d |
| 2.6 Conformance | Matching `code-examples-*` scenarios; PHP and Ruby SDK smoke tests | 1–2 wk | 1–2 d |
| **Total** | | **20–28 wk (≈5–7 months)** | **15–21 d (≈3–4 weeks)** |

2.1 and 2.2 can run in parallel. 2.3 and 2.4 need 2.2. 2.5 needs only sub-project 1.

## 4. Sub-project 3: Accounts and identity

| Plan | Contents | Solo | AI-assisted |
|------|----------|------|-------------|
| 3.1 Bring-your-own OIDC | External OIDC login and identity mapping; zeroauthy as the reference identity provider in tests | 2–3 wk | 2 d |
| 3.2 Users and permissions | Users, groups, permission profiles, shared access | 4–5 wk | 3–4 d |
| 3.3 Brands and signing groups | Brands on envelopes and templates; signing groups | 2–3 wk | 2 d |
| 3.4 SMS and phone | SMS delivery, SMS/phone authentication, pluggable SMS providers | 2–3 wk | 2 d |
| 3.5 Account settings | Account settings, password rules, account custom fields, tab settings, what is left of the envelope audit-events API (`audit_events` itself moved to 1.3) | 2–3 wk | 2 d |
| 3.6 Hosted operations | Self-serve sign-up, quotas, abuse controls, external KMS for data keys, per-account metrics | 3–4 wk | 2–3 d |
| **Total** | | **15–21 wk (≈4–5 months)** | **13–15 d (≈3 weeks)** |

All six plans are mostly independent once sub-project 1 is done, so this sub-project suits several contributors at once.

## 5. Sub-project 4: Desktop app

| Plan | Contents | Solo | AI-assisted |
|------|----------|------|-------------|
| 4.1 Shell and packaging | Tauri app on Linux, macOS and Windows; auto-update; signed and notarised builds | 3–4 wk | 2–3 d |
| 4.2 Offline fill and sign | Open a PDF, fill AcroForms or place fields, sign, flatten, optional personal seal key | 3–4 wk | 2–3 d |
| 4.3 Template editor | Tiptap/ProseMirror editor, live preview with a side form for the blanks, signing spots | 4–6 wk | 3–4 d |
| 4.4 Starter library | 6–10 original or CC BY 4.0-adapted templates, with "not legal advice" notes | 2–3 wk | 2 d |
| 4.5 Import | `.docx` → template (via a sidecar when configured); fixed PDFs with field placement | 3–4 wk | 2–3 d |
| 4.6 Server connection | OAuth + PKCE login, send for signature, status, download | 2 wk | 1–2 d |
| **Total** | | **17–23 wk (≈4–6 months)** | **12–17 d (≈3 weeks)** |

4.2 needs only sub-project 1's PDF engine, so it can start early. 4.3 and 4.4 need 2.2.

## 6. Sub-project 5: Long tail

This one is open-ended and has no total. Typical sizes: PAdES B-LT/B-LTA
(LTV) 2–3 wk solo / 2 d AI-assisted. Each further eSignature area
(PowerForms, chunked uploads, folders, document generation, payments,
cloud storage) is 1–3 wk solo / 1–2 d AI-assisted. Another DocuSign API
(Click, Rooms, WebForms) is 4–8 wk solo / 3–6 d AI-assisted.

## 7. Totals, outside dependencies and risks

**Sub-projects 1–4:**
- Solo: about 85–117 weeks, roughly 1.8–2.5 developer-years.
- AI-assisted: about 65–88 working days, roughly 13–18 weeks.

(Revised 2026-11-06 after the sub-project 1 design widened plans 1.3, 1.4 and 1.7.)

**Outside dependencies (not in the estimates):**

- Trademark search before publishing the repository or crates (maintainer).
- Legal review of the consumer-disclosure text, the certificate wording
  and the starter templates before 1.0.
- Apple Developer Program membership and a Windows code-signing
  certificate for desktop releases (4.1).
- Optional: a public CA seal certificate (for Adobe trust) and a timestamp
  authority.
- Any observation against a DocuSign developer account, approved case by
  case (roadmap §5.3).

**Main risks, with the plan that retires each:**

| Risk | Effect if it bites | Retired by |
|------|--------------------|------------|
| An SDK hard-codes DocuSign OAuth hosts or the `https://` scheme | Harder dev setup; possible dropped scenario | 1.0 spike |
| hayro text positions aren't precise enough for anchor tabs | Need another extractor or our own | 1.0 spike |
| lopdf mangles real-world PDFs on incremental save | Seal invalid on some documents | 1.0 spike, 1.4 corpus |
| Undocumented API behaviour without observation | Lower fidelity, more `decisions.md` entries | logged per plan; ask before observing |
| Mobile performance budget missed with page images | Rework of the rendering pipeline | 1.5 budget tests |
| PAdES output rejected by Adobe or the EU DSS validator | Evidence weaker than promised | 1.0 spike, 1.6 CI validators |

**Good first contributions** (for someone joining):
- a conformance harness for one language (1.8)
- PDF corpus collection (1.4)
- docs and guides
- a starter template (4.4)
- one storage driver test (1.1)
