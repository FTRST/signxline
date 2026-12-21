# Who builds what in the sub-project 1 design

The briefs in this folder restate the
[breakdown](../superpowers/specs/2026-11-06-signxline-breakdown-estimates.md),
which is older than the
[sub-project 1 design](../superpowers/specs/2026-11-06-signxline-sp1-core-api-design.md).
So some parts of the design are in no brief's scope, and others are shared by
several plans. This page names one owner for each part. "§" is a section of
the design.

The **Basis** column says where the owner comes from:

- **brief**: the plan's brief, the breakdown or design §17 names the part.
- **spec**: only a plan's reviewed spec or implementation plan names it. The
  Plan 1.3 spec is in [#56](https://github.com/occupysaas/signxline/pull/56).
- **section**: none of these names it, but the plan's brief lists its design
  section as a source.
- **proposed**: this page suggests the owner, because no document names one or
  because the part fits another plan better. The less obvious ones are
  explained under [Proposed owners](#proposed-owners).

A plan's spec may still move a part. The pull request that moves it changes
this page too.

## Operations (§2.1, §2.2)

| Operations | Owner | Basis | Shared with |
|---|---|---|---|
| `/oauth/auth`, `/oauth/token`, `/oauth/userinfo` | 1.2 | brief | |
| `/oauth/logout` | 1.2 | spec | |
| `GET /` (account) | 1.3 | spec | |
| `POST /envelopes`, `GET /envelopes`, `GET` and `PUT /envelopes/{id}` | 1.3 | brief | Resend: 1.5 sends the email |
| `PUT /envelopes/status` | 1.3 | spec | |
| `…/recipients`, `…/recipients/{rid}` | 1.3 | brief | |
| `…/recipients/{rid}/tabs`, `…/documents/{docId}/tabs` | 1.4b | brief | |
| `…/documents`, `…/documents/{docId}` | 1.3 | brief | |
| `…/documents/combined`, `archive`, `certificate`, and `certificate=true` | 1.6 | brief | 1.3 answers "not in this release" until then |
| `…/pages`, `…/pages/{n}/page_image` | 1.4b | brief | 1.4a renders the pixels |
| `GET …/form_data` | 1.4b | proposed | 1.5 saves the values signers enter |
| `…/custom_fields` | 1.3 | brief | |
| `POST …/views/recipient` | 1.5 | brief | |
| `/folders`, `/folders/{folderId}` | 1.3 | brief | |
| `GET …/audit_events` | 1.3 | brief | |
| `/connect`, `/connect/{connectId}`, `/connect/secret` | 1.7 | brief | |
| `/consumer_disclosure` and the recipient forms | 1.3 | brief | 1.5 shows the text and records acceptance |

## Envelopes, recipients and documents (§2.3, §4, §6, §7, §8)

| Part of the design | Owner | Basis | Shared with |
|---|---|---|---|
| State machine and routing rules (§6.1) | 1.3 | brief | |
| Reaching `delivered` and `declined`, and the `completed` of signers and certified deliveries (§6.1) | 1.5 | spec | |
| Reaching the envelope's `completed`, and with it that of carbon copies (§6.1, §10) | 1.6 | spec | |
| Correction after the send: recipients, void, resend (§6.1) | 1.3 | spec | |
| Correction after the send: tabs of recipients who haven't acted (§6.1) | 1.4b | proposed | |
| Recycle bin, for drafts and for sent and completed envelopes (§6.1) | 1.3 | brief | |
| Purge of deleted drafts (§6.1) | 1.3 | spec | |
| Preparation: the hook, called on every send (§6.2) | 1.3 | spec | |
| Preparation: page sizes, text and anchors; the `prepare_envelope` job for drafts and `preparation_error` (§6.2) | 1.4b | spec | 1.3 enforces the 30 s budget; 1.7 adds conversion and its extra time |
| Preparation: converting documents before the other steps (§6.2, §7) | 1.7 | spec | See [anchors](#proposed-owners) |
| Anchors on converted documents (§6.2, §8) | later of 1.4b and 1.7 | proposed | |
| Conversion of HTML, Word and Excel (§2.3, §7) | 1.7 | brief | |
| Conversion of `txt`, `rtf`, `odt`, `pptx`, `png` and `jpg` (§2.3, §7) | 1.7 | spec | |
| Opening PDFs, refusing encrypted and corrupt ones (§7) | 1.4b | spec | 1.4a has the checks; 1.4b returns the documented error |
| Render worker and its limits (§3.1) | 1.4b | brief | |
| Tab types, their fields and units, default sizes (§2.3, §8) | 1.4b | brief | |
| `transformPdfFields` (§7) | 1.4b | brief | 1.3 stores the flag; 1.4a reads and removes the fields |
| `numericalTabs` and `localePolicy` (§8) | 1.4b | section | 1.5 applies the same rules to what a signer types |
| Dates in `dateSignedTabs` (§8) | 1.6 | section | |
| `envelopeIdStamping` (§2.3, §8) | 1.6 | spec | 1.4a draws the text; 1.4b accepts the field |
| `accessCode` (§2.3, §9.1) | 1.3 | spec | 1.5 asks for it, limits attempts and locks the recipient |
| `emailNotification` (§2.3) | 1.3 | spec | 1.5 uses it in the email |
| `eventNotification` (§2.3, §11) | 1.7 | brief | |
| Ignored and refused request fields, D-0005 (§2.3) | 1.3 | spec | Each later plan takes its own fields off the list |
| Tables `envelope`, `document`, `recipient`, `custom_field`, `audit_event` (§4) | 1.3 | spec | 1.4b adds the page columns, 1.5 the signing columns |
| `document.pdf_blob`, the working copy (§4, §7) | 1.4b | proposed | 1.7 fills it for converted documents |
| Tables `tab` (1.4b), `adopted_signature` (1.5), `connect_config`, `hmac_key` and `connect_delivery` (1.7) (§4) | as named | proposed | |

## Audit trail, signing, completion, Connect and email (§9 to §12)

| Part of the design | Owner | Basis | Shared with |
|---|---|---|---|
| Audit table, hash chain and append-only guard (§9.4) | 1.3 | spec | The 1.6 brief lists the chain too; 1.3 builds it (#56) |
| Audit events of signing and of emails sent (§9.4) | 1.5 | section | |
| Audit events `completed` and `downloaded` (§9.4) | 1.6 | proposed | |
| Final audit hash in the certificate and the sealed PDF (§9.4, §10) | 1.6 | section | |
| Signing links, embedded view, sessions, signing flow (§9.1 to §9.3) | 1.5 | brief | |
| The signer's copy, watermarked "in progress" (§9.2) | 1.6 | proposed | 1.5 leaves the download off its done screen |
| Flattening, removal of active content (§7, §10) | 1.6 | brief | |
| Certificate of completion, sealing, seal keys (§10) | 1.6 | brief | |
| `account.seal_key_id` (§4) | 1.6 | spec | |
| Email over SMTP (§12) | 1.5 | brief | |
| `email_outbox`, templates, the `log` driver (§4, §12) | 1.5 | section | |
| Invitation emails (§9.1) | 1.5 | brief | |
| Emails on decline and void (§6.1, "as applicable") | 1.5 | proposed | |
| Completion emails (§10) | 1.6 | section | 1.5 brings the templates and the outbox |
| The download page that the completion email links to (§10) | 1.6 | proposed | |
| Connect configuration, payloads, HMAC, delivery (§11) | 1.7 | brief | |
| SSRF guard (§11) | 1.7 | section | |
| Connect events for changes made by 1.5 and 1.6 (§11) | 1.7 | section | See [Connect events](#proposed-owners) |
| The event `recipient-authenticationfailed` (§11) | later of 1.5 and 1.7 | proposed | |
| Tabs in Connect payloads (§11) | later of 1.4b and 1.7 | proposed | |
| Signed documents and the certificate in Connect payloads (§11) | later of 1.6 and 1.7 | proposed | |

## Foundation, security and testing (§3 to §5, §13 to §15)

| Part of the design | Owner | Basis | Shared with |
|---|---|---|---|
| Server roles, job queue, stores, blobs, encryption (§3, §4, §14) | 1.1 | brief | |
| Health, readiness, metrics (§14) | 1.1 | brief | |
| JSON logs and log redaction (§13, §14) | 1.1 | spec | Each plan redacts its own secrets |
| Metrics for render times (1.4b) and Connect deliveries (1.7) (§14) | as named | proposed | |
| `seed`: accounts, users, memberships (§5.4) | 1.1 | brief | |
| `seed`: integration keys and consent (§5.4) | 1.2 | spec | |
| `seed`: Connect configurations (§5.4) | 1.7 | spec | |
| OAuth hosts, grants, consent, login, TOTP (§5) | 1.2 | brief | |
| Rate limits on login, TOTP and tokens (§5.4) | 1.2 | spec | |
| Rate limit on access codes (§5.4) | 1.5 | spec | |
| `dev certs` (§13) | 1.2 | brief | |
| TLS on the server, HSTS (§13) | 1.2 | spec | |
| Account setting: date format (§8) | 1.6 | proposed | |
| Account setting: disclosure required or off (§9.2) | 1.5 | proposed | 1.3 stores the disclosure's own fields |
| `keys rotate`: token key (§14) | 1.2 | brief | |
| `keys rotate`: seal key (§14) | 1.6 | spec | |
| Size limits for documents and envelopes (§13) | 1.3 | spec | |
| Content security policy of the signing pages (§13) | 1.5 | proposed | |
| Contract check of every response (§15.1) | 1.3 | spec | Each plan that adds operations extends it |
| Isolation suite (§15.1) | 1.2 | brief | Each plan that adds operations extends it |
| PDF corpus, golden renders, fuzzing (§15.1) | 1.4a | brief | |
| Browser tests, accessibility, performance budget (§15.1) | 1.5 | brief | |
| pyHanko and EU DSS in CI (§15.1) | 1.6 | brief | 1.8 runs both in the conformance harness |
| Conformance harness with its drivers and signer bot (§15.2) | 1.8 | brief | |

## Proposed owners

- **Form data:** the operation reads tabs, so it fits the plan that adds them.
  Conformance scenario 9 (§1.1) needs it.
- **Anchors on converted documents:** 1.4b and 1.7 both need Plan 1.3 but not
  each other, so either can merge first. Anchors can only be found after
  conversion. The one that merges second connects the two steps and tests an
  anchor in an HTML and a Word document (scenario 2).
- **The signer's copy:** it shows the values already entered, which takes the
  flattening of 1.6. The 1.5 brief lists §9, so this moves it from 1.5 to 1.6.
- **`completed` and `downloaded` audit events:** the same move, because 1.6
  brings both actions.
- **Download page:** a signing link ends when the envelope is completed (§9.1),
  so the completion email can't use it. The page serves what 1.6 seals.
- **Account settings:** the account has a `settings` field, but nothing fills
  it. The plan that first reads a setting also adds the way to change it.
- **Emails:** each plan sends the emails for the changes it brings. The void
  exists since 1.3, before there is any email, so 1.5 adds that one. §6.1 only
  says "email work as applicable"; whether there is an email on decline and
  void is for the 1.5 spec to confirm.
- **Connect events:** 1.7 may merge before 1.5 and 1.6. The state machine of
  1.3 already has all their transitions, so 1.7 can queue the event for each
  one, and it is delivered once a later plan reaches it.
  `recipient-authenticationfailed` is no transition. The one of 1.5 and 1.7
  that merges second connects it.

## No owner yet

These need the maintainer's decision, so this page proposes none:

- **Purge and retention beyond deleted drafts** (`purge_state`, §4). The
  [Plan 1.1 design](../superpowers/specs/2026-12-14-signxline-plan-1.1-foundation-design.md)
  §2 leaves them to issues of their own, with backup and restore. Audit events
  are kept without limit, also after a purge (D-0137 in #56).
- **`cargo-audit` in CI** (§13). No workflow runs it. `cargo deny check`
  already covers advisories, so the line in the design could go instead.
