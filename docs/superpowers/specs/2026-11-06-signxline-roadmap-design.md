# signxline — Roadmap Design

- **Status:** Approved by the maintainer on 2026-11-06 (sub-project 1 design, §18)
- **Date:** 2026-11-06
- **Scope:** whole product; sub-project 1 gets its own detailed design next
- **Working directory:** currently `dotusign/`; the product name is **signxline** (see §2.4)

## 1. Purpose

signxline is an open-source, clean-room electronic-signature platform that is
wire-compatible with the DocuSign eSignature REST API v2.1. It is licensed
Apache-2.0 so businesses and consumers can use, embed and resell it freely.

"Wire-compatible" means: an application written against DocuSign's official,
MIT-licensed eSignature SDKs (`docusign-esign-{node,python,java,csharp,php,ruby}-client`)
works against signxline by changing only the OAuth base path, the REST base
path and its credentials (integration key, RSA key, user ID). No code changes,
no SDK forks.

The wire contract is the product. It is written down first, enforced by
tests, and every behaviour is traceable to a public source (§5). This is the
same approach as zeroauthy (https://github.com/occupysaas/zeroauthy,
Apache-2.0), and that repository is the reference for process,
documentation layout and policy wording.

### 1.1 Who builds it

signxline may be built partly or wholly by a developer other than the
maintainer. It also serves as a first project for new contributors. So
this document and the docs that follow must stand on their own, without
access to the maintainer. Contributor onboarding is part of sub-project 1:
README, CONTRIBUTING, CLEAN_ROOM.md, the PR template with the clean-room
checklist, and a working `make dev` / `make test`. Estimates are given
for a single developer, both with and without AI agent assistance.

### 1.2 Who it is for

The first user is a **small business that sends contracts from its own
software through the eSignature REST API**: create an envelope with a
document, name the signers, place signature fields, send, get notified, and
download the signed PDF with its certificate of completion. Their customers
(the *signers*) must be able to sign easily on a phone.

Later users: non-developer staff at those businesses sending through a web
console (sub-project 2), and people using the offline desktop app to write,
fill in and sign contracts such as contractor agreements, NDAs and offer
letters (sub-project 4).

### 1.3 Deployment

The same code ships in two shapes:

- **Self-hosted:** a single `signxline` server binary. Default storage is
  SQLite plus local disk; PostgreSQL plus local disk or S3-compatible object
  storage are first-class alternatives. Runs on a small VPS or in Docker.
- **Hosted (multi-tenant):** the same binary on PostgreSQL and S3-compatible
  storage, serving many accounts. DocuSign's API already scopes every call
  to `/restapi/v2.1/accounts/{accountId}/...`, so multi-tenancy is part of
  the contract, not an add-on.

## 2. Goals, non-goals, anti-goals

### 2.1 Goals

1. The DocuSign eSignature SDKs and DocuSign's MIT `code-examples-*`
   scenarios run unmodified against signxline (per sub-project success
   criteria, §7).
2. Signing is easy and reliable on a cheap phone over a slow connection,
   with no app install.
3. Completed documents are trustworthy evidence: a flattened PDF, a
   certificate of completion with an audit trail, and a cryptographic PAdES
   seal that makes later edits detectable.
4. No proprietary or copyleft PDF engine is needed. In particular, iText
   (which DocuSign licenses commercially) is replaced by permissively
   licensed Rust crates plus our own code (§4.4).
5. One Rust PDF/signing engine serves both the server and the offline
   desktop app.
6. The whole thing stays Apache-2.0 compatible, with dependencies under
   permissive licences (§5.3).

### 2.2 Non-goals (for now)

- Full coverage of all 414 eSignature v2.1 operations. Coverage grows by
  sub-project; billing, notary, payments, workspaces, cloud-storage
  connectors and similar areas come late or never.
- DocuSign's other APIs (Click, Rooms, Admin, Monitor, Maestro, WebForms,
  Navigator). Considered in sub-project 5 only.
- The legacy SOAP API and eSignature REST v2.0.
- Qualified Electronic Signatures (eIDAS QES), qualified trust-service
  status, or remote notarisation.
- Native mobile apps or the DocuSign mobile SDKs (those repos are not
  open-source licensed anyway).

### 2.3 Anti-goals (failure even if it "works")

- Signing that is hard or breaks on mobile. This is the failure the
  maintainer named first.
- Anything that copies DocuSign's UI, wording, styling or assets, or
  confusingly resembles its brand.
- A dependency that forces copyleft terms on users of the binary, or a
  required paid component.
- Presenting starter templates as legal advice or promising enforceability.
- Silent data loss or an audit trail that can be edited after the fact.

### 2.4 Name

Product, binary, crates and repository are named **signxline**. "dotusign"
and "usignhere" were considered; "dotusign" was dropped as too close to the
DocuSign mark. The crate name and GitHub name `signxline` were free on
2026-11-06. A real trademark search is still needed before buying a domain
(maintainer's task). DocuSign is referred to only nominatively, as in
"DocuSign-compatible".

## 3. Product pieces

### 3.1 API server

Implements, by sub-project, the eSignature REST v2.1 surface under
`/restapi/v2.1/...` and the DocuSign-style OAuth endpoints (§3.2), plus
Connect webhooks. Error bodies, status codes, enums, envelope and recipient
status lifecycles, and field names follow the public documentation and the
MIT OpenAPI specification.

### 3.2 Identity and OAuth

The SDKs only ever talk to signxline:

- signxline implements DocuSign-style OAuth: `/oauth/auth` (authorization
  code, with PKCE), `/oauth/token` (authorization code, JWT bearer grant,
  refresh token), and `/oauth/userinfo`, which returns the user's accounts
  with `account_id`, `is_default` and `base_uri` so SDKs find the REST host.
- Integration keys (DocuSign's client IDs), secrets, redirect URIs, RSA
  public keys for the JWT grant, and per-user consent are managed by
  signxline.
- When a *person* must log in (consent screen, web console, desktop app),
  signxline either uses **built-in accounts** (password plus optional TOTP)
  or redirects to a **bring-your-own OIDC provider**: zeroauthy, or any
  standards-compliant OIDC provider. It then maps the external identity to a
  signxline user. Built-in accounts come in sub-project 1; BYO OIDC comes in
  sub-project 3.
- **Signers do not need accounts.** They sign through an emailed link or an
  embedded signing URL (`createRecipientView`), optionally challenged with
  an access code (sub-project 1) or SMS/phone (sub-project 3). Their identity
  evidence goes into the audit trail.

The OAuth host and the REST host may be the same signxline process. SDKs
configure them separately (`setOAuthBasePath`, `setBasePath`), and the
builder must confirm per SDK how the OAuth host is turned into a URL (for
example a hard-coded `https://` prefix). Local testing therefore needs TLS
on a resolvable name. Making that easy (e.g. a dev certificate helper) is
part of sub-project 1.

### 3.3 Signing experience

The signing page is a small, original web app served by the server binary.

- **Uploaded PDFs → guided page view (default).** The server renders pages
  to images at a few resolutions. Fields are real HTML inputs over the page
  image. A sticky bottom bar shows "field N of M" and a large Next button
  that scrolls and zooms to each field in turn. The signer always sees the
  real contract.
- **Template/HTML-sourced documents → reflowed text (default).** The
  contract is laid out as readable mobile text with inline fields
  (DocuSign's "responsive signing", exposed through `htmlDefinitions`).
  Sub-project 2.
- **Simple mode (always available):** one field per full-screen card with
  native phone inputs and a "see it in the document" link. It doubles as
  the accessible, screen-reader-friendly path.
- **Adopting a signature:** draw, type (a few bundled open-licensed fonts)
  or upload. The choice is reused across the envelope.
- **Must-haves:** works on a low-end Android phone over 3G; large tap
  targets; consent to do business electronically (consumer disclosure)
  before signing; decline and "finish later"; a clear done screen with a
  download link; meets WCAG 2.2 AA.

### 3.4 Completion and evidence

After the last required recipient completes:

1. Field values are flattened into each document.
2. A **certificate of completion** PDF is generated: envelope ID, documents
   and their hashes, every recipient with timestamps, IP address and user
   agent, authentication method, and consumer-disclosure acceptance.
3. The combined output carries a **PAdES baseline signature (B-B, with B-T
   when a timestamp authority is configured)** applied by the instance's
   seal key. By default this is a self-generated per-instance certificate;
   operators can configure a certificate from a public CA so Adobe Reader
   shows it as trusted.
4. The **audit trail is append-only** and hash-chained per envelope, so any
   change is detectable.
5. The API serves individual documents, `combined`, `certificate` and
   `archive` downloads as the DocuSign documentation describes.

Signatures are positioned as ESIGN/UETA (US) and eIDAS simple/advanced
(EU) electronic signatures. The design captures intent, consent,
attribution and record integrity; it makes no legal claims beyond that.

### 3.5 Desktop app (sub-project 4)

A Tauri app sharing the Rust PDF engine and the signing UI components.

- **Offline fill and sign:** open any PDF, fill AcroForm fields or place
  free fields, sign, flatten, optionally seal with a personal key. No
  server involved.
- **Write contracts:** pick a starter template, fill the blanks in a side
  form while the contract updates live, edit the wording directly, then
  export a PDF, sign locally, or send it through a connected signxline
  server.
- **Connect to a server:** browser-based OAuth (authorization code + PKCE)
  against self-hosted or hosted signxline, whichever login method the
  server uses.

### 3.6 Templates

- **signxline template format:** a JSON rich-text document (ProseMirror/
  Tiptap-compatible) with variables (`{{client_name}}`) and role-bound
  signing spots (`{{sign: client}}`, `{{date: contractor}}`,
  `{{initial: client}}`). Rendering to PDF uses **Typst** (Apache-2.0).
  Signing spots become tabs automatically, so nobody drags boxes for
  authored contracts. The same format is accepted by the server
  (sub-project 2) and enables reflowed mobile signing.
- **Starter library:** about 6–10 plain-English templates (e.g. independent
  contractor agreement, mutual NDA, offer letter, consulting SOW, services
  agreement, bill of sale, general release). Each is either original or
  adapted from openly licensed standards such as Common Paper or Bonterms
  (CC BY 4.0, attributed in `NOTICE`), and each carries a visible "not legal
  advice" note.
- **Imports:** Word (`.docx`) converts approximately into an editable
  template. PDFs stay fixed and get fields dragged onto them. The
  field-placement screen is shared with the server's sender console.

## 4. Architecture

### 4.1 Language and layout

Everything is Rust (stable, edition 2024), in one Cargo workspace:

```
crates/signxline-pdf/        PDF engine: parse/render, text positions, stamp,
                             flatten, generate, PAdES sign/verify (standalone,
                             publishable, no server dependencies)
crates/signxline-core/       domain model: accounts, users, envelopes,
                             recipients, documents, tabs, status machines,
                             audit trail
crates/signxline-store/      storage traits + SQLite and PostgreSQL drivers,
                             migrations; blob storage (disk, S3)
crates/signxline-oauth/      DocuSign-style OAuth server, JWT grant, consent,
                             (later) OIDC federation
crates/signxline-api/        HTTP handlers for /restapi/v2.1, generated or
                             hand-written types checked against the contract
crates/signxline-connect/    webhook delivery (queue, retries, HMAC)
crates/signxline-convert/    client for document-conversion sidecars
crates/signxline-templates/  template format + Typst rendering (sub-project 2)
apps/signxline/              server binary: serve, migrate, seed, keys
apps/signing-ui/             signing web app (served by the binary)
apps/console/                sender/admin web console (sub-project 2)
apps/desktop/                Tauri app (sub-project 4)
api/esignature.yaml          our own OpenAPI 3.1 contract with x-source
docs/                        guides, compat matrix, decisions, observations
tests/conformance/           SDK and code-examples harnesses per language
```

The exact crate split, the web framework (axum is the default
expectation), the SQL layer, and the front-end framework for the signing UI
and console are the builder's choice. One consideration: zeroauthy's
console uses Vue 3, and reusing those habits is a plus.

### 4.2 Contract

DocuSign's MIT `esignature.rest.swagger-v2.1.json` (Swagger 2.0, ~4.8 MB,
414 operations, 619 schemas) is the starting point. signxline keeps its own
OpenAPI 3.1 contract in `api/` that contains **only implemented
operations**. Each operation has an `x-source` listing the documentation
URL(s) and the spec file and commit it came from. Contract tests check
every response against it. The spec is attributed in `NOTICE`.

### 4.3 Storage and runtime

- Metadata: SQLite (default) or PostgreSQL, with one shared test suite
  every driver passes, like zeroauthy's `pkg/storetest`.
- Documents and renders: a blob store (local disk or S3-compatible),
  encrypted at rest with per-account data keys (envelope encryption).
- Background work (Connect delivery, rendering, conversion, completion,
  reminders and expirations) runs on a durable job queue in the database;
  no external broker is required.
- Email via SMTP, with a log-only mode for development.

### 4.4 PDF engine and the iText question

DocuSign pays for iText. signxline replaces it with permissively licensed
crates and its own code, packaged as the standalone crate `signxline-pdf`:

| Need | Approach | Licence |
|------|----------|---------|
| Parse and render pages to images; text with positions (anchor tabs such as `/sn1/`) | hayro | Apache-2.0/MIT |
| Edit: fill AcroForms, stamp fields and images, flatten, incremental saves | lopdf | MIT |
| Generate PDFs (certificate of completion, PDF/A-2b output) | krilla / pdf-writer; Typst for templates | Apache-2.0/MIT |
| CMS signatures, RFC 3161 timestamps | RustCrypto `cms`, `x509-cert`, `rsa`/`p256` | Apache-2.0/MIT |
| PAdES layer (ByteRange, DSS/LTV later) | **original code** from ISO 32000-2 and ETSI EN 319 142 | Apache-2.0 |
| Word/Excel/HTML → PDF on upload | **Gotenberg** sidecar (LibreOffice + Chromium) over HTTP | MIT (separate container) |
| HTML → PDF, lighter alternative | paper-muncher sidecar | LGPL-3.0, separate process only, never linked |

The crate choices are the starting expectation. The builder may substitute
equivalents with compatible licences, and must spike hayro's
text-position extraction and lopdf's incremental-update support early,
since anchor tabs and sealing depend on them. Without a conversion
sidecar, signxline accepts PDF only and rejects other formats with a
documented error. Rendering untrusted PDFs is sandboxed (time and memory
limits, separate worker).

## 5. Clean-room and licensing policy

`CLEAN_ROOM.md` is adapted from zeroauthy's, keeps the same structure, and
is restated in the PR template.

### 5.1 Permitted sources

- DocuSign's public developer documentation (developers.docusign.com),
  including API reference, guides and the public changelog/release notes
  (summarised in our own words).
- `github.com/docusign/OpenAPI-Specifications` (MIT): the eSignature and
  Connect schemas.
- DocuSign's MIT-licensed SDKs and `code-examples-*` repositories: run as
  test clients, and their source may be read. A behaviour learned only from
  SDK code is confirmed in the documentation, or by testing against
  an authorised developer account (§5.3), before it is built.
- Open standards: ISO 32000-2, ETSI EN 319 142 (PAdES), RFC 5652 (CMS),
  RFC 3161, RFC 6749/7523 (OAuth, JWT bearer), OpenID Connect, ESIGN/UETA
  and eIDAS texts, WCAG.
- Permissively licensed open-source code under its licence.

DocuSign repositories without an open-source licence (e.g.
`code-examples-go`, `code-examples-curl`, the mobile SDKs) are not used.

### 5.2 Prohibited

- Inspecting, decompiling or capturing DocuSign server software, its web
  app, signing pages, emails, or assets (screenshots, DOM, CSS, copy).
- Copying DocuSign UI, product wording, email templates or images.
- Copying or closely adapting code from AGPL/GPL PDF software (iText,
  MuPDF, Ghostscript). PDF behaviour comes from the standards and
  permissive libraries.
- Knowledge obtained under a DocuSign NDA or from employment there.

### 5.3 Behaviour testing against a DocuSign developer account (not authorised by default)

The default is **docs, spec and SDKs only**. When undocumented behaviour
matters, the builder logs a proposed decision in `docs/compat/decisions.md`
and moves on.

Observation is allowed only case by case. The builder **asks the
maintainer first**, naming the endpoints and the reason. The maintainer
may authorise it in writing, recorded with a date in `CLEAN_ROOM.md`, and
says whose DocuSign developer account is used. The person who owns that
account accepts DocuSign's terms-of-service risk for it. Once authorised,
the zeroauthy model applies:

- documented endpoints only
- an *observer* writes notes in their own words to
  `docs/compat/observations/`, with no verbatim messages, credentials, IDs
  or personal data
- implementers work from docs plus notes, and one session never does both
  roles for the same area
- no UI capture

The builder must never observe on their own initiative, or on an account
that isn't covered by an authorisation.

`CLEAN_ROOM.md` itself changes only with the maintainer's permission,
just like zeroauthy's.

### 5.4 Provenance and dependency licences

- Every contract operation carries `x-source`.
- Undocumented behaviour is resolved and logged in
  `docs/compat/decisions.md` (D-0001…).
- Implemented and missing surfaces are listed in `docs/compat/matrix.md`.
- `cargo-deny` enforces an allow-list (Apache-2.0, MIT, BSD-2/3, ISC,
  Zlib, Unicode-3.0, MPL-2.0 file-level). Copyleft code only ever runs as a
  separate sidecar process.

## 6. Testing approach

- **Conformance ladder:** DocuSign's MIT `code-examples-{node,python,java,
  csharp}` scenarios, pointed at signxline through a small per-language
  harness (config only, no source changes). Each sub-project lists which
  scenarios must pass. PHP and Ruby SDK smoke tests are added in
  sub-project 2.
- **Contract tests:** every response is validated against `api/`.
- **Store tests:** one suite every storage driver passes.
- **PDF tests:** golden renders; sealed output verified by independent
  validators (both pyHanko and the EU DSS validator, run in CI as tools
  only); a corpus of malformed PDFs fed to the parser under fuzzing.
- **Browser tests:** the signing flow on mobile viewports (Playwright), plus
  automated accessibility checks.
- zeroauthy's `AGENTS.md` rules for long-running suites apply here too.

## 7. Sub-projects

Who is working on which plan, and what is free to claim, is tracked in
[`docs/paths/`](../../paths/README.md) (added 2026-11-15).

Each sub-project gets its own design, plans and implementation records
under `docs/superpowers/`. Breakdowns and estimates come in a follow-up
document.

| # | Sub-project | Depends on |
|---|-------------|------------|
| **1** | **Core API server** | none |
| 2 | Templates, sending console, responsive signing | 1 |
| 3 | Accounts and identity | 1 |
| 4 | Desktop app | 1 (PDF engine); 2 (template format) |
| 5 | Long tail | 1–3 |

### 7.1 Sub-project 1: Core API server

**Scope:**

- workspace, CLI (`serve`, `migrate`, `seed`, `keys`), config
- SQLite/PostgreSQL, disk/S3 storage
- OAuth: authorization code, JWT grant, refresh, userinfo, consent
- built-in user accounts
- integration keys
- envelopes: create, send, get, list, update status (void), delete/restore drafts
- recipients: signer, CC, certified delivery; routing order
- documents: base64 JSON and multipart binary uploads
- tabs: signHere, initialHere, dateSigned, text, checkbox, fullName, email, company, title; absolute and anchor positioning (the sub-project 1 design, §2.3, widens the list to 18 tab types)
- `createRecipientView` (embedded) and email signing
- access-code authentication
- consumer disclosure
- envelope custom fields
- Connect: account-level configurations and envelope-level `eventNotification`, JSON format, HMAC
- completion: flatten, certificate, PAdES seal, downloads
- Gotenberg sidecar support
- the signing UI (guided page view and simple mode)

**Done when:** these `code-examples-*` scenarios pass unmodified under
Node, Python, Java and C#: embedded signing, signing via email, send binary
docs, list envelopes, envelope info, envelope recipients, envelope docs
list, get document, tab data, set tab values, access-code authentication,
envelope custom field data, delete/restore envelope. The resulting sealed
PDFs also validate in an independent PAdES validator.

### 7.2 Sub-project 2: Templates, sending console, responsive signing

Templates API (create, use, add document, set template tab values);
composite templates; the signxline template format and Typst rendering;
a web console for non-developers (send, track, field placement on PDFs);
embedded sending and embedded console views; bulk send; responsive
(reflowed) signing; reminders and expiration; scheduled sending and
delayed routing; conditional recipients and pause/unpause workflow; in-person
signing; document visibility; PHP and Ruby SDK smoke tests. Done when the
matching `code-examples-*` scenarios pass.

### 7.3 Sub-project 3: Accounts and identity

Plan 3.2 adds users, invitations, groups, permission profiles and shared
access through authorizations. See the [spec](../specs/2026-12-29-signxline-plan-3.2-users-permissions-design.md) and [plan](../plans/2026-12-29-signxline-plan-3.2-users-permissions.md).

Plan 3.1 adds bring-your-own OIDC, with zeroauthy as the reference IdP. See the
[spec](../specs/2026-12-29-signxline-plan-3.1-byo-oidc-design.md) and
[plan](../plans/2026-12-29-signxline-plan-3.1-byo-oidc.md).

Other work includes brands; signing groups; SMS delivery
and SMS/phone authentication; account settings, password rules, custom
fields and tab settings; envelope-level audit events API (`audit_events`
itself moved to Plan 1.3; sub-project 1 design, §17). Done when the
matching `code-examples-*` scenarios pass and a zeroauthy-federated user
completes the SDK flows.

### 7.4 Sub-project 4: Desktop app

Tauri app on Linux, macOS and Windows: offline PDF fill and sign; template
editor; starter template library; `.docx` import (via a configured sidecar
when present); connection to a server; send for signature; signed and
notarised release builds.

### 7.5 Sub-project 5: Long tail

Chosen from what users ask for: the remaining eSignature areas (e.g.
PowerForms, chunked uploads, folders, document generation, payments,
cloud storage), LTV (PAdES B-LT/B-LTA), and possibly the Click, Rooms or
WebForms APIs.

## 8. Decided by the maintainer

- Clean-room, DocuSign-compatible e-signature platform modelled on the
  zeroauthy process.
- Apache-2.0 licence; usable by businesses and consumers.
- Rust, because the desktop app shares the core.
- First user: small businesses sending contracts through the eSignature
  REST API. API server first.
- Both self-hosted and hosted; PostgreSQL alongside SQLite.
- OAuth built in, plus bring-your-own identity provider (zeroauthy-capable).
- Signing must be easy and work on mobile.
- Desktop app: offline fill and sign; create contracts from templates and
  edit them; starter templates shipped plus user imports.
- Name: signxline.
- Roadmap first, then breakdowns and estimates.
- Observation of DocuSign's live behaviour only with the maintainer's prior,
  case-by-case approval; the account owner may be someone else.
- Another developer may build part or all of it; the repo doubles as a
  contributor's first project.

## 9. Calls made by the assistant (open to change)

- Sub-project order and contents (§7), including Gotenberg in sub-project 1
  because DocuSign's own "signing via email" example sends HTML and Word
  documents.
- Signing UX defaults (guided page view for PDFs, reflowed for templates,
  simple mode always available).
- PDF stack (§4.4), PAdES level, and the default self-generated seal
  certificate.
- Tauri for desktop; Typst and a ProseMirror-style JSON template format.
- Built-in accounts in sub-project 1, BYO OIDC in sub-project 3.
- Starter template list and the CC BY 4.0 sources.
- Prohibition on reading/adapting AGPL PDF code.

### 9.1 Further calls from the design review

- **Next documents:** (1) a breakdown with estimates for all five
  sub-projects (the maintainer asked for this after the roadmap); then
  (2) the detailed sub-project 1 design; then (3) sub-project 1 plans in
  zeroauthy's `docs/superpowers/plans/` style.
- **Spike gates:** sub-project 1 starts with time-boxed spikes:
  - hayro text-position extraction for anchor tabs
  - lopdf incremental update and flattening
  - a PAdES B-B seal that validates in pyHanko
  - each SDK's handling of a non-DocuSign OAuth host over local TLS

  Dependent tasks are committed only after their spike passes. A failed
  spike reopens the matching §4.4 choice.
- **Hosted mode in sub-project 1 is a design property, not a launch.**
  Sub-project 1 delivers multiple accounts per instance, cross-account
  isolation tests, PostgreSQL and S3. Self-serve sign-up, quotas, abuse
  controls and an external KMS for data keys belong to sub-project 3.
- **Conformance fallbacks, in order of preference:**
  1. Implement the extra endpoints a scenario calls, even if they're outside the listed scope.
  2. Configure the launcher through its own config or environment files.
  3. Use local DNS/TLS for the dev hostname.

  Patching example source is not allowed. Dropping a scenario or a language
  needs a `decisions.md` entry and the maintainer's sign-off.
- **Legal text:** the builder writes original plain-language placeholder
  wording for the default consumer disclosure and the certificate of
  completion. Both are marked as placeholders and must be reviewed by the
  maintainer (and ideally counsel) before a 1.0 release. Operators can
  replace them per account.
- **Repository:** create a local git repo named `signxline` now. Don't
  publish crates or a public repository until the maintainer clears the
  trademark search. (The maintainer dropped this condition on 2026-12-25.)
- **Test bars for sub-project 1:**
  - a PDF corpus of at least 200 files (real-world plus malformed), with
    the parser fuzzed in CI
  - sealed output validated by both pyHanko and the EU DSS validator in CI
  - an Adobe Reader check by hand at each release
  - signing page budget: under 150 KB of gzipped JS/CSS, a required check.
    Interactive within 5 s on a Moto G-class profile with Fast-3G throttling
    is a target, measured on hardware like production's and never a required
    check (maintainer, 2026-12-24; see CONTRIBUTING.md, "Tests that depend on
    speed")

## 10. Left to the builder

The crate boundaries; the web framework and SQL layer; the front-end
framework; how the contract is turned into Rust types; job-queue design;
ID formats where DocuSign documents none; rendering resolutions and
caching; the dev-TLS helper; the conformance harness design per language.
