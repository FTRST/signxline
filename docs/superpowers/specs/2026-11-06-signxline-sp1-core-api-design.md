# signxline — Sub-project 1 Design: Core API Server

- **Status:** In use: the merged Plans 1.1, 1.2 and 1.4a are built on it
- **Date:** 2026-11-06
- **Scope:** sub-project 1 of 5
- **Parents:** `2026-11-06-signxline-roadmap-design.md` (the "roadmap"),
  `2026-11-06-signxline-breakdown-estimates.md` (the "breakdown"). Both
  are approved. This document refines them and doesn't repeat them; where
  they conflict, this document wins for sub-project 1.

## 1. Purpose and success criteria

Sub-project 1 delivers a self-hostable `signxline` server. With it, a
small business's software can do all of this through DocuSign's official
eSignature SDKs, changing only configuration:

1. get a token (JWT grant or authorization code)
2. create and send an envelope with PDF, HTML or Word documents
3. let signers sign by email link or embedded view, on a phone
4. get notified over Connect
5. download the sealed PDF and certificate of completion

### 1.1 Done when

1. **Conformance (roadmap §7.1):** these 13 scenarios pass under Node,
   Python, Java and C#, run from DocuSign's MIT `code-examples-*`
   repositories without changing their source:

   | # | Scenario | SDK calls exercised |
   |---|----------|---------------------|
   | 1 | Embedded signing | `createEnvelope`, `createRecipientView` |
   | 2 | Signing via email (HTML + DOCX + PDF) | `createEnvelope` with anchor `signHereTabs`, CC recipient |
   | 3 | Send binary documents | `createEnvelope` as `multipart/form-data` |
   | 4 | List envelopes | `listStatusChanges` with `from_date` |
   | 5 | Envelope info | `getEnvelope` |
   | 6 | Envelope recipients | `listRecipients` |
   | 7 | List envelope documents | `listDocuments` |
   | 8 | Download a document | `getDocument` (by ID, `combined`, `archive`, `certificate`) |
   | 9 | Envelope tab data | `getFormData` |
   | 10 | Set tab values | `textTabs`, `numericalTabs` with `localePolicy`, envelope `customFields`, `createRecipientView` |
   | 11 | Access-code authentication | signer `accessCode` |
   | 12 | Envelope custom field data | `listCustomFields` |
   | 13 | Delete/restore envelope | `foldersApi.list`, `foldersApi.moveEnvelopes` (recycle bin and back) |

2. **End-to-end:** for scenarios 1, 2, 10 and 11, a Playwright "signer
   bot" completes the signing on a 390×844 mobile viewport. The resulting
   `combined` PDF must get a **full pass** in both pyHanko and the EU DSS
   validator:
   - the run's instance CA is configured as a trust anchor in both
     validators
   - the signature is PAdES **B-T**, timestamped by a throwaway RFC 3161
     test TSA that runs inside the harness
   - the same documents sealed without a TSA must pass as **B-B**

   veraPDF reports PDF/A-2b conformance, but that is recorded only and
   is not a gate.

3. **Quality bars (roadmap §9.1):**
   - a PDF corpus of at least 200 files with no parser crash
   - a fuzzing target in CI
   - the signing page under 150 KB of gzipped JS/CSS, interactive within 5 s on a Moto G-class profile with Fast-3G throttling
   - no WCAG 2.2 AA failures reported by axe

4. **Contributor-ready:** a new contributor can go from clone to green
   tests with `make dev` and `make test`, following README and
   CONTRIBUTING alone.

## 2. Scope

### 2.1 OAuth and discovery

- `GET /oauth/auth`: authorization code, with `code_challenge` (S256) when sent; `prompt=login`; the consent screen.
- `POST /oauth/token` with these grants:
  - `authorization_code`
  - `urn:ietf:params:oauth:grant-type:jwt-bearer`
  - `refresh_token`
- `GET /oauth/userinfo`
- `GET /oauth/logout`: clears the login session and redirects to an allowed URI.

Scopes recognised: `signature`, `impersonation`, `extended`. Others are
accepted and ignored, and each one is logged as a decision.

### 2.2 REST operations (under `/restapi/v2.1/accounts/{accountId}`)

| Area | Operations |
|------|------------|
| Account | `GET /` (account information, minimal fields) |
| Envelopes | `POST /envelopes`, `GET /envelopes` (`listStatusChanges`: `from_date`, `to_date`, `status`, `envelope_ids`, `folder_ids`, `count`, `start_position`, `include`), `GET /envelopes/{id}`, `PUT /envelopes/{id}` (send a draft, void, `resend_envelope`), `PUT /envelopes/status` |
| Recipients | `GET/POST/PUT/DELETE /envelopes/{id}/recipients`, `DELETE …/recipients/{rid}` |
| Recipient tabs | `GET/POST/PUT/DELETE …/recipients/{rid}/tabs` |
| Documents | `GET /envelopes/{id}/documents`, `GET …/documents/{docId}` (including `combined`, `archive`, `certificate`, `certificate=true`), `PUT …/documents` (add to a draft), `PUT …/documents/{docId}` (binary), `DELETE …/documents` |
| Document tabs | `GET …/documents/{docId}/tabs` |
| Pages | `GET …/documents/{docId}/pages`, `GET …/pages/{n}/page_image` |
| Form data | `GET /envelopes/{id}/form_data` |
| Custom fields | `GET/POST/PUT/DELETE /envelopes/{id}/custom_fields` |
| Views | `POST /envelopes/{id}/views/recipient` |
| Folders | `GET /folders`, `GET /folders/{folderId}`, `PUT /folders/{folderId}` (move envelopes) |
| Audit | `GET /envelopes/{id}/audit_events` |
| Connect | `GET/POST/PUT /connect`, `GET/DELETE /connect/{connectId}`, `GET/POST /connect/secret`, `DELETE /connect/secret/{keyId}` |
| Consumer disclosure | `GET /consumer_disclosure`, `GET/PUT /consumer_disclosure/{langCode}`, `GET /envelopes/{id}/recipients/{rid}/consumer_disclosure[/{langCode}]` |

The envelope definition also carries an envelope-level `eventNotification`
in sub-project 1. Any operation a conformance scenario turns out to need
is added under the roadmap's §9.1 fallback rule 1, and recorded here and
in the matrix.

### 2.3 Model coverage

- **Recipient types:** `signers`, `carbonCopies`, `certifiedDeliveries`.
  Recipient fields: `routingOrder`, `clientUserId` (embedded),
  `accessCode`, `note`, `emailNotification` (subject and body only),
  `requireIdLookup=false` only.
- **Tab types:**
  - `signHereTabs`, `initialHereTabs`, `dateSignedTabs`, `fullNameTabs`
  - `firstNameTabs`, `lastNameTabs`, `emailAddressTabs`, `emailTabs`
  - `companyTabs`, `titleTabs`, `textTabs`, `numberTabs`, `numericalTabs` (with `localePolicy`)
  - `dateTabs`, `checkboxTabs`, `radioGroupTabs`, `listTabs`, `noteTabs`

  Common tab fields: `documentId`, `pageNumber`, `xPosition`/`yPosition`,
  `anchorString`/`anchorXOffset`/`anchorYOffset`/`anchorUnits`/
  `anchorIgnoreIfNotPresent`/`anchorCaseSensitive`/`anchorMatchWholeWord`,
  `tabLabel`, `value`, `locked`, `required`, `width`/`height`, `font`/
  `fontSize`/`bold` (text-like tabs), `optional` (signHere).
- **Documents:** inline `documentBase64` or multipart parts referenced by
  `documentId`. `fileExtension` covers `pdf`, `html`/`htm`, `txt`, `docx`,
  `doc`, `xlsx`, `xls`, `pptx`, `rtf`, `odt`, `png`, `jpg` (non-PDF only
  via the conversion sidecar, §7). Also `name`, `order`,
  `transformPdfFields` (AcroForm fields become tabs).
- **Envelope fields:**
  - `emailSubject`, `emailBlurb`, `status` (`created`/`sent`)
  - `documents`, `recipients`, `customFields` (text and list), `eventNotification`, `brandId` (ignored, logged)
  - `envelopeIdStamping` (stamp the envelope ID in the page header)
  - `allowReassign=false` only

Unrecognised fields are accepted and ignored, never rejected, so SDK
requests built against a newer spec still succeed. Each class of ignored
field is listed in the compatibility matrix.

### 2.4 Out of scope (later sub-projects)

- templates, composite templates, bulk send, reminders and expiration (`notification`), scheduled sending, delayed routing, conditional recipients
- in-person signers, editors, agents, intermediaries, witnesses, notaries
- sender, correct, edit and console views
- brands, signing groups, users API, groups, permission profiles
- SMS, phone and ID verification
- responsive (reflowed) signing
- payments, PowerForms, chunked uploads, bulk recipients
- signer attachments
- BYO OIDC, self-serve sign-up

## 3. Architecture

### 3.1 Process model

One binary, `signxline`, runs:

- **HTTP server:** REST API, OAuth, the signing app, static assets.
- **Worker pool:** durable jobs for rendering, conversion, completion, Connect and email.
- **Render worker:** PDF parsing and rendering in a **child process**
  with memory, CPU-time and wall-clock limits. One crash or runaway file
  can't take down the server. The parent talks to it over stdin/stdout
  with length-prefixed messages.

`signxline serve --role=api|worker|all` (default `all`) lets the hosted
deployment split them later. All roles share one database and one blob
store.

### 3.2 Workspace

The roadmap's §4.1 layout, with these sub-project 1 crates: `signxline-pdf`,
`signxline-core`, `signxline-store`, `signxline-oauth`, `signxline-api`,
`signxline-connect`, `signxline-convert`, `apps/signxline`,
`apps/signing-ui`.

- `signxline-pdf` must not depend on any other signxline crate. It is the
  desktop app's engine.
- `signxline-core` holds pure domain logic (state machines, validation,
  routing, audit-event creation) and does no I/O.

### 3.3 Request flow

```
SDK ──HTTPS──▶ axum router
                ├─ /oauth/*          → signxline-oauth
                ├─ /restapi/v2.1/*   → auth (Bearer) → account scope check
                │                      → signxline-api handler
                │                      → signxline-core (rules) → store (Tx)
                │                      → enqueue jobs (same Tx)
                └─ /signing/*        → signing session → signing-ui assets + JSON API
worker ── claims job ── render / convert / complete / connect / email
```

Jobs are written in the same transaction as the state change that caused
them (outbox pattern), so a commit never loses its follow-up work.

## 4. Data model

The tables below are the logical model. Physical schema and migrations
are the builder's.

| Entity | Key fields |
|--------|------------|
| `account` | `id` (GUID), `name`, `seal_key_id`, `settings` (JSON), `created_at` |
| `user` | `id` (GUID), `email`, `name`, `password_hash` (argon2id), `totp_secret` (encrypted), `status` |
| `membership` | `user_id`, `account_id`, `is_default`, `role` (`admin` or `sender`) |
| `integration_key` | `id` (GUID, the `client_id`), `account_id`, `name`, `secrets[]` (hashed), `redirect_uris[]`, `rsa_public_keys[]` (with `kid`), `allowed_scopes` |
| `consent` | `user_id`, `integration_key_id`, `scopes`, `granted_at` |
| `envelope` | `id` (GUID), `account_id`, `sender_user_id`, `status`, timestamps for each status, `email_subject`, `email_blurb`, `current_routing_order`, `folder` (`draft`, `inbox`, `sentitems`, `recyclebin`), `void_reason`, `purge_state` |
| `document` | `envelope_id`, `document_id` (caller-supplied string), `order`, `name`, `source_blob`, `pdf_blob` (after conversion), `page_count`, `page_sizes`, `sha256` |
| `recipient` | `envelope_id`, `recipient_id` (caller-supplied), `recipient_id_guid`, `type`, `routing_order`, `name`, `email`, `client_user_id`, `access_code_hash`, `status`, timestamps, `delivery_ip`, `signing_ip`, `user_agent`, `disclosure_accepted_at`, `decline_reason` |
| `tab` | `envelope_id`, `tab_id` (GUID), `recipient_id`, `document_id`, `type`, `label`, resolved `page`/`x`/`y`/`w`/`h`, `anchor` spec, `value`, `locked`, `required`, `props` (JSON for type-specific fields) |
| `custom_field` | `envelope_id`, `field_id`, `kind` (text or list), `name`, `value`, `show`, `required`, `list_items` |
| `adopted_signature` | `envelope_id`, `recipient_id`, `kind` (`signature` or `initials`), `method` (drawn, typed or uploaded), `image_blob`, `font` |
| `audit_event` | `envelope_id`, `seq`, `at`, `actor`, `action`, `details` (JSON), `prev_hash`, `hash` |
| `connect_config` | `id`, `account_id`, `url`, `events[]`, `include_*` flags, `hmac_enabled`, `enabled`, `all_users` |
| `hmac_key` | `id`, `account_id`, `secret` (encrypted), `created_at`, `active` |
| `connect_delivery` | `id`, `config_id` or envelope-level marker, `envelope_id`, `event`, `payload_blob`, `attempts`, `next_attempt_at`, `last_status` |
| `job` | `id`, `kind`, `payload`, `run_at`, `attempts`, `locked_by`, `locked_until`, `last_error` |
| `email_outbox` | `id`, `to`, `template`, `vars`, `status`, `attempts` |
| `blob` | `id`, `account_id`, `sha256`, `size`, `content_type`, `encrypted_dek`, `storage_key` |

**IDs:** envelope, account, user, integration key and tab IDs are
lower-case GUIDs, matching the documentation's examples.
`documentId` and `recipientId` are caller-supplied strings: positive
integers as strings, per the documentation. Both are validated.

**Encryption:** each blob is encrypted with AES-256-GCM under its own
data key. The data key is wrapped by the account key, and the account
key by the instance master key, which comes from a file or environment
variable in sub-project 1. An external KMS can plug in later behind a
trait. TOTP secrets, HMAC secrets and the seal private keys use the same
scheme.

## 5. OAuth and accounts

### 5.1 Hosts

Configuration names one or more **OAuth hosts** (for example
`auth.example.com`) and one or more **REST hosts**. They may share a
listener.

- `/oauth/userinfo` returns, for each membership: `account_id`,
  `account_name`, `is_default`, and `base_uri` = `https://<rest host>`.
  It also returns `sub`, `name`, `email`, `given_name` and `family_name`.
- The SDKs build OAuth URLs as `https://` + host, and the JWT `aud` is
  the bare host name. This was confirmed in `docusign-esign-node-client`
  `src/ApiClient.js` (MIT) and confirmed for all four SDKs in Spike D (D-0001).
  So TLS is mandatory on the OAuth host, and the accepted `aud` values
  are exactly the configured OAuth host names.

### 5.2 JWT bearer grant

- The assertion is RS256-signed (see D-0007, D-0008) by a key registered
  on the integration key. Required claims: `iss` = integration key ID; `sub` = user GUID;
  `aud` = an OAuth host; `iat` and `exp`, with at most 1 hour between
  them and 60 s of leeway; `scope` space-separated.
- If the user hasn't consented to the integration key for the requested
  scopes, the response is `400 {"error":"consent_required"}`. The SDK and
  examples rely on this exact code.
- Consent is granted through the authorization code flow, or
  pre-granted by an administrator with `signxline seed` or
  `signxline consent grant`. The conformance harness uses the
  pre-granted route.
- The token response has `access_token`, `token_type` (`Bearer`) and
  `expires_in`, and no refresh token.

### 5.3 Authorization code

- Confidential clients authenticate with HTTP Basic using the
  integration key and a secret. Public clients use PKCE and no secret.
- Codes are single-use and last 2 minutes.
- Refresh tokens are opaque, stored hashed, and rotate on every use. A
  reused refresh token revokes the whole family.
- Access tokens are signed JWTs (ES256 only in sub-project 1, instance key
  with `kid`; revised after Plan 1.0 review, see D-0009) carrying `sub`, the account memberships, scopes, `iss` and
  `exp`. Lifetime is 8 hours, matching the documented default. They are
  validated locally on each request. The exact access-token format is
  not part of the contract: SDKs treat it as opaque.

### 5.4 Built-in login and accounts

- Password login (argon2id) with optional TOTP. Login pages are
  server-rendered, original, and use the same visual tokens as the
  signing app.
- Rate limiting on login, token, access-code and TOTP attempts, keyed by
  account, user and IP.
- `signxline seed <file.yaml>` declares accounts, users, memberships,
  integration keys (with public keys and redirect URIs), pre-granted
  consent and Connect configs. `signxline account create` and
  `signxline user create` cover the same ground interactively.
- **Authorization:** every REST call checks that the token's user is a
  member of `{accountId}`. A wrong account gives `401` with
  `USER_AUTHENTICATION_FAILED`, or `404` for resources in another
  account. The exact codes are taken from the documentation's error-code
  list, with any gaps logged as decisions. Cross-account isolation has a
  dedicated test suite that runs every operation with a token from
  another account.

## 6. Envelope lifecycle and routing

### 6.1 States

```
created ──send──▶ sent ──first recipient opens──▶ delivered ──all required done──▶ completed
   │                │                                │
   │                ├──────────────── void ──────────┤──▶ voided
   │                └──── any signer declines ───────┴──▶ declined
   └── delete (move to recyclebin) / purge
```

- **Recipient states:** `created` → `sent` (their routing order is
  reached and the email goes out, or embedded becomes available) →
  `delivered` (opened) → `completed` (signed), or `declined`.
  Certified-delivery recipients complete when they view. CC recipients
  are `completed` once the envelope completes, and get a copy then.
- **Routing:** recipients with the lowest pending `routingOrder` are
  active together. When all of them are complete, the next order
  activates. `currentRoutingOrder` is reported.
- **Correction:** drafts are fully editable. After sending, only the
  operations the docs allow on sent envelopes are honoured: adding and
  updating recipients who haven't acted yet, changing their tabs, void,
  resend. Others get the documented error, or a logged-decision error
  where the docs are silent.
- **Folders:** system folders are `draft`, `inbox`, `sentitems` and
  `recyclebin`. Moving an envelope to `recyclebin`:
  - a draft is deleted after the retention period (30 days default, configurable)
  - an in-process envelope is voided
  - a completed envelope is only hidden

  Moving it back to `sentitems` or `inbox` restores it, unless it was
  purged. This is the behaviour "delete/restore" needs. Edge cases that
  are unclear get `decisions.md` entries.
- **Events:** every transition appends an audit event (§9.4) and
  enqueues Connect and email work as applicable.

### 6.2 Create and send

`POST /envelopes` validates the definition and stores documents as
blobs. **Preparation** does three things:

1. converts non-PDF documents (§7)
2. extracts page sizes and text positions
3. resolves anchor tabs (§8)

How it runs depends on the status sent:

- **`status=sent`:** preparation runs **inline in the API process**,
  using that process's own render-worker child and the conversion
  sidecar. It doesn't go through the job queue, so it works the same
  with `--role=api`.
  - Budget: 30 s, plus 20 s for each non-PDF document, capped at 120 s.
    Scenario 2 (HTML + DOCX + PDF) therefore gets 70 s.
  - On failure or timeout, nothing is committed and the caller gets the
    error, so there is no half-created envelope.
- **`status=created`:** the draft is committed at once and a
  `prepare_envelope` job runs in the background.
  - If background preparation fails, the draft is kept with a
    `preparation_error` (a code and the affected `documentId`). `GET`
    returns it in the envelope's and document's `errorDetails`.
  - Editing the draft clears the error and prepares it again.
  - Sending a draft always re-runs preparation inline. If it fails, the
    send fails with the same error and the draft stays a draft.

Everything after the send is asynchronous.

## 7. Documents and conversion

- **PDF input:**
  - Parse in the render worker. Reject encrypted PDFs that need a password
    (documented error), and corrupt files that can't be repaired.
  - Normalise to a working copy. Keep the original bytes for the archive.
  - Never execute embedded JavaScript, and remove it along with other
    active content when flattening.
- **Non-PDF input** goes to the conversion sidecar:
  - Configured with `convert.gotenberg_url`.
  - HTML uses Gotenberg's Chromium route, with network access blocked
    except for `data:` URIs (no fetching remote assets).
  - Office formats and `txt`/`rtf` use the LibreOffice route; images are
    wrapped into a PDF locally.
  - Timeout 30 s per document.
  - With no sidecar configured, non-PDF documents fail with the
    documented unsupported-file error. `GET` of the account's unsupported
    file types (out of scope as an endpoint) is mirrored in the docs.
- `transformPdfFields=true` turns AcroForm fields into tabs owned by the
  recipient named by `tabLabel` matching or the first signer, as the
  docs describe. The original form fields are removed from the working
  copy.
- **Page images** are rendered on demand at 3 widths (480, 960, 1600 px)
  as WebP with a PNG fallback, and cached in the blob store. The signing
  app requests the width that suits the device.

## 8. Tabs and anchors

- **Units:** DocuSign positions are in pixels at 72 DPI with the origin
  top-left, so they map 1:1 to PDF points with the y-axis flipped. The
  builder confirms this against the docs and logs it as D-0002.
  `anchorUnits` accepts `pixels`, `points`, `inches`, `mms` and `cms`.
- **Anchor resolution:**
  - Search the extracted text of every document for each `anchorString`:
    case-insensitive by default; whole-word only if
    `anchorMatchWholeWord`.
  - Matching runs on text normalised for ligatures and whitespace, but
    the reported position is the bounding box of the first glyph of the
    match.
  - Every occurrence gets a tab at that position plus the offsets. Anchor
    text in white or tiny fonts still counts; the examples depend on it.
  - With no match, the envelope fails with the documented anchor error,
    unless `anchorIgnoreIfNotPresent` is set.
- **Default sizes** come from the docs where documented (sign here,
  initials, and so on). Otherwise they are chosen and logged as
  decisions.
- **Values:**
  - Pre-filled `value` with `locked=true` is shown read-only.
  - `numericalTabs` validate and format per `localePolicy`.
  - `dateSignedTabs` are filled at completion in the account's date
    format (default `MM/dd/yyyy`; configurable).
  - `form_data` returns every tab's final value per recipient in the
    documented shape.
- **Envelope ID stamping:** when `envelopeIdStamping` is on, the envelope
  ID is drawn in small text at the top-left of every page at completion.

## 9. Signing experience

### 9.1 Entry points

- **Email:** when a recipient becomes active, the server sends an
  original-wording email with a signing link:
  `https://<signing host>/s/<token>`.
  - The token is 256-bit random, stored hashed, and bound to the
    recipient.
  - It's valid until the envelope is completed or voided, or for 120 days
    (configurable).
  - Each click starts a new short-lived signing session (cookie,
    `SameSite=Lax`, 20 minutes idle).
- **Embedded:** `POST views/recipient` with `clientUserId`, `userName`,
  `email`, `returnUrl` and `authenticationMethod` returns
  `{ "url": … }`.
  - The URL is single-use and lasts 5 minutes, as documented.
  - `frameAncestors` and `messageOrigins` are honoured through CSP
    `frame-ancestors`; the default denies framing.
  - On finish, the browser goes to `returnUrl?event=<event>`, where
    `<event>` is one of `signing_complete`, `decline`, `cancel`,
    `session_timeout`, `ttl_expired`, `viewing_complete`, `access_code_failed`
    or `exception` (values from the docs).
- **Access code:** asked for before anything is shown. Five failures
  lock the recipient for 15 minutes and are audited.

### 9.2 Flow

1. **Consumer disclosure:** the account's disclosure text, in the
   recipient's language if available. It must be accepted, and acceptance
   is recorded with time and IP. A per-account setting makes it required
   (the default) or off.
2. **Overview:** sender, subject, message, and the list of documents and
   pages.
3. **Guided page view (default):**
   - Page images load lazily.
   - Each field is a positioned HTML control scaled to the page.
   - The sticky bar shows "field N of M", and a primary button moves to
     the next required field (scrolling and zooming).
   - Pinch zoom works, and the page never scrolls sideways at default
     zoom.
4. **Simple mode:** a toggle on every screen. One field per card, with
   native inputs (`inputmode`, date pickers, `<select>` for lists).
   "Show in document" jumps to the field in page view.
5. **Adopt signature:** draw (pointer events, smoothing), type (a choice
   of 3 bundled OFL script fonts) or upload (PNG/JPG, background
   removed). Initials work the same way. The first adoption is reused
   for later fields in the envelope.
6. **Finish:** all required fields must be done.
   - The server re-validates every value.
   - The recipient becomes `completed`, with time, IP, user agent and a
     hash of the values recorded.
   - The done screen offers a download of their copy (watermarked
     "in progress" until the envelope completes).
7. **Other actions:**
   - **Decline:** reason required; the envelope goes to `declined`.
   - **Finish later:** values are saved and the link still works.
   - **Help:** shows the sender's contact details.

### 9.3 Implementation constraints

- The signing app ships as a static build inside the binary.
- Framework: Vue 3, Preact or plain TypeScript are acceptable. Vue 3
  matches zeroauthy's console; the budget favours a light build.
- It talks to `/signing/api/*` JSON endpoints scoped to the signing
  session. These are signxline's own API, not part of the DocuSign
  contract.
- No third-party requests. All fonts, icons and scripts come from the
  binary.
- Strings come from a message catalogue: English in sub-project 1,
  structured for later locales.

### 9.4 Audit trail

Every action is recorded as an `audit_event`: create, send, email sent,
link opened, access code failure or success, disclosure accepted, field
values submitted, signed, declined, voided, completed, downloaded.

Events are chained: `hash = SHA-256(prev_hash ‖ canonical-JSON(event))`.
The final hash goes into the certificate of completion and into the
sealed PDF's metadata.

The table is append-only: the application role has no `UPDATE` or
`DELETE` rights on it in PostgreSQL. SQLite enforces this with a
trigger. `GET audit_events` returns events in the documented shape.

## 10. Completion and evidence

When the last required recipient completes, a `complete_envelope` job:

1. **Flattens** each document: tab values, adopted signature and initial
   images, the dates, and optional envelope-ID stamps are drawn as page
   content. AcroForm fields and active content are removed. Output is
   PDF/A-2b where the input allows; otherwise a plain PDF, with the reason
   logged.
2. **Generates the certificate of completion** with krilla. It's an
   original layout containing:
   - envelope ID, subject, sender, status and timestamps
   - each document's name, page count and SHA-256
   - per recipient: name, email, the authentication used (none or
     access code), IP addresses, user agent, the signature image,
     disclosure acceptance, and timestamps (sent, viewed, signed)
   - the final audit hash
3. **Seals:**
   - Each flattened document, the combined PDF and the certificate get a
     PAdES B-B signature from the account's seal key. That is a CMS
     SignedData with `signing-certificate-v2`, a SHA-256 digest and a
     ByteRange covering the whole file.
   - The signature is B-T when `seal.tsa_url` is configured (an RFC 3161
     timestamp on the signature).
   - The seal certificate is generated per instance by default (ECDSA
     P-256, a self-signed "signxline instance CA" issuing a per-account
     seal certificate). Operators can configure their own PKCS#12 or PEM with an ECDSA P-256 or P-384 key; RSA seal keys are deferred, see D-0009 (revised after Plan 1.0 review).
4. **Stores** the sealed outputs. `combined` is the documents in order
   followed by the certificate, sealed as one file. `archive` is a ZIP of
   the sealed documents, the certificate and a JSON summary.
   `certificate` returns the certificate PDF alone.
5. Moves the envelope to `completed`, sends the completion emails to
   every recipient and CC, with a link to download, not an attachment by
   default, and enqueues Connect.

If completion fails, the job retries with backoff and keeps the envelope
in `delivered` with an internal "completing" flag. After 10 failures it
alerts through the log and metrics. Completion is idempotent.

## 11. Connect

- **Triggers:**
  - account-level configurations (`/connect`), for all users or listed
    users
  - envelope-level `eventNotification`
- **Events:**
  - envelope: `envelope-sent`, `envelope-delivered`,
    `envelope-completed`, `envelope-declined`, `envelope-voided`
  - recipient: `recipient-sent`, `recipient-delivered`,
    `recipient-completed`, `recipient-declined`,
    `recipient-authenticationfailed`
- **Payload:** JSON SIM format (`deliveryMode: SIM`), following
  DocuSign's MIT `connect.schema-v2.json`. `eventNotification` with
  `eventData.format = json` and `version = restv2.1` is supported. XML
  and the legacy aggregate formats are out of scope and rejected with a
  documented error.
- **Includes:** `includeData` options for documents, certificate of
  completion, recipients, tabs and custom fields. Documents go inline as
  base64 only when asked; large payloads are capped (configurable,
  default 25 MB).
- **HMAC:**
  - With HMAC enabled, up to 2 active account HMAC keys are created
    through `/connect/secret`.
  - Each delivery carries `X-DocuSign-Signature-1` (and `-2`):
    base64(HMAC-SHA256(key, raw body)). The header names are part of the
    documented wire contract and can't be renamed.
- **Delivery:**
  - `POST` with a 30 s timeout. Any 2xx counts as delivered.
  - Retries back off exponentially up to 24 hours, then the delivery is
    marked failed and the failure is visible through logs and metrics.
  - Order is kept per envelope.
- **SSRF guard:** private, loopback and link-local destinations are
  refused unless `connect.allow_private_targets` is set. The conformance
  harness sets it.

## 12. Email

- Sent over SMTP (STARTTLS or implicit TLS, with auth). The `log` driver
  writes `.eml` files for development and tests.
- Templates are original HTML plus plain-text, with the account name,
  the sender's name and the `emailBlurb` inserted. All values are
  HTML-escaped.
- Mail goes out through `email_outbox` with retries. Bounces aren't
  processed in sub-project 1.

## 13. Security

- **TLS:**
  - required for OAuth hosts and enforced for REST, except on loopback in
    `dev` mode
  - HSTS on TLS listeners
  - `signxline dev certs` creates a local CA and leaf certificates, and
    prints how to trust them per OS and runtime
- **Signing pages:** strict CSP (no inline scripts, `frame-ancestors`
  from the view request), and no `Referer` leakage (`no-referrer`).
- **CSRF:** login and consent forms use synchronizer tokens.
- **Untrusted files:** all uploaded files are limited in size (default
  25 MB per document, 100 MB per envelope) and only processed in the
  render worker or a sidecar.
- **Secrets:** never logged. Request logs redact `Authorization`,
  `documentBase64` and access codes.
- **Dependencies:** `cargo-deny` checks licences and advisories, and
  `cargo-audit` runs in CI.

## 14. Storage, jobs, configuration and CLI

- **Store:**
  - drivers for SQLite (WAL) and PostgreSQL 15 and later
  - one `storetest` suite run against both
  - migrations embedded in the binary
- **Blobs:** `disk` (directory) and `s3` (any S3-compatible endpoint, with
  path or virtual-host style).
- **Jobs:**
  - claimed with `SELECT … FOR UPDATE SKIP LOCKED` on PostgreSQL, and a
    single-writer lease on SQLite
  - leases with heartbeats; at-least-once delivery
  - every handler is idempotent
- **Configuration:** a YAML file with `SIGNXLINE_*` environment
  overrides. Sections: `server`, `hosts`, `store`, `blobs`, `crypto`,
  `email`, `convert`, `seal`, `connect`, `signing`, `limits`, `log`.
- **CLI:** `serve`, `migrate`, `seed`, `account create`, `user create`,
  `consent grant`, `keys rotate` (token-signing key, seal key),
  `dev certs`, `version`.
- **Observability:**
  - structured JSON logs with request IDs
  - `/healthz` and `/readyz`
  - Prometheus metrics at `/metrics` on a separate listener: requests,
    jobs, Connect deliveries, render times

## 15. Testing and conformance

### 15.1 Layers

| Layer | What |
|-------|------|
| Unit | `signxline-core` state machines and rules; anchor math; HMAC; JWT validation |
| Store | `storetest` on SQLite and PostgreSQL |
| Contract | every handler response validated against `api/esignature.yaml` in tests |
| PDF | golden renders (perceptual diff); round-trip flatten and seal; pyHanko and EU DSS validation in CI (as external tools in containers); corpus of 200+ files; `cargo-fuzz` targets for the parser and the anchor search |
| Browser | Playwright: signing flows on mobile and desktop viewports; axe accessibility; Lighthouse performance budget |
| Isolation | every operation repeated with a foreign-account token |
| Conformance | §15.2 |

### 15.2 Conformance harness

DocuSign's MIT `code-examples-{node,python,java,csharp}` repositories
come with their own test suites. Those suites hard-code
`account-d.docusign.com` as the OAuth host and
`https://demo.docusign.net/restapi` as the REST base path (for example
`code-examples-node/test/constants.js`,
`code-examples-python/app/tests/test_config.py`,
`code-examples-csharp/launcher-csharp.Tests/TestConfig/TestConfig.cs`,
`code-examples-java/src/test/java/tests/common/TestConfig.java`).
Since their source must not change, the harness does the following:

1. **Pinning:** each example repository is pinned to a commit in
   `tests/conformance/pins.toml`. The pin is cloned unmodified into a
   container.
2. **Isolated network:** the container runs on a private test network.
   Its DNS maps `account-d.docusign.com` and `demo.docusign.net` to the
   signxline test instance only. signxline serves a certificate for those
   names from a **throwaway test CA** that only the test container
   trusts:
   - Node: `NODE_EXTRA_CA_CERTS`
   - Python: append the test CA to the container's certifi bundle
     (`REQUESTS_CA_BUNDLE` / `SSL_CERT_FILE` are ignored by the SDK)
     (revised after Plan 1.0)
   - Java: a truststore via `-Djavax.net.ssl.trustStore`; the example
     tests run with the JUnit Platform Console Launcher over the
     unmodified compiled tests, because the pinned pom's surefire runs
     none (revised after Plan 1.0)
   - .NET: the container's system store

   This is fallback 3 from roadmap §9.1. It is recorded as decision
   D-0001 with these limits:
   - the test CA and the name mapping exist only inside the test
     containers
   - they are generated per run and never committed
   - they are never offered for use outside tests
   - signxline never presents those names anywhere else
3. **Configuration:** the integration key ID, user GUID, private key and
   signer email reach the examples through their documented config files
   or environment variables. The seed creates matching objects in
   signxline, with consent pre-granted.
4. **Running the scenarios:**
   - Where the example repository's own suite covers a scenario
     (embedded signing, signing via email, set tab values), that suite
     runs as-is, filtered to those tests.
   - For the other scenarios, a small **driver** per language lives in
     `tests/conformance/<lang>/`. It imports the example module
     unmodified and calls its exported function with arguments, as the
     example's own controller does, then asserts on the result. Drivers
     are signxline's own code (Apache-2.0).
5. **Signer bot:** for scenarios that need a signature, a Playwright
   script opens the signing URL (embedded) or the link from the `log`
   email driver. It adopts a typed signature, fills the required fields
   and finishes. Then the harness downloads `combined` and runs both
   validators.
6. **Recording:** results go to `docs/compat/matrix.md`, with the
   example repository commit, the SDK version, and pass or fail per
   scenario and language.

Spike D confirmed step 2 for the embedded-signing suites in all four languages; steps 3–4 (seed and consent, drivers) are proven in Plan 1.8. If an example can't
run this way, the roadmap's §9.1 fallback order applies. Dropping a
scenario or a language needs a decision entry and the maintainer's
sign-off.

## 16. Clean room and provenance for this sub-project

- **Sources:**
  - developers.docusign.com (eSignature REST reference and guides,
    including the authentication, Connect, anchor-tab, recipient-view,
    error-code and envelope-lifecycle guides)
  - `docusign/OpenAPI-Specifications`: `esignature.rest.swagger-v2.1.json`
    and `connect.schema-v2.json`, pinned commit recorded in `NOTICE` and
    in `x-source`
  - the MIT SDKs and examples listed above
  - ISO 32000-2, ETSI EN 319 142-1, RFC 5652, 3161, 5280, 6749, 7519,
    7523, 7636, and WCAG 2.2
- **Observation:** none without the maintainer's prior approval (roadmap
  §5.3).
- **First decisions to log:**
  - D-0001: test-network host mapping (§15.2)
  - D-0002: coordinate units (§8)
  - D-0003: tab default sizes
  - D-0004: recycle-bin semantics edge cases
  - D-0005: ignored request fields
  - D-0006: error codes where the docs list none
- **Original assets:** the UI, email wording, certificate layout, consumer
  disclosure placeholder text and logos are all original. The bundled
  fonts are OFL-licensed and listed in `NOTICE`.

## 17. Plans

The plans follow the breakdown §2 table (1.0–1.8) and its dependency
order.

This design widened the scope beyond the breakdown. The additions are
absorbed into the existing plans, and the breakdown's estimates are
updated to match:

- **1.3** also covers:
  - folders and the recycle bin, the minimal part needed for scenario 13
    and pulled forward from the long tail
  - `audit_events`, pulled forward from sub-project 3 because the audit
    trail exists anyway
  - the consumer-disclosure endpoints
- **1.4** also covers:
  - the nine extra tab types
  - `transformPdfFields`
  - the page and page-image endpoints
  - envelope-ID stamping
- **1.7** also covers Connect secret management. Each plan's document lists the exact sections of this design it
implements. Milestone M1 (first envelope) comes partway through 1.6. The
order:

1. **1.0 spikes:** decide hayro, lopdf, PAdES with pyHanko, and SDK TLS
   and host mapping.
2. **1.1 foundation.**
3. In parallel: **1.2 OAuth** and **1.4 PDF engine**.
4. **1.3 contract and envelopes.**
5. **1.5 signing.**
6. **1.6 completion.**
7. **1.7 Connect and conversion.**
8. **1.8 conformance and release.**

## 18. Decided

- Everything in roadmap §8, plus the maintainer's approval of the roadmap
  and the breakdown on 2026-11-06.
- **Repository:** the git repository at the project root (currently the
  `dotusign/` directory, created 2026-11-06). All paths in the plans are
  relative to the repository root. Renaming the directory to `signxline`
  is the maintainer's choice and changes nothing else.
- **Process reference:** zeroauthy's `docs/superpowers/` layout and its
  `CLEAN_ROOM.md`, as published at https://github.com/occupysaas/zeroauthy.

## 19. Calls made in this document (open to change)

- The exact operation, recipient and tab lists in §2. They're chosen to
  cover the 13 scenarios plus the obvious neighbours a real integration
  needs.
- Inline preparation on send, with a budget of 30 s plus 20 s per non-PDF document (cap 120 s); background preparation for drafts, with a sticky `preparation_error`.
- The child-process render worker.
- Access-token format (signed JWT, 8 hours), refresh rotation, and
  single-use codes lasting 2 minutes.
- Signing link lifetime and session timeouts; lockout after 5
  access-code failures.
- Page-image widths and formats.
- Hash-chained, database-enforced append-only audit trail.
- Certificate contents; seal key hierarchy; PDF/A-2b where possible, recorded but not gated.
- The validation gate: a full pass with the test CA trusted, at B-T via a test TSA, plus B-B without one.
- Connect: JSON SIM only, retry schedule, 25 MB cap, SSRF guard.
- The conformance harness's isolated DNS and test CA approach, and the
  per-language drivers.
- Size limits (25 MB per document, 100 MB per envelope).

## 20. Left to the builder

- physical schema
- the SQL library
- how the contract becomes Rust types (generated or hand-written)
- the signing app's framework within the budget
- smoothing and rendering details for drawn signatures
- golden-render tolerances
- metric names
- job-claim tuning
- exact retention defaults where not stated
- the per-language driver structure
