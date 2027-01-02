# Compatibility Decisions

Behaviors not specified by public documentation, and how signxline resolves
them. Each entry: context, sources consulted, decision, rationale.

From D-0100 on, IDs are taken from blocks, so parallel branches don't
collide: Plan N.M owns D-0NM0 to D-0NM9. See
[docs/paths/README.md](../paths/README.md#decision-ids).

<!-- Template:
## D-0001: <title>
- **Context:**
- **Sources:**
- **Decision:**
- **Rationale:**
-->

## D-0001: Test-network host mapping and per-language trust

- **Basis:** signxline's own choice. Example — All four example suites.
- **Context:** DocuSign's MIT example suites hard-code
  `account-d.docusign.com` (OAuth) and `https://demo.docusign.net/restapi`
  (REST), and their source must not change. Design §15.2 and roadmap §9.1
  fallback 3 run them in containers on a private network whose DNS maps those
  names to the signxline test instance, which serves a certificate from a
  throwaway test CA. Each language needs its own way to trust that CA, and
  the prescribed ones did not all work.
- **Sources:** `docs/superpowers/spikes/2026-11-06-spike-d-sdk-hosts.md`;
  design §15.2; pinned example commits node `079c5eb2`, python `1795aa63`,
  java `e9aa39ed`, csharp `523695c8`; Python SDK `docusign-esign` 5.4.0
  `client/api_response.py` (urllib3 pool built with
  `ca_certs=certifi.where()`); Java pinned pom (`junit-jupiter-api` without
  `junit-jupiter-engine`, surefire 2.22.2).
- **Decision:** The mapping and the test CA exist only inside the test
  containers, are generated per run, are never committed, are never offered
  outside tests, and signxline never presents those names anywhere else.
  Trust mechanisms:
  - Node: `NODE_EXTRA_CA_CERTS`.
  - Python: append the test CA to the container's certifi bundle
    (`site-packages/certifi/cacert.pem`). `REQUESTS_CA_BUNDLE` and
    `SSL_CERT_FILE` are ignored by the SDK and fail with
    `CERTIFICATE_VERIFY_FAILED`.
  - Java: a PKCS12 truststore via `-Djavax.net.ssl.trustStore` on the test
    JVM.
  - .NET: the container's system store (`update-ca-certificates`).

  Java also runs the unmodified, compiled example tests with the JUnit
  Platform Console Launcher (1.8.2, matching the managed jupiter-api 5.8.2),
  because `mvn -Dtest=... test` runs 0 tests on the pinned pom.
- **Rationale:** Appending to the certifi bundle is container TLS
  configuration inside fallback 3, not a source change. The console launcher
  is a harness runner choice over unmodified compiled tests, so "unmodified"
  holds. Both were observed passing in Spike D; Node and Java need
  `demo.docusign.net` mapped as well because they use a hard-coded REST base.

## D-0002: Coordinate units and rotated pages

- **Basis:** signxline's own choice. Example — Set tab values (10).
- **Status:** Accepted by the maintainer (2026-12-25). D-0140 has the public
  pages that confirm the unit and the origin.
- **Context:** Tab and anchor positions are DocuSign 72-DPI pixels, measured
  from the top-left. PDF user space is in points with y up, and pages may
  carry `/Rotate` and a crop box offset. The pinned example PDFs have no
  rotated pages, so DocuSign's behaviour there could not be observed.
- **Sources:** `docs/superpowers/spikes/2026-11-06-spike-a-anchors.md`
  ("Coordinate frames"); controller ruling for Task 6.
- **Decision:** Anchor and tab coordinates are in the displayed (rotated)
  page frame, which is what a sender sees: origin at the top-left, y down,
  crop box offset removed, `/Rotate` applied, 1 unit = 1 point = 1 DocuSign
  pixel. Let the CropBox be (llx, lly, urx, ury) with height
  `crop_h = ury - lly`. For `/Rotate 0`, mapping from PDF user space is a
  y-flip relative to the CropBox: `x = pdf_x - llx` and
  `y_top = crop_h - (pdf_y - lly)`. For `/Rotate 90` on a CropBox of width
  `crop_w` and height `crop_h` (displayed `crop_h` wide, `crop_w` tall),
  `displayed_x = pdf_y - lly` and `displayed_y_down = pdf_x - llx`; for the
  612 x 792 test page (llx = lly = 0) this is `displayed_x = pdf_y` and
  `displayed_y_down = pdf_x`. The vertical reference point of a text run is
  the top of its glyph box: the font descriptor `/Ascent` scaled by the font
  size above the baseline, falling back to the glyph outline top when the
  descriptor has no `/Ascent`. Raw user-space values are kept for diagnostics
  only.
- **Rationale:** Consistent with a synthetic /Rotate 90 test in Spike A; a
  non-zero CropBox origin and /Rotate 180/270 are untested and are Plan 1.4
  test cases. If DocuSign uses the unrotated frame, only rotated pages are
  affected and the fix is local to Plan 1.4.

## D-0003: Default tab sizes

- **Basis:** signxline's own choice. Example — Embedded signing (1).
- **Status:** Decided (Plan 1.4b).
- **Context:** A tab may be sent without a `width` or a `height`, and a
  sign-here tab takes no size at all, only `scaleValue`. Placing a tab,
  checking it against its page and drawing it (Plan 1.5) all need a size.
  Sub-project 1 design §16 reserved this ID for the default sizes.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/esign101/concepts/tabs/` and
  `…/esign101/concepts/tabs/fixed/`, read 2026-12-21: neither gives a
  default size. `docusign/OpenAPI-Specifications` commit `858a3ae5`,
  `esignature.rest.swagger-v2.1.json`, read 2026-12-21: `scaleValue` from
  0.5 to 2.0, and the `fontSize` names `Size7` to `Size72`. Plan 1.4b
  design §5.1 and §5.4.
- **Decision:** Sizes are in pixels of 1/72 inch.
  - `signHere`: 140 × 40, times `scaleValue`. A sent `width` or `height` is
    not read, as the type takes `scaleValue` only.
  - `initialHere`: 56 × 40, times `scaleValue`. A sent `width` and `height`
    are scaled too.
  - `checkbox` and each radio: 12 × 12. A radio's size is stored for Plan
    1.5 and not answered (D-0145); a `radioGroup` has no size of its own.
  - `note`: 200 × three line heights.
  - Every other type (the text types, the types filled from the recipient
    or at completion, `numerical` and `list`): 120 × one line height.
  - The line height is `ceil(1.5 × fontSize)`, with a `fontSize` of 11 when
    none is sent, so 17 pixels by default.
  - A size times `scaleValue` is rounded once, half away from zero, on
    their exact decimal values: 50 at 0.57 is 28.5 and so 29. The unscaled
    size of an `initialHere` is kept beside the scaled one, which is what
    reads answer. A `PUT` that changes one of `width`, `height` and
    `scaleValue` starts from the unscaled size and keeps what it does not
    send; a `width` or `height` equal to the answered one counts as
    unchanged, so a read sent back leaves the size as it is. A tab
    made from a form field keeps the size of its widget (D-0147).
- **Rationale:** The public pages give no sizes, so these are signxline's:
  room for a signature or a line of text at the default font. They live in
  one function in `signxline-core`, so a correction is local.

## D-0004: Recycle bin: moves, restore and purge

- **Basis:** signxline's own choice. Example — Delete and restore (13).
- **Status:** Decided (Plan 1.3).
- **Context:** Design §6.1 gives each account a recycle bin. A draft in it
  is purged later, and an envelope in process is voided by the move.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/reference/folders/folders/moveenvelopes/`,
  `…/folders/list/`, `…/folders/listitems/` and
  `…/envelopes/envelopes/liststatuschanges/`, read 2026-12-20: the folder
  `recyclebin` takes deleted envelopes, and moving a `sent` or `delivered`
  envelope there voids it. `fromFolderId` is an optional field naming the
  folder the envelopes come from. The pages do not say what becomes of a
  draft there, how long it is kept, how it is restored, what an unknown
  envelope ID answers, or whether a list without `folder_ids` holds the
  bin's envelopes. The page
  `/docs/esign-rest-api/esign101/error-codes/troubleshooting-common-errors/`,
  read the same day, mentions a purge of the developer environment after
  30 days.
- **Decision:**
  - **To `recyclebin`:** a draft is kept for `api.draft_retention_days` (30
    by default, 1 to 3650), then purged. A `sent` or `delivered` envelope
    is voided first, with the reason "Deleted by sender". A completed,
    declined or voided one is only hidden.
  - **From `recyclebin`** to `sentitems` or `inbox`: restored. A draft
    always returns to `draft`, whichever of the two is named, and a voided
    envelope stays voided.
  - **Every other move is refused** with `INVALID_REQUEST_PARAMETER`: any
    move to `draft`, a draft to `sentitems` or `inbox`, a sent envelope to
    `inbox`. A move to the folder the envelope is in already changes
    nothing, except that naming `draft` is always refused.
  - **A draft in the bin is read-only.** Sending it, or changing its
    documents, recipients, custom fields, subject or blurb, is
    `ENVELOPE_INVALID_STATUS` until it is restored.
  - **Lists** hold the bin's envelopes only when `folder_ids` names it.
    `PUT /envelopes/status` has no `folder_ids`, so it leaves them out even
    when asked for by ID. `GET /folders/recyclebin` lists them.
  - **Several envelopes in one move:** all IDs are checked first. If one is
    unknown, purged or not visible to the caller (D-0130), the call is
    `ENVELOPE_DOES_NOT_EXIST` and nothing moves. The message does not say
    which ID it was. Each envelope then moves in a transaction of its own.
    One purged between the check and its move is skipped, and one that
    changed meanwhile so that its move is refused ends the call with that
    error; the envelopes before it stay moved.
  - **`fromFolderId` is ignored.** An envelope named in the call is moved
    from wherever it is.
  - **Purge:** a job, due at the deletion time plus the retention, deletes
    the envelope's rows, then its document objects. It does nothing if the
    draft was restored, or deleted again later (that deletion has a job of
    its own). If the retention was raised meanwhile, the job enqueues
    itself again for the new due time. If it was lowered, drafts already
    in the bin keep the time set when they were deleted. Audit events stay (D-0137).
- **Rationale:** What is documented is followed. Where the pages are silent,
  the choice is the one that loses least: a move that cannot be done in
  full is refused before anything moves, and a deleted draft can be
  restored until its time is up.

## D-0005: Request fields that are ignored or refused

- **Basis:** signxline's own choice. Example — Node access code (11).
- **Status:** Decided (Plan 1.3).
- **Context:** The API documents many request fields that sub-project 1
  does not build. Dropping one silently can send a different envelope from
  the one the caller described.
- **Sources:** The published spec (`api/README.md`) for the names and
  meanings of the fields. developers.docusign.com
  `/docs/esign-rest-api/reference/envelopes/envelopes/update/`,
  `…/envelopes/liststatus/`, `…/envelopes/liststatuschanges/`,
  `…/enveloperecipients/create/`, `…/enveloperecipients/update/` and
  `/docs/esign-rest-api/reference/folders/folders/listitems/`, read
  2026-12-20. `advanced_update` lets a `PUT` of an envelope change its
  recipients, tabs, custom fields, notification and email settings.
  `recycle_on_void` has no description. `PUT /envelopes/status` takes one
  of `from_date`, `envelope_ids` and `transaction_ids`. Most filters of
  the folder items are marked as reserved. No page says what a server that
  lacks a feature should answer. For `null` in a field of a recipient:
  `docusign/code-examples-node` commit `079c5eb2`, under
  `lib/eSignature/examples/`: `accessCodeAuthentication.js` line 97 and
  `kbaAuthentication.js` line 97.
- **Decision:** A documented field whose omission would change what is
  signed, who signs or how a signer is checked is refused with
  `NOT_IMPLEMENTED_IN_THIS_RELEASE`, which names the field. Every
  other field signxline does not build is accepted and ignored.
  - **Refused at the top level** of a create: `templateId`,
    `templateRoles`, `compositeTemplates`, `documentBase64`.
    `PUT …/documents` refuses these and `recipients`.
  - **Refused recipient types:** `editors`, `agents`, `intermediaries`,
    `witnesses`, `notaries`, `seals`,
    `authorizedSignatories`, `participants`, `notaryWitnesses`.
  - **Refused on a recipient:** `idCheckInformationInput` (for phone checks
    see D-0345); on a signer also
    `recipientSignatureProviders` and `requireSignerCertificate`.
    All of the above count as sent whatever their value, an empty one too.
    `null` counts as sent at the top level and in a recipient type. In a
    field of a recipient it counts as not sent: it asks for no check, so
    leaving it out drops nothing. Two published examples send
    `smsAuthentication` as `null` beside the check that they do ask for.
  - **Refused only when the value asks for something.** `null`, `false`, an
    empty list or object, and a text that is blank or says `false` ask for
    nothing, so leaving them out changes nothing and they are accepted: a
    client may send such fields along unused. Case and outer spaces do not
    count, also in the three words named below.
    - On an envelope, in a create, `PUT /envelopes/{envelopeId}` and
      `PUT …/documents`: `anySigner`, `enforceSignerVisibility`,
      `signingLocation` other than `online`, and `workflow`.
    - In a create only: `envelopeId`, which names an envelope to copy.
      Elsewhere it is ignored, and not compared with the ID in the path.
    - In a create and `PUT …/documents`: `envelopeDocuments`; and on a
      document `docGenFormFields`, `encryptedWithKeyManager`,
      `isDocGenDocument`, `remoteUrl`, and `signerMustAcknowledge` other
      than `no_interaction`.
    - On a recipient, in a create and in `POST` and `PUT …/recipients`:
      `deliveryMethod` outside D-0342, `documentVisibility`,
      `excludedDocuments`,
      `socialAuthentications`; on a signer also `isBulkRecipient`,
      `notaryId`, `requireSignOnPaper`, `requireUploadSignature` and
      `signInEachLocation`.
  - **Refused on `PUT /envelopes/{envelopeId}`:** `recipients`,
    `envelopeDocuments` and `documentBase64`, which this call does not
    change; they have operations of their own.
  - **Refused values:** `allowReassign` true on a create or an update
    of an envelope is `INVALID_REQUEST_PARAMETER`.
  - **Ignored and logged:** `emailSettings`,
    `eventNotification` in a `PUT` of an envelope or its documents (a
    create reads it, D-0171) and `envelopeIdStamping` in a `PUT` of the
    documents (a create and a draft's `PUT` store it, D-0149). The log names the field, never its value, once per account
    and field in each process. A process remembers at most 10 000 such
    pairs; after that it logs no new ones.
  - **Looked at and ignored.** Leaving these out changes none of the three:
    `authoritativeCopy`, `allowMarkup`, `enableWetSign`, `canSignOffline`,
    `useDisclosure`, `display`, `includeInDownload`,
    `signatureInfo`, `embeddedRecipientStartURL`,
    and `suppressEmails`.
    `signerMustAcknowledgeUseAccountDefault` names an account setting
    signxline does not have. `password` belongs to the creation of a user,
    `expireAfter` and `expireEnabled` are documented as unused, and
    `recipientAttachments` and `bulkRecipientsUri` as reserved. `firstName`, `lastName` and
    `fullName` do not replace `name`, which the documentation requires. No
    description says that a request may set `delegatedBy`, `delegatedTo`,
    `isSignatureProviderEnvelope`, `documentTemplateId`
    or `bulkSendV2Recipient`.
  - **Supported in Plan 1.5:** `resend_envelope` on an envelope update
    and the recipient's `emailNotification` subject and body (D-0153).
    For recipient view fields see D-0151.
  - **Ignored without a log:** unknown fields; `include` values other than
    `recipients`, `documents`, `custom_fields` and `tabs` (D-0145); `customFields` in a `PUT` of an envelope, and its
    `advanced_update` and `recycle_on_void`. On recipient operations,
    `combine_same_order_recipients` and `resend_envelope` are ignored.
    Other ignored query parameters on create, recipient and document
    operations include `change_routing_order`, `merge_roles_on_draft`, `offline_signing`,
    `watermark` and `show_changes` (downloads refuse `encrypt=true` and
    honour `certificate=true` for `combined`, D-0167); the filters of
    `GET /folders/{folderId}` other than `start_position` and `count`; the
    list filters not named in the matrix.
  - **`PUT /envelopes/status`** is built in one form only,
    `envelope_ids=request_body` with the IDs in the body. Any other form is
    `INVALID_REQUEST_PARAMETER`.
  - **`currentRoutingOrder`** is answered inside `recipients`, where the
    published spec declares it, and not on the envelope itself.
  - **A request body is a JSON object.** An array or another value is
    `INVALID_REQUEST_BODY`.
- **Rationale:** An error at the call is better than a contract signed by
  the wrong person or without a page. Fields that change only presentation
  or notification would break working clients if they were refused.

## D-0006: Error codes, statuses and errors of single items

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 1.3).
- **Context:** The public pages list many error codes, but none for some
  cases an implementation meets.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/esign101/error-codes/` and
  `…/error-codes/troubleshooting-common-errors/`, read 2026-12-20: errors
  are `errorCode` and `message`; the statuses listed include `400`, `401`,
  `403`, `404` and `415`, not `413`. A call on several items answers
  `200` or `201` even when some fail, with an `errorDetails` on each failed
  item. `…/reference/envelopes/enveloperecipients/update/`, read the same
  day: a change of a recipient who has signed is `RECIPIENT_UPDATE_FAILED`
  on that recipient. The nine codes below are not on the error-code pages.
- **Decision:**
  - **Statuses:** `400` for every error with a code, except `401`
    `USER_AUTHENTICATION_FAILED`, `403` `USER_LACKS_PERMISSIONS`, `404`
    `RESOURCE_NOT_FOUND` (no such address), `413` `REQUEST_TOO_LARGE` and
    `415` `INVALID_REQUEST_BODY` (the wrong `Content-Type`). A known address
    with another method is `405`, and a server fault `500`, both without a
    code. A missing or invalid token keeps the empty `401` with its
    challenge.
  - **signxline's own codes:** `INVALID_REQUEST_BODY`,
    `VOIDED_REASON_REQUIRED`, `DUPLICATE_DOCUMENT_ID`,
    `ENVELOPE_IS_INCOMPLETE`, `FOLDER_DOES_NOT_EXIST`,
    `CUSTOM_FIELD_DOES_NOT_EXIST`, `UNSUPPORTED_FILE_TYPE`,
    `REQUEST_TOO_LARGE`, `NOT_IMPLEMENTED_IN_THIS_RELEASE` and
    `TEMPLATE_DOES_NOT_EXIST` (D-0217). The matrix
    says when each is sent.
  - **Messages** are signxline's own. They hold no value of the request
    except an ID, or the path of a field in the body.
  - **Documents:** a listed document without content is
    `NO_DOCUMENT_RECEIVED`. A multipart part that names no listed document
    is `INVALID_REQUEST_PARAMETER`. A preparation that runs past
    `api.send_budget_secs` (longer with documents to convert, D-0177) is `UNABLE_TO_LOAD_DOCUMENT`, naming the first
    document.
  - **File type:** without a `fileExtension`, the text after the last dot of
    the name counts only when it is a known file extension, so "Contract
    v1.2" is read as a PDF and its header decides.
  - **`documentBase64`** may hold line breaks and other ASCII whitespace,
    which are ignored.
  - **Errors of one item** are reported on that item, and the other items
    are committed. This holds for the calls that take a list of recipients,
    documents or custom fields of an existing envelope. The answer lists the items of
    the request, not all items of the envelope. A repeated custom-field
    name is `INVALID_REQUEST_PARAMETER` on that field.
  - **The whole call fails** when the envelope is not visible or its status
    does not allow the change, the body does not parse, a document's
    content is not base64, a size limit is passed, the last recipient who
    can act would go after the send (`ENVELOPE_IS_INCOMPLETE`), the body of a `POST` or
    `PUT` holds a refused field (D-0005), on one recipient too, or the request names more than
    1000 items.
  - **A create is all or nothing:** any bad recipient, document or custom
    field fails the call, and nothing is stored. So does an error in a call
    on one item (`DELETE …/recipients/{recipientId}`,
    `PUT …/documents/{documentId}`). An unknown recipient in the path is
    `INVALID_RECIPIENT_ID`; in a list it is `UNKNOWN_ENVELOPE_RECIPIENT`,
    except that a `PUT` adds it to a draft (D-0133).
  - **An envelope holds at most 1000** recipients, 1000 custom fields and
    1000 documents, on a create too; one more is
    `INVALID_REQUEST_PARAMETER`. A custom field's name has at most 1000
    bytes.
  - **A `documentId` in the path** that is not a positive integer is
    `INVALID_REQUEST_PARAMETER`.
  - **A recipient who has acted** cannot be changed: the error on that item
    is `RECIPIENT_UPDATE_FAILED` (D-0154).
- **Rationale:** Documented codes are used with their documented meaning.
  An added code says what is wrong more exactly than a documented code
  bent to another meaning would.

## D-0007: JWT header alg alias for RS256

- **Basis:** Decided by the maintainer without a public page settling the URI
  alias. Example — C# JWT login.
- **Status:** Decided by the maintainer on 2026-12-23; built in Plan 1.8.
  It rests on that decision: no public page read settles the point.
- **History:** Plan 1.2's brief ("Decisions needed") proposed the alias. The
  public documentation did not mention it, and CLEAN_ROOM ("Confirm before
  building") asks for behaviour learned only from SDK code to be confirmed
  before it is built. The maintainer was asked on #3 (2026-12-16). While
  that waited, the contributor's ruling of 2026-12-16 let Plan 1.2 go ahead
  without the alias: `RS256` only, and the C# URI refused with
  `invalid_grant`, as Plan 1.2 built it.
- **Context:** The C# SDK labels its RS256 JWT with the header
  `alg` `http://www.w3.org/2001/04/xmldsig-more#rsa-sha256` (the
  System.IdentityModel URI). The signature verified as RSASSA-PKCS1-v1_5 with
  SHA-256 against the generated key.
- **Sources:** `docs/superpowers/spikes/2026-11-06-spike-d-sdk-hosts.md`
  (Results, Findings); C# example `code-examples-csharp` commit `523695c8`
  with `DocuSign.eSign.dll` 8.5.0. The alg URI is set inside the compiled
  package (no readable source, and the example repo has no occurrence of it),
  so: observed in stub log, Spike D (`spikes/.cache/logs/stub-csharp.log`,
  `TOKEN jwt header (raw)` lines). developers.docusign.com `/platform/auth/jwt-get-token`, read
  2026-12-15: the JWT header names the type `JWT` and the algorithm
  RS256, which a service integration should always use; the page says
  nothing about any other value of `alg`.
  Added 2026-12-23: the SDK's source is public and MIT-licensed, unlike
  what the lines above say. `docusign/docusign-esign-csharp-client`, tag
  `v8.5.0` (commit `96c0443c`),
  `sdk/src/DocuSign.eSign/Client/DocuSignClient.cs` lines 1100 and 1194,
  signs the assertion with `SecurityAlgorithms.RsaSha256Signature`, the .NET
  name whose value is that URI. Read 2026-12-23: the eSignature and
  `/platform/auth` pages of developers.docusign.com, among them
  `/platform/auth/jwt-get-token/`, and the published OpenAPI files of all
  APIs (`docusign/OpenAPI-Specifications` commit `858a3ae5`). None names the
  URI. A search of the support site and blog showed no page that does.
- **Decision:** The JWT grant accepts the header `alg` `RS256` and, as
  another name for it, exactly
  `http://www.w3.org/2001/04/xmldsig-more#rsa-sha256`. The signature is
  checked as RS256 in both cases. Every other value, `none` included, stays
  `invalid_grant`.
- **Rationale:** The alias is the same algorithm, so it widens acceptance
  only slightly. Without it the C# SDK's JWT grant is refused, as Spike D
  showed. The JWT page tells an integrator to use `RS256`; it does not say
  what the server does with another name for it.

## D-0008: JWT grant: impersonation not required in the request; consent, assertion and token lifetimes

- **Basis:** The maintainer decided the scope exception despite the
  contrary public guidance cited below. Consent and lifetime limits are
  signxline's own choices. Example — Java JWT login.
- **Status:** The scope rule is binding for Plan 1.2 by its brief
  ("Decisions needed") but contradicted by the public documentation (see
  Sources); the maintainer was asked on #3 (2026-12-16). While that
  waits, the contributor's ruling of 2026-12-16 builds it as the brief
  decides: the consent must cover `impersonation`, which keeps what the
  documentation protects. The pull request says so and that #3 is open.
  **The maintainer confirmed the scope rule on 2026-12-23.**
  The lifetimes and the consent rule: decided (Plan 1.2).
- **Context:** The Java example's eSignature API type requests the scope
  `"signature"` only (`src/main/java/com/docusign/core/model/ApiType.java:8`,
  used by `src/test/java/tests/common/JWTLoginMethodTest.java:31` in
  `code-examples-java` @ `e9aa39ed`). The same test builds its consent URL
  with `impersonation` (`JWTLoginMethodTest.java:54`). Node, Python and C#
  send `"signature impersonation"`. Plan 1.2 also has to bound how long an
  assertion may be valid (`exp` − `iat`) and choose how long the token it
  yields lasts.
- **Sources:** `docs/superpowers/spikes/2026-11-06-spike-d-sdk-hosts.md`
  (Results, Findings); Java example `code-examples-java` commit `e9aa39ed`
  with `docusign-esign-java` 6.4.0. developers.docusign.com `/platform/auth/jwt-get-token`, read
  2026-12-15: for this grant the scope list *should* include
  `impersonation`, every example sends `signature impersonation`, and the
  advice for `consent_required` is to check that the scope is `signature
  impersonation`; that error stands for missing consent to impersonation
  or a missing scope. `/platform/auth/reference/scopes` (same date) calls
  `impersonation` required for applications that act for users and ties
  it to the JWT grant: a contradiction of this entry's scope rule. Neither
  page says what happens to a request without it. `exp` is required and "defaults" to one hour
  after `iat`, but the examples put it 4000, 6000 and 7000 seconds after
  `iat`; no maximum is stated. The page and `/platform/auth/jwt` (same
  date) say the access token of this grant expires after one hour, with no
  refresh token. RFC 7523 §3 leaves such limits to the server.
- **Decision:** The JWT grant does not require `impersonation` in the
  requested scope. It does require the user's consent for the integration
  key to cover `impersonation`, as well as every recognised scope the
  request names; otherwise `consent_required`. An assertion whose `exp` lies more than 7200 seconds
  after its `iat` is refused (`invalid_grant`). The access token it yields
  lasts one hour (`expires_in` 3600).
- **Rationale:** Requiring the scope in the request would reject the
  Java example's JWT request. Requiring it in the consent keeps what the
  documentation protects: a user who only consented to `signature`, for
  example through the code grant, cannot be acted for by the JWT grant
  without being present. The Java example asks for consent with
  `impersonation`, so it still works. An integration key whose allowed
  scopes leave out `impersonation` can then never use the JWT grant, which
  is intended.
  7200 seconds is the smallest round limit that accepts every documented
  example, and it still bounds how long a captured assertion can be
  replayed. The one-hour token follows the documentation.

## D-0009: Sub-project 1 key algorithms and RUSTSEC-2023-0071

- **Basis:** signxline's own choice.
- **Status:** Decided (controller ruling, Plan 1.0 final review).
- **Context:** The `rsa` crate carries RUSTSEC-2023-0071 (Marvin timing
  side channel), which affects RSA decryption and signing with private keys.
- **Sources:** `docs/superpowers/spikes/2026-11-06-spike-c-pades.md`; design
  §5.3 and §10 step 3 (revised after Plan 1.0 review).
- **Decision:** In sub-project 1, seal keys and access-token signing keys are
  ECDSA only (P-256 default, P-384 allowed). Operator-supplied RSA seal keys
  are deferred to a later plan that adopts a constant-time RSA backend. RSA
  is used only to verify RS256 JWT-grant assertions (public-key operations).
- **Rationale:** With no RSA private-key operations, `deny.toml` may ignore
  RUSTSEC-2023-0071 with that justification (Plan 1.1), and must avoid the
  `cms` "builder" RSA signing paths. Cost if wrong: operators holding
  RSA-only seal certificates wait for a later plan.

## D-0120: OAuth addresses only on OAuth hosts

- **Basis:** signxline's own choice. Example — C# JWT login.
- **Status:** Decided (Plan 1.2).
- **Context:** One listener may serve OAuth and REST hosts together
  (design §5.1). Plan 1.2 decides what a REST host answers on the OAuth
  addresses.
- **Sources:** developers.docusign.com, read 2026-12-15:
  `/platform/auth/jwt-get-token`, `/platform/auth/reference/user-info` and
  `/platform/auth/reference/logout` put `/oauth/token`, `/oauth/userinfo`
  and `/logout` on the account hosts (`account-d.docusign.com`,
  `account.docusign.com`), which are not REST hosts; what a REST host
  answers there is not documented. Spec §7.1.
- **Decision:** `/oauth/*` and `/logout` answer only when the request's
  host (the HTTP/2 authority, else `Host`, port removed, compared without
  case) is a configured OAuth host. Any other host gets `404` with an
  empty body.
- **Rationale:** Login pages, cookies and token issue then live on one
  kind of host only, and a client that sends OAuth calls to a REST host
  fails plainly instead of half working.

## D-0121: No implicit and no client credentials grant

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 1.2).
- **Context:** RFC 6749 defines four grants. signxline offers the
  authorization code grant (with PKCE), refresh and the JWT bearer grant
  (RFC 7523).
- **Sources:** developers.docusign.com, read 2026-12-15:
  `/platform/auth/choose` and `/platform/auth/implicit` say the implicit
  grant is supported for clients that cannot keep a secret but is not
  recommended, and point such clients to the public authorization code
  grant; the pages describe no client credentials grant for eSignature.
  RFC 6749 §4.2 and §4.4.
- **Decision:** `/oauth/auth` with `response_type=token`, once the client
  and redirect URI are known, redirects with `unsupported_response_type`.
  `/oauth/token` with `grant_type=client_credentials`, or any grant type
  it does not offer, answers `400` `unsupported_grant_type`.
- **Rationale:** The implicit grant hands the token over in the URL, where
  browser history and logs can keep it; the documentation itself
  recommends the public code grant instead, which signxline offers. A
  known difference.

## D-0122: TOTP secrets and signing keys are sealed

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 1.2).
- **Context:** The store holds TOTP secrets and the private keys that sign
  access tokens.
- **Sources:** The public documentation is silent: it describes no server
  storage. Design §5.3 (the instance master key); spec §5.
- **Decision:** Both are encrypted under the instance master key, with
  the purpose and the user ID (TOTP) or the `kid` (signing key) as
  associated data. They are never logged or shown again after they are
  made.
- **Rationale:** A copy of the database alone reveals neither, and the
  associated data stops a sealed value from being moved to another row.

## D-0123: Refresh-token lifetime and rotation

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 1.2).
- **Context:** The authorization code grant returns a refresh token.
  Plan 1.2 decides how long it lasts and what each use does.
- **Sources:** developers.docusign.com, read 2026-12-15: `/platform/auth/confidential-authcode-get-token` and `/platform/auth/public-authcode-get-token`
  say a refresh token lasts "typically around 30 days" after the first
  sign-in, and every use returns a new one: with the `extended` scope the
  new token gets a full lifetime, without it the new token keeps the
  expiry of the original. The public-client page adds that for an
  application registered as a single-page app the new token lasts 24
  hours and cannot be extended.
  `/platform/auth/reference/scopes` (same date) ties `extended` to the
  code grant. RFC 6749 §6 and §10.4.
- **Decision:** A refresh token issued by the code exchange expires 30
  days later. Each use marks it used and issues a successor of the same
  family. The successor keeps the used token's expiry, unless the
  family's scopes hold `extended`: then it expires 30 days after that
  refresh. Presenting a used token revokes the whole family. Sub-project 1
  has no single-page-app registration, so there is no 24-hour variant.
- **Rationale:** This follows the documentation. Rotation with family
  revocation shows a stolen refresh token as soon as two parties use it.

## D-0124: Unrecognised scopes

- **Basis:** signxline's own choice. Example — Java JWT login.
- **Status:** Decided (Plan 1.2).
- **Context:** Clients may ask for scopes of APIs signxline does not have.
  Design §2.1 asks for each one to be logged as a decision; this entry is
  that decision, for all of them.
- **Sources:** developers.docusign.com `/platform/auth/reference/scopes`,
  read 2026-12-15: `signature`, `extended` and `impersonation` serve the
  eSignature API and the grants; `openid` and `cors` are also listed for
  it; the other scopes belong to other DocuSign APIs (Click, CLM, Admin,
  Rooms and more). The page does not say what a server does with a scope
  it does not know.
- **Decision:** `signature`, `impersonation` and `extended` are
  recognised. Any other scope is accepted, left out of the token, and
  logged once per integration key and scope name in each process (at
  most 32 names per key, names over 64 characters cut, control characters
  escaped). A recognised scope
  outside the integration key's allowed scopes is `invalid_scope`.
- **Rationale:** Refusing unknown scopes would break clients written for
  a wider DocuSign set; the log line shows the operator what was asked.
  `openid` and `cors` have no effect in sub-project 1, so they are treated
  as unrecognised.

## D-0125: TOTP enrolment by the command line

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 1.2).
- **Context:** Built-in users may have a second factor (RFC 6238 codes).
- **Sources:** The public documentation is silent: DocuSign's own sign-in
  and its second factors are not part of the documented API. Spec §7.3.
- **Decision:** `signxline user totp enable --user <id>` prints an
  `otpauth://` URI once; `signxline user totp disable --user <id>` removes
  it. Sub-project 1 has no self-service enrolment page.
- **Rationale:** The smallest surface that is safe: no page can enrol a
  factor for someone else. A page can follow with the console.

## D-0126: User information fields

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 1.2).
- **Context:** signxline stores one `name` per user.
- **Sources:** developers.docusign.com `/platform/auth/reference/user-info`, read 2026-12-15: the
  answer holds `sub`, `name`, `given_name`, `family_name`, `created`,
  `email` and `accounts`; each account has `account_id`, `is_default`,
  `account_name`, `base_uri` and, optionally, `organization`. It
  describes `created` as an ISO 8601 time at which the account was
  created, and its example has fractions of a second and no time zone.
  The page does not say how `given_name` and `family_name` relate to
  `name`.
- **Decision:** `given_name` is `name` up to its last space and
  `family_name` the rest; a name without a space is all `given_name`,
  with an empty `family_name`. `created` is the user's creation time (the
  page's "account holder" is read here as the user; signxline's accounts
  are shared by several users) in RFC 3339 with `Z`, a form of ISO 8601 that
  names its time zone, unlike the example. `base_uri` is `https://` and the first REST host.
  `organization` is left out: sub-project 1 has no organisations.
- **Rationale:** The same field set as the documentation. The split is a
  simple rule, and `name` itself is returned unchanged.

## D-0127: Logout

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 1.2).
- **Context:** Design §5 names `GET /oauth/logout`, which ends the login
  session and redirects to an allowed address.
- **Sources:** developers.docusign.com `/platform/auth/reference/logout`,
  read 2026-12-15: the address is `/logout` on the account host, with
  `client_id` and, optionally, `redirect_uri`, `response_type`, `scope`
  and `response_mode=logout_redirect`. The redirect URI must match one
  registered for the client. With `logout_redirect` the browser goes
  straight to it, with `error=logout_request` added, which means success;
  without it the browser is sent to the sign-in page and the normal flow
  follows later.
- **Decision:** `GET /logout` and `GET /oauth/logout` are one handler, on
  OAuth hosts only (D-0120). It deletes the login session and clears its
  cookie. It redirects to `redirect_uri`, with `error=logout_request`
  added to its query (after `?`, or `&` when it has a query already), only
  when `response_mode` is `logout_redirect`, `client_id` names
  an integration key and `redirect_uri` is exactly one of that key's
  registered URIs (a loopback address on any port, D-0460). In every other case it shows a plain "signed out" page.
  The variant that sends the browser on to the sign-in page is not
  offered in sub-project 1.
- **Rationale:** Documented clients that use `logout_redirect` work, and
  logout can never redirect to an address the client did not register.

## D-0128: Rate limits per process

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 1.2).
- **Context:** The sign-in and token addresses need limits against
  guessing (design §5.4).
- **Sources:** The pages read on 2026-12-15 for D-0120 to D-0127 describe
  no limit on the sign-in or token addresses. `/platform/auth/jwt-get-token`
  and `/platform/auth/reference/user-info` mention hourly limits on
  `/oauth/userinfo` per user and per integration key, without numbers on
  those pages; sub-project 1 does not adopt them. Spec §8.3.
- **Decision:** Token buckets live in each process: sign-in by email address and by
  client address, TOTP by user, the token address by integration key, by
  its account and by client address. The client address is the
  connection's peer; an IPv6 peer counts by its /64 prefix, the block one
  client usually holds. The token address takes from the integration
  key's and its account's buckets only once the client is authenticated
  (its secret matched, or its assertion's signature verified), since a
  client ID is public: failed attempts count against the client address
  only. A public key has no secret and its client ID is public, so naming
  it only checks that its own bucket is not empty; the bucket is charged
  once its grant has succeeded (a code redeemed, a refresh token rotated),
  and its account's not by these grants. A JWT bearer grant, which proves
  the key by its signature, charges both like any authenticated client.
  Grants served together past an empty bucket are all counted. Charged
  when named, its bucket could be drained by anyone who knows the ID,
  shutting its real users out (review
  of PR 50, 2026-12-17); failed grants of a public key count against the
  client address only.
  Sign-in counts by email address for a browser without a valid device
  cookie for that address, and there every attempt counts, whether a
  user has the address or not, so that a `429` tells nothing of who
  exists. A completed
  sign-in (the password, and TOTP where the user has it) sets a device
  cookie (30 days, an HMAC that binds it to the stored address byte for
  byte, since a store may keep apart addresses that differ only in case);
  a browser that sends one for the address it signs in with counts in a
  bucket of its own for that cookie instead. Counted by address alone,
  anyone who knows an address could keep its bucket empty and lock its
  user out with no end (review of PR 50, 2026-12-17). Charging only
  failed attempts would not prevent that, and never refusing a correct
  password would let guessing go on past the limit: a device cookie
  keeps the limit for everyone without one and spares the user's own
  browsers (OWASP, "Slow down online guessing attacks with device
  cookies"). A new browser, or one whose cookie is for another address,
  is still limited by the address's bucket. What is left: the cookie is
  not stored, so a password change or a disabled user does not void it,
  and logout leaves it; each cookie held gives `login_per_minute`
  guesses a minute of its own. Getting one needs a completed sign-in at
  that address; only a new master key voids them all.
  Over the limit is `429` with `Retry-After` on the
  token address and a "try again later" page on the sign-in pages. The
  token address's body is the usual OAuth error with
  `temporarily_unavailable`, the nearest registered code (RFC 6749
  §4.1.2.1); RFC 6749 names none for its token endpoint.
  The sign-in pages that store a pending request before anyone has signed
  in, `GET /oauth/auth` and `GET /console/login`, take from one more bucket
  per client address, `login_page_per_minute` (60), checked before anything
  is read or stored (#107). It is a setting of its own because a browser
  opens these pages more often than it posts a password: a reload, or a
  live session that goes straight on, counts as well. The default is 60,
  not the 10 of a sign-in, because a whole office often shares one
  address; 60 still bounds the rows (maintainer, #107).
- **Rationale:** No shared store is needed in sub-project 1. Several API
  processes multiply the limit by their number, which the operations guide
  says.

## D-0129: The bearer check reads the store

- **Basis:** signxline's own choice. Example — Envelope info (5).
- **Status:** Decided (Plan 1.2).
- **Context:** An access token carries the user's account IDs at issue
  time and lasts up to 8 hours.
- **Sources:** The pages read on 2026-12-15 for D-0120 to D-0127 do not
  say whether disabling a user or removing them from an account takes
  effect before a token already issued expires. Design §5.3.
- **Decision:** On each request the bearer check verifies the token's
  signature, expiry and signing key, then reads the user's status and
  memberships from the store. The token's account IDs are informational.
- **Rationale:** A disabled user or a removed membership stops working at
  once instead of hours later, at the cost of one indexed read per
  request.

## D-0130: Who may see an envelope

- **Basis:** signxline's own choice. Example — List envelopes (4).
- **Status:** Decided (Plan 1.3).
- **Context:** Several users share an account.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/esign101/error-codes/troubleshooting-common-errors/`,
  read 2026-12-20: `ENVELOPE_DOES_NOT_EXIST` is also the answer to a caller
  who has no rights to the envelope, for example one who is neither its
  sender nor a recipient. The reference pages of the envelope operations,
  read the same day, do not say which users of an account see an envelope,
  or what an administrator sees.
- **Decision:** An envelope is visible to its sender and to the account's
  admins. D-0326 adds authorized agents. For other callers it does not exist: a read or a write by ID
  is `ENVELOPE_DOES_NOT_EXIST`, and a list leaves the envelope out without
  a trace, also in its count. A caller who names an account they do not
  belong to gets `401` `USER_AUTHENTICATION_FAILED` before any envelope is
  looked up. The filter is
  part of the SQL query. A recipient has no access through the REST API.
- **Rationale:** The narrowest reading of the documentation that still lets
  an account manage its envelopes. D-0326 widens this rule for shared access.

## D-0131: The REST API needs the `signature` scope

- **Basis:** signxline's own choice. Example — List envelopes (4).
- **Status:** Decided (Plan 1.3).
- **Context:** An access token may lack `signature` (D-0124).
- **Sources:** developers.docusign.com `/platform/auth/reference/scopes/`,
  read 2026-12-20: most operations of the eSignature REST API need
  `signature`. The page does not say which do not, or what the answer is.
- **Decision:** Every operation under `/restapi` needs `signature`. A token
  without it gets `401` `USER_AUTHENTICATION_FAILED`.
- **Rationale:** One rule without exceptions fails closed. The answer is the
  one a token for another account gets.

## D-0132: The REST API answers only on REST hosts

- **Basis:** signxline's own choice. Example — List envelopes (4).
- **Status:** Decided (Plan 1.3).
- **Context:** One listener serves the OAuth and the REST addresses. D-0120
  keeps OAuth on its hosts.
- **Sources:** developers.docusign.com `/platform/auth/reference/user-info`,
  read 2026-12-15 (D-0126): a client takes the REST host from `base_uri`.
  The page is silent on other hosts.
- **Decision:** `/restapi/*` answers only when the request's host is in
  `hosts.rest`. On any other host every path and method gets `404` with an
  empty body.
- **Rationale:** The counterpart of D-0120. A client that follows
  `base_uri` never notices.

## D-0133: Recipients after the send, and routing

- **Basis:** signxline's own choice. Example — Signing via email (2).
- **Status:** Decided (Plan 1.3).
- **Context:** Design §6.1 lets a sender add and update recipients who have
  not acted. It does not say what happens to the routing.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/reference/envelopes/enveloperecipients/create/`,
  `…/update/`, `…/delete/` and `…/deletelist/`, read 2026-12-20. Recipients
  may be added to an envelope in process. Recipients may be deleted from a
  draft or a sent envelope, except those who have completed their actions.
  A carbon copy takes no action and may have any place in the routing
  order. A `PUT` with a recipient that is not in a draft adds it. For a
  recipient added at or before the current order, the email goes out only
  with `resend_envelope=true`. The pages do not say what happens to
  recipients above an order that is lowered, or whether the last recipient
  may go.
- **Decision:**
  - **After the send,** recipients who are `created` or `sent` may be
    changed or removed; others may not. Removing them widens design §6.1.
    The last recipient who can still act (a signer or a certified delivery
    that has not completed) cannot be removed then:
    `ENVELOPE_IS_INCOMPLETE`. On a draft anyone may be removed.
  - **Routing:** the current order is the lowest one with a recipient who
    can act and has not completed. All recipients of that order become
    `sent` together. A carbon copy never holds an order open: it is `sent`
    when its order is reached and `completed` with the envelope. A
    recipient without a `routingOrder` has 1.
  - **Adding at or below the current order** makes the recipient `sent` at
    once, without `resend_envelope`. D-0153 covers invitations.
  - **Lowering the current order,** by an added or a changed recipient,
    returns every `sent` recipient above it to `created` until routing
    reaches them again. While a recipient who can act and is above the new
    order has already opened the envelope (`delivered`), such an add or
    change is refused with `ENVELOPE_INVALID_STATUS`, for a carbon copy
    too, and for a change that keeps the recipient's order there.
  - **A `PUT` adds a recipient to a draft:** an unknown `recipientId` is
    added with the checks of a `POST`. After the send it is
    `UNKNOWN_ENVELOPE_RECIPIENT` on that item; adding then needs a `POST`.
- **Rationale:** Nobody signs out of turn, and nobody who has opened the
  envelope is sent back.

## D-0134: Access codes are hashed and never returned

- **Basis:** signxline's own choice. Example — Access code (11).
- **Status:** Decided (Plan 1.3).
- **Context:** A sender may protect a recipient with an `accessCode`.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/reference/envelopes/enveloperecipients/create/`
  and `…/update/`, read 2026-12-20: they describe `accessCode` as an input
  of at most 50 characters and do not say whether a response returns it.
- **Decision:** New codes are lowercased before hashing with Argon2id
  (D-0152). Where one is set, a response says `"accessCode": "[omitted]"`.
  In a `PUT` that text keeps the
  stored code, so a client may send back what it read; on a new recipient
  it is `INVALID_REQUEST_PARAMETER`. An empty `accessCode` in a `PUT`
  removes the stored code. The documented length is not checked. The code
  is in no log, error or audit event.
- **Rationale:** The code is a secret like a password: the server only needs
  to check it.

## D-0135: Custom fields: when they change, IDs and names

- **Basis:** signxline's own choice. Example — Custom field data (12).
- **Status:** Decided (Plan 1.3).
- **Context:** Custom fields are the sender's data and are not signed.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/reference/envelopes/envelopecustomfields/create/`
  and `…/update/`, read 2026-12-20: they apply to drafts and to envelopes
  in process, each field needs a unique name, and each failed field has an
  `errorDetails`. A text value has at most 100 characters. The pages do not
  say how a `fieldId` is chosen or how long a name may be.
- **Decision:** Custom fields may change until the envelope is `completed`,
  `declined` or `voided`, and not on a draft in the recycle bin (D-0004). A
  caller's `fieldId` is a positive integer, as a `documentId` is; without
  one the field gets the next number above the highest of the envelope and
  the request. Names
  are unique in the envelope across text and list fields, with at most 1000
  bytes. The length of a value is not checked.
- **Rationale:** As documented. The limit on names keeps them within what a
  PostgreSQL index can hold.

## D-0136: Four system folders with stable IDs

- **Basis:** signxline's own choice. Example — Delete and restore (13).
- **Status:** Decided (Plan 1.3). D-0183 changes the folders' `name`, from
  Plan 1.8 on.
- **Context:** Folders are needed for the recycle bin only.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/reference/folders/folders/list/` and
  `…/moveenvelopes/`, read 2026-12-20: folder types include `draft`,
  `inbox`, `sentitems` and `recyclebin`, and `recyclebin` may stand in place
  of a folder ID. The page's example shows system folders without a
  `folderId`.
- **Decision:** Every account has the folders `draft`, `inbox`, `sentitems`
  and `recyclebin`, and no others. The `folderId` and `type` of each are
  that word, read in any case. D-0183 gives the display names.
  Another ID is `FOLDER_DOES_NOT_EXIST`. A
  draft is in `draft` and a sent envelope in `sentitems`; `inbox` holds only
  envelopes restored to it.
- **Rationale:** A client that uses the documented `recyclebin` works, and
  the other folders follow the same form.

## D-0137: Audit events and their hash chain

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 1.3).
- **Context:** Design §9.4 asks for an audit trail that cannot be changed
  unnoticed.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/reference/envelopes/envelopes/listauditevents/`,
  read 2026-12-20: an event is a list `eventFields` of names and values. The
  page gives no list of names and is silent on order and retention.
- **Decision:**
  - **Fields:** `logTime`, `Source` (`API` for a user, `Signing` for a
    recipient, `System` for the server), `UserName`,
    `UserId`, `Action`, `Message`, `EnvelopeStatus`, `ClientIPAddress`, in
    the order the events happened. `Message` is signxline's own text.
  - **Every change by a caller** of an envelope, its recipients, documents
    or custom fields, or its folder, adds an event in the transaction of
    the change. Moving a sent envelope to the bin adds two, the void and
    the move. The purge of a draft adds none. The
    write is a compare-and-set on the envelope's version. A
    write that loses to another runs again on fresh data, up to ten times in
    all, then answers `ENVELOPE_INVALID_STATUS`. A send runs at most twice,
    because each run prepares the documents again.
  - **Chain:** each event holds the SHA-256 of the one before it and of its
    own content. Every read checks the chain and answers `500` if it is
    broken. Events cut off at the end are not noticed, because the
    envelope does not store its last number or hash.
  - **Append-only:** triggers on SQLite and PostgreSQL refuse to change or
    delete an event. Design §9.4 asks to withhold the rights from the
    PostgreSQL role instead, but signxline's role owns the table, and
    withheld rights do not bind an owner. The triggers stop mistakes and
    faulty code, not someone who holds that role: an owner can drop them.
  - **Retention:** events outlive the purge of a draft, but no API call
    reads them after it. They name recipients, documents and fields by ID
    only and hold no void reason. They keep the acting user's name and
    client address. `view_created` also keeps what the caller said about how
    the recipient was authenticated (D-0151).
  - **Recipient actions.** The recipient's name and GUID go in `UserName`
    and `UserId`. The trail omits the decline reason and the access code.
- **Rationale:** The trail is evidence, so nothing of it is deleted, and it
  therefore holds as little personal data as it can.

## D-0138: Consumer disclosure

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 1.3).
- **Context:** A signer is shown the account's disclosure on electronic
  records before signing. Plan 1.3 stores it; Plan 1.5 shows it.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/reference/accounts/accountconsumerdisclosures/get/`,
  `…/getdefault/` and `…/update/`, read 2026-12-20. Language codes look like
  `en`, `en_GB` or `zh_CN`, and `browser` is accepted. Only an
  administrator may write. The texts are HTML. `enableEsign` is true by
  default. `mustAgreeToEsign` is calculated, not written. A written
  `esignText` counts only when `custom` is true. The pages do not say what
  a language without a disclosure answers, or whether a `PUT` replaces or
  merges.
- **Decision:**
  - **Language code:** two letters, or two letters, `-` or `_`, and a
    two-letter region, in any case. It is stored and answered as `zh-CN`.
    Anything else, `browser` included, is `INVALID_REQUEST_PARAMETER`.
  - **Fallback:** the language asked for, then the account's `en`, then
    signxline's own English placeholder. `languageCode` names the language
    of the text answered.
  - **`PUT`** needs an admin and replaces the whole disclosure of that
    language. An empty one therefore hides the placeholder. Fields
    signxline does not support, `custom` among them, are dropped, and
    `esignText` is always stored. The change leaves no audit event: the
    audit trail belongs to envelopes, not to the account.
  - **Flags:** `mustAgreeToEsign` and `enableEsign` are stored as written.
    Where one is missing, the signing page of Plan 1.5 must treat it as
    true.
  - **Text is stored as given** and must be shown as text, never as markup.
- **Rationale:** Markup that an account's admin typed would run in every
  signer's browser. A missing flag must not let a signer skip the consent.

## D-0139: Sender and order of the envelope list

- **Basis:** signxline's own choice where the specification is silent.
- **Status:** Decided (#168).
- **Context:** A client that shows a sender's latest envelopes needs the list
  of one sender, newest first.
- **Sources:** The MIT-licensed OpenAPI specification of the eSignature REST
  API v2.1, `GET /v2.1/accounts/{accountId}/envelopes`: `user_id` is the user
  who created the envelopes; `email` and `user_name` must be given together and
  name an account user; `user_filter` is `sender`, `recipient` or
  `recipient_only`; `order` is `asc` or `desc`; and the values of `order_by`.
  It gives neither the default order nor the place of envelopes without the
  value sorted by. Its `signer` and `carbonCopy` have `declinedReason`.
- **Decision:** `user_id`, `user_filter=sender`, and `email` with `user_name`
  each limit the list to one sender, and together to the one they all name.
  The address is compared without regard to the case of ASCII letters, the name exactly. A sender who doesn't
  exist, or whose envelopes the caller may not see (D-0130), gives an empty
  list, so the answer tells nothing about other members. For someone who acts
  for another member, `user_filter=sender` means that member (D-0326). They
  don't replace `from_date`, `envelope_ids` or `folder_ids`, one of which stays
  required. `order_by` takes `status_changed` (the default), `last_modified`,
  `created`, `sent`, `completed`, `status`, `subject` and `user_name` (the
  sender's). `order` is `asc` by default. Texts compare byte by byte, equal
  values go by envelope ID, and an envelope without the time sorted by comes
  last in both directions. `user_filter=recipient` and `recipient_only`, and
  `order_by=action_required`, `envelope_name`, `signer_list` and `expire` are
  `NOT_IMPLEMENTED_IN_THIS_RELEASE`; any other value is
  `INVALID_REQUEST_PARAMETER`. A recipient who declined has their reason in
  `declinedReason`, wherever the REST API or Connect shows the recipient.
- **Rationale:** An order or sender that is ignored gives a client wrong
  results without a sign of it.

## D-0140: Coordinates confirmed, and the top of an anchor

- **Basis:** signxline's own choice. The public fixed and auto-place tabs
  pages confirm the units and origin but leave rotation and ascent open.
  Example — Set tab values (10).
- **Status:** Accepted by the maintainer (2026-12-25). Completes D-0002 for Plan 1.4.
- **Context:** D-0002 asked for the coordinate unit to be confirmed against
  the public docs before Plan 1.4 builds on it. An anchor also needs a
  vertical reference point.
- **Sources:** developers.docusign.com, eSignature concepts, `tabs/fixed/`
  and `tabs/auto-place/` (read 2026-12-03); Plan 1.4 design §5 and §6.2;
  Spike A.
- **Decision:** The docs confirm that positions are in 1/72 inch, measured
  from the top-left of the page, and that a tab's upper-left corner is
  placed at the point. They say that an anchor tab starts at the first
  character of the anchor string. They don't mention rotated pages, crop
  boxes or the vertical reference point, so D-0002 stands for those: the
  displayed page frame, and the font's `/Ascent` above the baseline. An
  `/Ascent` that isn't above 0, or is above 2000 thousandths of an em, counts
  as missing. Then, or when the font that drew the glyph can't be told apart
  from another with a different `/Ascent`, the top of the glyph's ink is used.
- **Rationale:** The ascent keeps the position the same whichever letter the
  anchor starts with. The choice is in one function, so a correction is
  small.

## D-0141: Anchor matching where the docs are silent

- **Basis:** signxline's own choice. Example — Signing via email (2).
- **Status:** Accepted by the maintainer (2026-12-25).
- **Context:** The published specification describes case, whole-word and
  extra-whitespace matching. It doesn't say what happens across lines, in
  annotations or with ligatures, and it contradicts itself on the
  whole-word default.
- **Sources:** `docusign/OpenAPI-Specifications` commit `858a3ae5`,
  `esignature.rest.swagger-v2.1.json`, definition `signHere`
  (`anchorCaseSensitive`, `anchorMatchWholeWord`,
  `anchorAllowWhiteSpaceInCharacters`); Plan 1.4 design §6.
- **Decision:**
  - Whole-word matching is off by default. The property's description says
    so, although one of its examples calls `true` the default.
  - An anchor doesn't match across a line break, or across a gap wider than
    3 em, such as between table columns. A move of more than 0.5 em backwards
    or across the writing direction counts as a line break.
  - A gap wider than 0.2 em counts as one space, unless there is whitespace
    beside it.
  - Extra whitespace is allowed by default: one whitespace character between
    two characters of the anchor, and any number where the anchor has some.
  - Matching isn't case-sensitive by default. Each character is lower-cased by
    itself.
  - For a whole word, the characters beside the match must not be letters or
    digits.
  - Matches don't overlap. Matches of a one-character anchor with nothing
    between them count as one.
  - Whitespace at either end of an anchor is ignored. All whitespace
    characters are equal.
  - Text in annotations and form-field values isn't searched.
  - Hidden, white and tiny text is searched.
  - Ligatures match their letters. Composed and decomposed accents aren't
    unified.
  - Punctuation in the document isn't skipped inside a match. The
    specification says that matching ignores punctuation. This is our
    reading of it, based on its example (`water` matches `water.`).
  - The same text drawn twice within 1 point counts once.
- **Rationale:** Each rule avoids a tab the sender can't explain, such as
  one anchored to the end of one line and the start of the next. Hidden
  text must match because the docs recommend invisible anchors.

## D-0142: Encrypted and damaged PDFs

- **Basis:** signxline's own choice.
- **Status:** Accepted by the maintainer (2026-12-25).
- **Context:** The public docs read for Plan 1.4 don't say how protected or
  damaged PDFs are handled. The sub-project 1 design §7 refuses PDFs that
  need a password and files that can't be repaired.
- **Sources:** sub-project 1 design §7; Spike B ("Gaps for Task 4"); Plan
  1.4 design §4.
- **Decision:** A PDF that opens with the empty password is accepted, even
  if it restricts editing. Files we write from it aren't encrypted. A PDF
  that needs a password, or uses unknown encryption, is refused. So is a file
  that can't be shown to be plain or decrypted: one with an encryption
  dictionary among its objects that its trailer doesn't name, or with the name
  `/Encrypt` before anything that a reader could take for its value, even in
  the text of a page. The name alone doesn't make a file encrypted. A damaged
  file is accepted if the parser can rebuild it and the file can also be
  rewritten, because stamping and sealing need that. Opening a file checks
  only the first. It is refused if its page tree shows that a page is
  missing or in the wrong place, as after a wrong offset. Plan 1.4b has to
  check the second when it prepares the file, by trying a stamp (Plan 1.4
  design §13).
- **Rationale:** Such a PDF can be read by anyone who has it, and the sender
  has chosen to send it for signature. A stamped or sealed file can't keep
  the old encryption without its owner's key. Nobody would notice a page that
  is missing from a contract without an error.

## D-0143: The look of the envelope-ID stamp

- **Basis:** signxline's own choice.
- **Status:** Accepted by the maintainer (2026-12-25).
- **Context:** The specification says that an envelope can be stamped with
  its ID. The public docs read for Plan 1.4 don't describe the stamp's
  position, size or wording.
- **Sources:** `docusign/OpenAPI-Specifications` commit `858a3ae5`,
  definition `envelopeDefinition` (`envelopeIdStamping`); sub-project 1
  design §8; Plan 1.4 design §9.
- **Decision:** One line of 7-point Helvetica in black at the top-left of
  every page: left edge 18 points in, top of the capitals 12 points down,
  upright as displayed. The caller supplies the wording, which is our own.
- **Rationale:** The design asks for small text at the top-left. 18 and 12
  points stay inside most printers' margins.

## D-0144: Unusual page boxes, and removing signed fields

- **Basis:** signxline's own choice.
- **Status:** Accepted by the maintainer (2026-12-25).
- **Context:** The public docs read for Plan 1.4 don't say how pages with
  unusual entries are measured, or what happens to a signature in a form field
  that becomes a tab. Each choice changes where a tab goes, which files are
  refused or what is lost.
- **Sources:** ISO 32000-2, page boxes and rotation, interactive forms;
  hayro-syntax 0.9.0 `src/page.rs`; Plan 1.4 design §5 and §9.
- **Decision:**
  - `/UserUnit` is ignored, for the page size and for positions.
  - A page whose visible box has no area is A4. Sides are at least 1 point.
  - A box with a corner or size that isn't finite makes the whole file
    malformed, and it is refused.
  - A `/Rotate` that isn't a multiple of 90 counts as 0.
  - Removing the form fields also deletes the signatures in them. The caller
    can ask beforehand whether the file has signatures.
- **Rationale:** Positions must fit the page image. hayro renders with these
  boxes and rotations and doesn't apply `/UserUnit`, so any other rule would
  put tabs off the image. Rewriting a file breaks its signatures anyway, and a
  signature that is left in it would look valid to a reader who doesn't check.

## D-0145: The tab model where the docs are silent

- **Basis:** signxline's own choice. The maintainer decided form data as
  stored without a public page settling it. Example — Envelope tab data (9).
- **Status:** Decided (Plan 1.4b).
- **Context:** Plan 1.4b stores tabs, places them, answers them, and reads
  them back as form data. The spec file and the public pages name the
  fields, but leave open which of them signxline must honour, how values
  are written, who may hold tabs and when they may change.
- **Sources:**
  - `docusign/OpenAPI-Specifications` commit `858a3ae5`,
    `esignature.rest.swagger-v2.1.json` ("the spec file"), read 2026-12-21:
    the definitions `tabs`, `EnvelopeRecipientTabs`, `EnvelopeDocumentTabs`,
    the 18 tab definitions, `radio`, `listItem`, `localePolicyTab` and
    `document`. Among them: `senderRequired`, which makes filling the tab a
    duty of the sender before the send; `applyAnchorTabs`, which it only
    describes as reserved for DocuSign; `include_anchor_tab_locations`,
    false by default, which when true adds the tabs with anchor
    properties; `page_numbers`, described both as page GUIDs and, in its
    example and note, as single page numbers; and the note of the tab
    update that changing a tab with `templateLocked` set is an error. Read
    again 2026-12-24 for form data: the operation `FormData_GetFormData`
    and the definitions `envelopeFormData`, `recipientFormData`,
    `formDataItem` and `prefillFormData`; it lists `created` among the
    statuses that answer carries.
  - developers.docusign.com
    `/docs/esign-rest-api/reference/envelopes/enveloperecipienttabs/`, the
    index page of the group, read 2026-12-21: tabs belong to signers and
    in-person signers; nine types (sign here, initial here, date signed,
    full, first and last name, email address, company, title) have values
    that cannot be set; on lists, its table of types and its table of
    properties disagree.
  - The reference pages `…/enveloperecipienttabs/list/`, `…/create/`,
    `…/update/`, `…/delete/` and `…/envelopedocumenttabs/get/`, the first
    part of each read 2026-12-21 and the rest 2026-12-23: the list page's
    `include_anchor_tab_locations` and `include_metadata`; positions are
    integers at 72 DPI and `tabLabel` has at most 500 characters; some
    anchor fields can be set in a `POST` only; the update answers `200`
    with an `errorDetails` per failed item, works on drafts, and on an
    envelope in process only for recipients whose status is `created`,
    other changes going through a correction flow; the delete works on
    drafts; the document's tabs take `page_numbers` as single page numbers.
  - `…/esign101/concepts/tabs/number-fields/`, read 2026-12-21: the number
    and currency formats, an example stored value with thousands
    separators, the default U.S. value with `useLongCurrencyFormat`, the
    example of the `fr` culture, and that a pair of formats with different
    separators is an error. Without a policy the sender's own locale
    policy applies.
  - `…/reference/envelopes/envelopeformdata/get/`, read 2026-12-24: the
    operation returns the envelope's tab data, for envelopes in process,
    completed or cancelled, to their sender and to callers they are shared
    with, and to a full admin who is a recipient, when an account setting
    lets senders download form data. It is silent on which tabs are
    included and how check box, radio or list values are written. The
    how-to page it links, `/docs/esign-rest-api/how-to/get-envelope-tab-values/`,
    read 2026-12-24, shows an answer whose `formData` lists are empty, so it
    settles none of these points.
  - developers.docusign.com `/platform/webhooks/connect/`, the JSON SIM
    event model, read 2026-12-22 (D-0170); Plan 1.7 design §7.3.
  - Plan 1.4b design §4, §5, §5.8 and §9.6. The maintainer's answer on #6,
    2026-12-24 (question 1: 1.4b adds form data and answers the values as
    stored).
- **Decision:**
  - **Types and fields.** The 18 types of design §5.1 are stored. Every
    other list of the spec file's `tabs` definition, and `tabGroups`, is
    refused when it is not empty, with `NOT_IMPLEMENTED_IN_THIS_RELEASE`
    naming the list, and so is a non-empty `documents[].tabs`. Fields that
    only change how a tab looks or is navigated (`italic`, `underline`,
    `fontColor`, `caption`, `disableAutoSize`, `templateLocked`,
    `templateRequired`, the `…Metadata` objects,
    `anchorTabProcessorVersion`, `source`, `status`) are accepted and
    ignored. Fields that would change what is signed or who may fill a
    tab are refused when their value asks for something, naming the
    field: `conditionalParentLabel`, `conditionalParentValue`, `shared`,
    `requireAll`, `requireInitialOnSharedChange`, `shareToRecipients`,
    `concealValueOnDocument`, `validationPattern`, `validationMessage`,
    `tabGroupLabels`, `customTabId`, `mergeField`, `formula`,
    `handDrawRequired`, `isSealSignTab`, `stampType` other than
    `signature`, `anchorTabScope`, and `senderRequired` when true. A false
    `senderRequired` is accepted: signxline does not enforce that the
    sender fills a tab before the send. `documents[].applyAnchorTabs` is
    accepted and ignored when absent, null or true (`true`, or `"true"` in any
    case), as anchors are always applied; any other value is refused,
    naming it, on `POST /envelopes` and `PUT …/documents`, because no
    permitted source says what `false` asks.
  - **`name`, `tooltip` and text without a limit.** `name` and `tooltip` are
    stored for every type and answered where the type's definition declares
    them. They, a radio group's `groupName` and a list item's `text` have no
    length limit beyond the cap on the request body. A `radioGroup`'s
    `tooltip` is accepted, ignored, logged once per account and process as
    `radioGroupTabs.tooltip`, and not answered: signxline keeps no property
    of a group beyond its `groupName` and `documentId`.
  - **Positions.** `pageNumber`, `xPosition` and `yPosition` are integers,
    the page at least 1 and the positions at least 0. A tab's top-left
    corner is on its page when `0 ≤ x < width` and `0 ≤ y < height`, in
    whole pixels after rounding, against the page's displayed size in
    points. A tab with both an anchor and a position is placed by the
    anchor, and its position fields are ignored. Once a document's pages
    are stored, every added or moved tab is checked against them at once;
    before that, at the next preparation. After the send, a tab moved onto
    a document without stored pages, or given such a `documentId`, opens
    that document first, inline, and is then checked against the pages
    stored.
  - **Sizes.** `width` and `height` from 1 to 10,000, `scaleValue` from 0.5
    to 2.0; defaults are D-0003's. The limit applies to the size sent, so
    a size times `scaleValue` may pass 10,000.
  - **Who holds tabs, and when.** Signers only: tabs on a carbon copy fail
    that recipient with `INVALID_REQUEST_PARAMETER`, and on a certified
    delivery they are an unknown field and ignored. On a draft that is not
    in the recycle bin tabs may always change. After the send, `POST`,
    `PUT` and `DELETE …/tabs` change only the tabs of a recipient who is
    still `created`, as the update page allows, so this is narrower than
    D-0133 for recipients. Otherwise `ENVELOPE_INVALID_STATUS`: on the
    whole call when the envelope's status is the cause, on the item when
    the recipient's is.
  - **Recipients added after the send.** The tabs of a recipient that
    `POST …/recipients` adds are placed at once, as `POST …/tabs` places
    them, when the recipient is still `created` after its own add. One that
    routing reaches at once (D-0133) is not, and its tabs fail the item
    with `ENVELOPE_INVALID_STATUS`.
  - **Tabs in a `PUT …/recipients` item** are added to the recipient's, as a
    `POST …/tabs` would, and replace none. A tab whose `tabId` the recipient
    holds (a tab, or an unplaced anchor source answered under that ID), and
    a group whose `groupName` and `documentId` it holds when every radio of
    the item carries a `tabId` of that group, are left as they are, neither
    added nor changed; a `tabId` counts as held in the form the server
    answers it, in any case. So an echo of a recipient read with
    `include_tabs=true` stores no tab twice and, after the send, fails no
    item that D-0133 allows. After the send, tabs left to add for a
    recipient who is no longer `created` fail the item with
    `ENVELOPE_INVALID_STATUS`; an item whose tabs are all left out does not
    fail for them.
  - **A document deleted from a draft** deletes its fixed tabs. A replaced
    document keeps them, and the next preparation checks them against the
    new pages.
  - **Values.** The values of the nine types the index page marks are
    ignored when sent; the signer and the completion fill them. A sender
    may pre-select a list item (`listItems[].selected`), as the spec file's
    `listItem` allows, although the index page contradicts itself on lists.
    A list's `value` is answered as its selected item's `value`, and a sent
    `value` is ignored, except in a template role (D-0214). A `numberTabs` value is a decimal number, an
    `emailTabs` value an address of the shape recipients have.
  - **`numericalTabs`.**
    - `numericalValue` is an optional `-`, digits either plain or in comma
      groups of three, and an optional `.` with one or two digits. It is
      answered with comma groups and two decimals (`-50,000.00`), whatever
      the locale. A tab without an amount answers no `numericalValue` in
      the tab reads, a `value` of `""`, and in form data a
      `numericalValue` and `originalNumericalValue` of `""`.
    - The bounds default to -999,999,999.99 and 999,999,999.99 and may not
      pass them; a `minNumericalValue` above the `maxNumericalValue`, or an
      amount outside the bounds, is `INVALID_REQUEST_PARAMETER` on the tab.
      `validationType` is `number` or `currency`, in any case, `number` by
      default.
    - The `value` is computed and answered; a sent one is ignored. The
      format names of the spec file are implemented as they spell their
      layout. Two formats agree when each separator is the same in both
      where both name one; a format without a decimal part agrees with
      either. A pair that does not agree is refused, also when one of the
      two comes from the culture. Where the spec file's example text
      differs from the name, the name decides. A `number` value uses the
      separators and the sign style of the formats in force, without the
      symbol.
    - `cultureName` is matched in any case. Only `fr` selects the `fr` row
      (`1 234 567.89 €`, `-1 234 567.89 €`, `EUR`), taken from the page's
      example. Every other culture, and none, uses the `en` row
      (`$1,234,567.89`, `($1,234,567.89)`, `USD`), built from the page's
      default U.S. value; the spec file's example puts a space after the
      symbol, and the row follows the page. `en` also stands in for the
      sender's own locale policy, as signxline has no per-user locale choice.
    - The currency symbol of `USD`, `EUR`, `GBP` and `JPY` is `$`, `€`, `£`
      and `¥`; any other code the spec file lists is written as its three
      letters, and a code it does not list is refused.
      `useLongCurrencyFormat` adds a space and the code, on a `currency`
      tab only.
  - **Limits.** At most 1000 tab items a request (D-0006), 10,000 tabs an
    envelope counting every anchor match, radio and transformed field (one
    more is `INVALID_REQUEST_PARAMETER`, on the call or, in preparation, on
    the document that would add it), 4000 bytes a `value`, 500 characters a
    `tabLabel`, and 1000 list items or radios a tab. A radio
    group item names at most 1000 radios, in a `PUT` or `DELETE` too.
  - **Request bodies.** No existing operation's body limit changes: tabs
    sent in a create or a recipients call fit in its limit, or the call is
    `413` `REQUEST_TOO_LARGE`. The three tab writes take up to 8 MiB
    (`TABS_BODY_LIMIT`, no more than the API's body limit), as 1000 tabs
    with long values do not fit in 1 MiB. A larger set of tabs is sent
    through `…/tabs`.
  - **Reads.** Each tab answers only the properties its type's definition
    declares, `tabLabel` being the type's name when none was sent and
    `status` initially `active` (D-0158). A `radioGroup` answers its
    `groupName`, recipient,
    `documentId`, `tabType` and `radios`, but not the `tooltip` or `value`
    its definition declares; the selection is answered on the radios. Radio
    sizes are stored and not answered. `include_anchor_tab_locations` and
    `include_metadata` are accepted and ignored, on
    `GET /envelopes/{envelopeId}` too: every tab is always answered, those
    with anchor properties included, although the list page and the spec
    file leave those out by default. `include=tabs` without `recipients`
    changes nothing, as tabs are answered inside their recipient. An anchor
    tab not placed yet is answered once, with its source's `tabId` and
    anchor fields and without a document, page or position; a `deleted`
    source is not answered. `page_numbers` is a comma list of page numbers,
    as the document-tabs page and the spec file's example have it (its
    description also speaks of page GUIDs); anything else is
    `INVALID_REQUEST_PARAMETER`. It filters radios by their own page and
    leaves out a group none of whose radios is left.
  - **Order**, as the definitions fix none: the lists in the order of
    design §5.1 (`TabType` in `signxline-core`); within a list, tabs in
    the order they were stored, then a type's unplaced anchor sources by
    `tabId`; in a group, its unplaced anchored radios after its placed
    ones. Every tab read and form data use it.
  - **Radio groups.** A `radioGroup` needs a `documentId`, also when its
    radios are anchored; its radios lie on that document. In `PUT` and
    `DELETE` a group is named by `groupName` and `documentId`, compared
    byte for byte, and a radio by its `tabId`; `PUT` changes neither of
    the two. A second group with the same pair on one recipient is refused
    with `INVALID_REQUEST_PARAMETER` on the item, on a create, on
    `POST …/tabs` and on `POST` and `PUT …/recipients`. A group item without
    radios is refused for the whole call. A group the recipient does not
    hold is `TAB_DOES_NOT_EXIST` (D-0149), and so is a radio the named
    group does not hold, on that radio. A group's errors are answered on
    each of its radios, as `radioGroup` has no `errorDetails`. A `DELETE`
    of a group item deletes the radios it lists; the group goes when the
    caller deletes its last radio and no anchor source of its radios is
    `pending` or `placed`. A document change keeps the group for its radios
    to be placed again; deleting its document deletes it with its radios'
    sources. A group's `value` is accepted only when empty or equal to the
    `value` of the radio it selects, else `INVALID_REQUEST_PARAMETER` on
    the item, and it is not answered.
  - **Changing tabs.** `PUT` changes a tab named by its `tabId` in the list
    of its type; it changes neither `tabId`, `recipientId` nor the anchor
    fields, which are ignored, as the update page lets some of them be set
    in a `POST` only. An unplaced anchor tab is changed or deleted through
    its source's `tabId`. Nothing is held back by `templateLocked`: it is
    ignored when sent, so no stored tab has it set, and the update note on
    it has nothing to apply to.
  - **`anchorMatchWholeWord`** is off by default, as D-0141 decides where
    the documentation contradicts itself.
  - **Form data** (`GET …/form_data`):
    - Answered in every state in which `GET /envelopes/{envelopeId}`
      answers the envelope, a draft before its preparation included, as
      the spec file lists `created` among the statuses. Every caller whom
      D-0130 lets see the envelope may read it, including an authorized agent (D-0326). The reference page names the sender, callers the
      envelope is shared with and full admins who are its recipients, and
      asks for an account setting for downloading form data; see the current [matrix](matrix.md) for the setting.
    - `recipientFormData` holds one item per recipient, in the order
      `GET …/recipients` answers them. Its `formData` holds one item per
      tab as `GET …/recipients/{recipientId}/tabs` answers it, in the order
      above: an unplaced anchor source once, each placed match as its own
      item, and neither a `deleted` source nor a dropped anchor. A
      recipient without tabs has an empty list.
    - An item's `name` is the tab's `tabLabel` as stored, a radio group's
      its `groupName`. Its `value` is the stored one and its
      `originalValue` what the sender had set, the same until the signer
      finishes (Plan 1.5): a check box
      `"true"` or `"false"`, a radio group its selected radio's `value`, a
      list its selected item's `value`, also in `listSelectedValue`, and
      `""` when nothing is stored or selected and for `signHere` and
      `initialHere`; the other types whose value cannot be set are `""`
      until the signer finishes. `numericalValue` and `originalNumericalValue`
      appear on numerical tabs only.
    - The envelope's `formData` holds the items of every recipient, one
      recipient after the other in the same order.
    - `prefillFormData` is never answered, as prefill tabs are refused.
      `errorDetails` is never set on an item. `SentTime`, `DeliveredTime`,
      `SignedTime` and `DeclinedTime` come only from the times signxline
      stores. The last three are missing until the recipient acts, except
      that carbon copies get `SignedTime` when the envelope completes.
    - The pages are silent on all of these points, except the statuses
      above.
  - **Tabs in Connect messages.** `includeData` `tabs` puts each signer's
    tabs into the recipients of the message's summary, as
    `GET /envelopes/{envelopeId}?include=recipients,tabs` answers them; a
    signer without tabs gets an empty `tabs` object, and other recipients
    get none. `recipients` alone puts no tabs into a message, also when
    another receiver's summary of the same event holds them. The tabs are
    read in the transaction of the event.
  - **Tabs too large for a summary.** The summary stored for an event is
    kept whole when it fits into the bound D-0175 sets for a stored summary
    (2 MiB). Else it is stored without the recipients' `tabs`, and the
    messages of receivers that asked for tabs say so with
    `data.tabsOmitted` `true`, signxline's own flag beside D-0175's; a
    receiver that asked for other parts keeps its summary. Only when it
    does not fit without its tabs either does D-0175 hold: no summary is
    stored, and the messages say `data.summaryOmitted`. That bound is fixed
    and separate from `connect.max_payload_bytes` (at least 64 KiB,
    D-0175), which applies later, when each message is built: the
    documents' bytes go first, then the whole summary, tabs included.
    `tabsOmitted` is written into `data` like D-0175's flags, so it counts
    toward that size, and it is never set beside `summaryOmitted` or in a
    message without a summary. A receiver that asked for tabs only after
    the event also gets it when the stored summary lacks them.
- **Rationale:** Every field that would change what is signed or who fills
  it is either honoured or refused by name, never dropped. Where the pages
  contradict each other or are silent, signxline takes the reading that is
  documented somewhere and keeps one rule for every path that reads tabs,
  so a client sees the same tab whichever operation it uses.

## D-0146: Anchors

- **Basis:** signxline's own choice. Example — Signing via email (2).
- **Status:** Decided (Plan 1.4b).
- **Context:** Anchor tabs are placed where a text occurs in the documents.
  The public pages say every occurrence places a tab and that a missing
  anchor is an error, but not how alignment, units, limits or changes of a
  draft's documents work.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/esign101/concepts/tabs/auto-place/`, read
  2026-12-21: offsets, units and alignment; every occurrence places a tab;
  an anchor that is not found returns an error; hidden anchor text is
  recommended; the offset of a right-aligned tab is measured from the
  anchor's right edge. It names no limits and no error code. The spec file
  (`docusign/OpenAPI-Specifications` commit `858a3ae5`), read 2026-12-21:
  the anchor fields, `anchorUnits` without `points`, and a right-aligned
  tab's left side lined up with the last character. D-0141 for matching;
  Plan 1.4 design §6.4 and §13; Plan 1.4b design §6.
- **Decision:**
  - **Search.** Every document of the envelope is searched, in document
    order, and every match places a tab. A `documentId` sent with an anchor
    tab must name a document of the envelope but does not limit the search.
    The one exception: the anchored radios of a `radioGroup` are searched
    and placed in the group's `documentId` only.
  - **Queries.** A query is the trimmed anchor string with its three
    matching flags; tabs with the same query share its matches. Strings
    that differ only in case are separate queries, also when matching
    ignores case, and each counts toward the limit below.
  - **Position.** `left` (the default) starts at the anchor's first glyph,
    `right` at the right edge of its last glyph, which follows the auto-place
    page. `points` is accepted as a synonym of `pixels`, both being 1/72
    inch; `inches`, `mms` and `cms` are converted, and any other unit is
    `INVALID_REQUEST_PARAMETER` on the item. Decimal and negative
    offsets are allowed, and the result is rounded once, half away from
    zero. A match whose tab's top-left corner falls off its page fails the
    document, as a fixed tab would.
  - **Limits.** An `anchorString` has at most 200 characters after trimming
    and may not be empty; an envelope has at most 100 distinct queries; one
    anchor tab places at most 1000 tabs, counted across all documents. The
    first two are checked on the request, the third in preparation, on the
    document where the 1001st match falls.
  - **Not found.** Whether an anchor was found is decided per tab, within
    the documents it searches. A tab not found fails the preparation with
    `ANCHOR_TAB_STRING_NOT_FOUND` (D-0149), naming its group's document for
    an anchored radio and the envelope's first document otherwise, unless
    it has `anchorIgnoreIfNotPresent`; such a tab is dropped and not
    answered, and a radio group left without any radio is deleted. This differs from deciding per query only when an anchored
    radio shares its query with a tab that searches other documents (a tab
    of another kind, or a radio of a group on another document): the radio
    may be found nowhere in its group's document while the other tab is
    found elsewhere. A document
    whose text cannot be searched fails with
    `ANCHOR_TAG_PROCESSING_FAILURE`.
  - **Sources and placed tabs.** An anchor tab as sent is kept as its
    source. Its first match keeps the source's `tabId`; each further match
    is a new tab with its own `tabId`.
  - **A selected radio** whose anchor matches more than once is selected on
    its first match only, and on none when its group already has a selected
    radio that stays.
  - **A placed tab that is moved** is detached from its source and stays a
    fixed tab. When that tab holds its source's `tabId`, the source takes a
    new one in the same write, and its other placed tabs follow it, so no
    detached tab shares an ID with a source.
  - **A source whose last placed tab the caller deleted or moved**, or that
    the caller deleted while it was pending, is `deleted` and never placed
    again: a moved tab replaces its match. While other matches of the
    source are placed it stays, and a later document change searches the
    anchor again, the moved tab's match included.
  - **When a draft's documents change** (a document added, replaced or
    deleted), every tab an anchor placed is deleted and every source that
    is not `deleted` is pending again, so the next preparation searches the
    new documents. Changes to the second and later matches are lost, and
    they get new `tabId`s. The first match takes its source's `tabId`, and
    changes to it are kept: they are stored on the source too, so the
    matches placed again all take them. When a form field of a transformed
    document has the `tabLabel` of such a tab or of a dropped anchor, the
    transformed tabs are made again too, and the caller's changes to them
    are lost, since the field may now need its own tab or have lost it
    (D-0147). A change that touches no such field leaves them. Once
    the envelope is sent, documents cannot change and no preparation moves
    a placed tab.
- **Rationale:** The auto-place page is followed where it speaks: every
  occurrence, and the right edge for right alignment, where the spec file's
  wording is less exact. The limits bound the cost of a search, which grows
  with the length of the text times that of the anchor; the worker's limits
  bound the rest. Placing again after a document change is the only way the
  tabs can match the new text.

## D-0147: `transformPdfFields`

- **Basis:** signxline's own choice. The maintainer decided unsupported field
  types and recipient fallback without a public page settling it.
- **Status:** Decided (Plan 1.4b).
- **Context:** With `transformPdfFields`, a PDF's form fields become tabs.
  The public page describes how a field's name picks the tab type and how
  its properties map, but not case, collisions, the recipient when the
  public page and the design differ, or what happens when a draft changes.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/esign101/concepts/tabs/pdf-transform/`, read
  2026-12-21: name fragments after the prefixes,
  written `Docusign` (older material `DocuSign`) and `eSign`; the property
  mapping; `assignTabsToRecipientId` defaulting to 1; `tabLabel` matching
  that counts case; a field without a fragment becoming a data field. It
  does not say whether the prefixes count case. The spec file
  (`docusign/OpenAPI-Specifications` commit `858a3ae5`), read 2026-12-21:
  `document.transformPdfFields` and `assignTabsToRecipientId`.
  `/docs/esign-rest-api/esign101/error-codes/troubleshooting-common-errors/`,
  read 2026-12-21: `UNABLE_TO_LOAD_DOCUMENT` for processing that would
  break an existing signature. Sub-project 1 design §7 (the first signer;
  a working copy for every PDF); D-0144. The maintainer's answers on #6,
  2026-12-24: fields of types signxline does not offer fail the document,
  and a field without a fragment follows the page (question 5); the page's
  recipient first, then the design's (question 6).
- **Decision:**
  - **Type.** A name that contains, anywhere, a fragment right after
    `Docusign` or `eSign` gives that type, the longest fragment winning.
    `Docusign` and the fragment are compared without regard to case;
    `eSign` only exactly in that case, since without regard to case it
    occurs in everyday words such as `DesignDate` or `ResignNumber`.
  - **No fragment:** a `text` tab, whatever the field's kind. Push buttons
    and hidden fields make no tab. `IgnoreTransform` makes none either, and
    wins over a `tabLabel` match: such a field gives no value to a sender's
    tab.
  - **Types outside the 18** (`EnvelopeID`, `SSN`, `ZIP5`, approve,
    decline, view, attachments) fail the document with
    `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming the tab type.
  - **Properties**, as the page maps them: the name to `tabLabel` (the
    type's name for a widget without one), the tooltip to `name`, read-only
    to `locked`, required to `required`, and the maximum length to
    `maxLength`. The field's current value, when it has one, wins over its
    default value; a check box or radio sets `selected`. A radio group's
    tooltip is dropped (D-0145).
  - **`tabLabel` matching.** A field whose name equals, in its exact case,
    the `tabLabel` of one of the sender's tabs (fixed tabs, anchor sources
    not placed yet, except those dropped because their anchor is not
    found, and the tabs placed from the others, where the tabs of one
    source with the same label count as one; transformed tabs are not the
    sender's) makes no tab. Its value is untrusted document text and is
    never stored without the check a sent value gets. The first rule that
    applies decides:
    - two or more of the sender's tabs carry the label: the document fails
      with `INVALID_REQUEST_PARAMETER`;
    - the tab's type takes no value from the sender (the nine of D-0145,
      `numerical`, `checkbox` and `radioGroup`): the document fails the
      same way;
    - the sender gave the tab a value, or selected a list item: the
      field's value is not used;
    - the field has no value: nothing is written;
    - otherwise the value must pass the check a sent value of that type
      gets (a list's must be the `value` of one of its items, which is
      then selected); if it fails, the document fails, the message naming
      the document and never the field.
  - **A value a field gave** is the field's, not the sender's: whenever
    the transformed tabs are made again (below) it is taken back first, a
    list's selection too, and comes from the fields there are then. A
    value the caller gives the tab makes it the sender's; one sent
    unchanged does not, unless it selects another item of a list with the
    same `value`.
  - **U+0000** in a field's name, tooltip, value, options or on-state fails
    the document with `INVALID_REQUEST_PARAMETER`: PostgreSQL cannot store
    it, and both databases answer alike.
  - **Conflicting values.** Two widgets of one name that give a sender's
    tab different values fail the document, as nothing says which one the
    tab takes, and so do two documents that would give one sender's tab two
    values (the later document fails).
  - **Recipient.** Every other transformed tab goes to the document's
    `assignTabsToRecipientId`, else recipient 1. That recipient must be a
    signer; if recipient 1 does not exist or is not a signer, the first
    signer by routing order and then `recipientId`. An
    `assignTabsToRecipientId` that names no signer, or an envelope without
    a signer, fails the document with `INVALID_REQUEST_PARAMETER`.
  - **Groups and lists.** Radio buttons with the `Radio` fragment that
    share a name make one group, each radio valued by its on-state. A
    transform that would give a recipient two radio groups with the same
    `groupName` and `documentId` fails its document. A list field becomes a
    `list` whose items are the field's options; a value that is not among
    them selects nothing and is lost.
  - **Widgets.** A transformed tab keeps its widget's position and size,
    rounded, and is checked as a sent tab is.
    - A widget partly on its page whose top-left corner is not on it is
      moved so that the corner is, and keeps its size.
    - A widget whose size rounds to zero makes no tab, and its field is
      removed like the others, unless the field is required or its name
      asks for a tab type (such as `DocusignSignHere`).
    - Such a field of zero size, a size over 10,000 pixels, and a widget
      wholly off its page fail the whole document with
      `INVALID_REQUEST_PARAMETER`.
  - **Signed documents** are refused with `UNABLE_TO_LOAD_DOCUMENT`,
    whatever a later call of the same worker request answers.
  - **Working copy.** Only a transformed document gets a working copy, kept
    beside the original; for every other document the original is the
    working copy, as 1.4b changes nothing in it (sub-project 1 design §7
    asks one for every PDF). A transform always reads the original. A
    document transformed again loses its earlier working copy, the images
    cached of it and its transformed tabs in the same write that stores the
    new ones.
  - **Made again.** On a draft, the transformed tabs are made again when
    the documents or the recipients change (a recipient added or deleted,
    or its `routingOrder` changed; a recipient change deletes them at
    once), and whenever a tab that did not come from a transform is added
    or deleted or its `tabLabel` or `value` changes. A deleted document
    may have held such a tab, so every transformed document is then made
    again; one added or replaced leaves the others as they are, unless a
    field gave a sender's tab its value (above) or has the `tabLabel` of
    an anchor's tab (D-0146). The caller's own
    changes to transformed tabs clear nothing: they last until such a
    remake, are then lost, and the tabs get new `tabId`s. A moved
    transformed tab stays transformed and is remade like the others. After
    the send, a recipient's transformed tabs stay with it.
  - **Drafts from before Plan 1.4b.** Plan 1.3 kept the flag for the
    envelope only, so which documents asked is lost. Their documents' new
    flag is false; a draft whose envelope flag is set and that has a
    document is blocked until its documents change (D-0149). A sent
    envelope keeps its forms as they are.
- **Rationale:** The public page is followed where it speaks, as the
  maintainer chose. Comparing `eSign` in any case would turn ordinary field
  names into typed tabs that then fail on their values. A form field's text
  is checked like anything a caller sends, because it is untrusted. What
  happens to widgets off their page or without a size is our choice, not
  taken from a DocuSign source: real forms have fields a point over the
  edge, and empty data fields that show nothing, and neither should stop an
  envelope. A field that somebody has to fill or sign is never dropped
  silently.

## D-0148: Page images

- **Basis:** signxline's own choice. The maintainer decided PNG and the
  imageBytes interpretation without a public page settling it.
- **Status:** Decided (Plan 1.4b).
- **Context:** Two operations serve a document's pages: one image, or a
  window of pages with their sizes. Their pages leave the format, the
  range of some parameters and the meaning of `imageBytes` open.
- **Sources:** The spec file (`docusign/OpenAPI-Specifications` commit
  `858a3ae5`), read 2026-12-21: `Pages_GetPageImages` (`dpi` 1 to 310,
  default 94; `nocache`, true by default; `show_changes`; `max_width`,
  `max_height`), `Pages_GetPageImage` (only `image/png`), and the
  definitions `page` (with an `errorDetails`, and `imageBytes` described as
  a number of bytes) and `pageImages`. developers.docusign.com
  `/docs/esign-rest-api/reference/envelopes/envelopes/getpageimages/` and
  `…/getpageimage/`, the first part read 2026-12-21 and the rest
  2026-12-23: the same range and default for the list only, `start_position`
  offering `thumbnail` without saying what it returns, `prefer_svg`, and
  `max_width` and `max_height` recalculating the DPI. The troubleshooting
  page `/docs/esign-rest-api/esign101/error-codes/troubleshooting-common-errors/`,
  read 2026-12-21: `PAGE_IMAGE_NOT_FOUND`. Sub-project 1 design §7 (WebP
  with a PNG fallback; the three widths); Plan 1.4 design §2 and §7; Plan
  1.4b design §8. The maintainer's answers on #6, 2026-12-24: PNG only
  (question 2), and the base64 image in `imageBytes`, kept here as an
  inference (question 8).
- **Decision:**
  - **Format.** PNG only. `prefer_svg` is ignored, on both operations.
  - **Size.** `dpi` is an integer from 1 to 310, default 94, as documented
    for `Pages_GetPageImages`, and the same for `Pages_GetPageImage`, whose
    page gives neither. `max_width` and `max_height` (integers of at least
    1) lower the scale until the image fits. The library's limit (8192
    pixels a side, 32 million pixels) lowers it further instead of failing.
    When the library's rounding still passes a limit, the scale is lowered
    again, one pixel of the larger side at a time, until the image fits.
  - **`GET …/pages`** reads `dpi`, `max_width` and `max_height` as the
    single image does, then lowers each image further, to at most 1600
    pixels wide and 4 million pixels. Its answer has the image's
    `Cache-Control: private, no-store` and `nosniff`. Its `dpi`, `width` and `height` are
    those of the image sent. `imageBytes` carries the image in base64: the
    spec file and the reference page call the field a number of bytes,
    while the operation returns images, so this is an inference, which the
    maintainer agreed to. A window has at most 10 pages (`count`, default
    10) and 16 MiB of images before base64; it ends before the page that
    would pass that, but its first page is always sent. `start_position` is
    a page index from 0, and `thumbnail` is `INVALID_REQUEST_PARAMETER`.
    `nextUri` and `previousUri` are relative, as 1.3's `uri`s are, and carry
    `start_position` and `count`. `nocache` and `show_changes` are ignored,
    as the cache is never stale. The `page` definition allows an
    `errorDetails` on each page; signxline sets none, as the call answers
    whole or fails: when the document cannot be opened, or any page of the
    window fails or passes a worker limit, it answers `PAGE_IMAGE_NOT_FOUND`
    and no page.
  - **`pageId`s** are GUIDs, stored with the page list by the first read
    or the preparation that opens the document, and kept until the document
    is sent again or deleted. A read whose opened document was replaced
    meanwhile, or got a working copy, opens the current one once more, and
    fails with `PAGE_IMAGE_NOT_FOUND` if that changed too. A replacement
    committed after the read's last check is not seen: the read then
    answers the document as it was when the request came in.
  - **`{pageNumber}`** of `0` or past the last page is
    `PAGE_IMAGE_NOT_FOUND`, and so is a render of the page that fails or
    passes a worker limit. One that is not a decimal integer (`a`, `-1`,
    `1.5`) is `INVALID_REQUEST_PARAMETER`. `show_changes` is ignored here
    too. On both operations, a document that is not a PDF yet (Plan 1.7
    converts it at the send) is `PAGE_IMAGE_NOT_FOUND`.
  - **Cache.** Images are cached only for the three widths of sub-project 1
    design §7 and the default, keyed by the bytes that were rendered (the
    working copy, or the original), the page and the width. A working copy
    or a replaced document therefore makes every older image unreachable
    at once, and no read can meet a stale one.
  - **Slots.** Page requests have worker slots of their own. One that finds
    no free slot within its wall-clock limit is `503` with `Retry-After: 5`
    and no body.
- **Rationale:** PNG is the only type the spec file lists for the image.
  Lowering the size instead of failing still answers a giant page, and the
  caps bound the memory one answer holds.

## D-0149: The render worker, preparation and its errors

- **Basis:** signxline's own choice. The maintainer decided the anchor error
  and memory guard without a public page settling it.
  Example — Send binary documents (3).
- **Status:** Decided (Plan 1.4b).
- **Context:** Every PDF is parsed in a child process that a hostile file
  cannot use to take the server down. Preparation opens, searches and
  checks the documents before a send. The public pages list some of the
  errors this can give, but not all, and say nothing of limits.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/esign101/error-codes/` and
  `…/troubleshooting-common-errors/`, read 2026-12-21: statuses, and
  `ANCHOR_TAG_PROCESSING_FAILURE`, `PAGE_IMAGE_NOT_FOUND`,
  `PDF_VALIDATION_FAILED` and `UNABLE_TO_LOAD_DOCUMENT`.
  `/docs/esign-rest-api/esign101/concepts/tabs/auto-place/`, read
  2026-12-21: an anchor that is not found is an error, without a code.
  Issues #6 and #8 of DocuSign's MIT-licensed
  `docusign/sample-app-emr-java`
  (https://github.com/docusign/sample-app-emr-java/issues/6 and
  …/issues/8, read 2026-12-24): the code `ANCHOR_TAB_STRING_NOT_FOUND` with
  status `400`, which a DocuSign member explains as the anchor string not
  being in the document. The spec file (`docusign/OpenAPI-Specifications`
  commit `858a3ae5`), read 2026-12-21: `envelope` has no `errorDetails`;
  `envelopeIdStamping`. Sub-project 1 design §6.2 (a send prepares again);
  Plan 1.4 design §3.5 and §13; D-0142; Linux `setrlimit(2)` and
  `prctl(2)`; Plan 1.4b design §9 to §11. The maintainer's answers on #6,
  2026-12-24: the anchor code and its source (question 4), and the
  refusal to start where memory cannot be limited (question 7).
- **Decision:**
  - **Errors.** `PDF_VALIDATION_FAILED` for a file that cannot be opened or
    checked, and for a worker limit, an abort, an oversized reply or a
    crash while opening or checking it; `UNABLE_TO_LOAD_DOCUMENT` for a
    signed document with `transformPdfFields` (D-0147) and, as in Plan 1.3,
    a preparation past the send budget, unless it was waiting for a free
    worker slot: that is the server's state and not the document's, so the
    send answers `503` with `Retry-After: 5` and no body, as a page image
    does (D-0148), and may be tried again. Tabs added after a send
    (through `…/tabs` or `…/recipients`) answer the same way: the whole
    call `503` while it waited for a slot, and the item
    `UNABLE_TO_LOAD_DOCUMENT` otherwise.
    `ANCHOR_TAG_PROCESSING_FAILURE` when
    a document's anchor search fails or passes a limit; too many matches
    or form fields are `INVALID_REQUEST_PARAMETER`, as the tab limit is;
    `PAGE_IMAGE_NOT_FOUND` for page images (D-0148). Oversized replies and
    aborts count as the document's fault, not the server's. A library error
    the worker does not know counts as an internal error of the file.
  - **`ANCHOR_TAB_STRING_NOT_FOUND`**, status `400`, for an anchor that is
    not found (D-0146). The auto-place page documents the error but not its
    code. The code and its status are taken from issues #6 and #8 of
    `docusign/sample-app-emr-java`, where a DocuSign member explains its
    meaning; only the code, its status and its meaning are taken, and the
    message is signxline's own words. The maintainer chose this code and
    accepted the text of those issues as its source (on #6, 2026-12-24).
  - **`TAB_DOES_NOT_EXIST`** is signxline's own code: a `PUT` or `DELETE`
    of a `tabId`, or of a radio group's `groupName` and `documentId`, that
    the recipient does not hold, or of a radio the named group does not
    hold (on that radio). Its message names the item by its path in the
    request.
  - **Signals.** `Limit(Cpu)` only on `SIGXCPU`. A `SIGKILL` the parent did
    not send is a crash, also the kernel's at the hard CPU limit, which a
    child that inherited `SIGXCPU` ignored or blocked runs on to; the
    parent does not read the child's CPU time to tell them apart. A crash
    is the document's fault too. Three ends are not: the exit of a child
    that could not set itself up, which has read nothing yet; `SIGTERM`,
    `SIGINT` and `SIGHUP`, which stopping the server can send to its
    children (they block them); and, for the job of a draft, a `SIGKILL`
    from outside, as the kernel out of memory sends one. The job tries
    again and stores nothing. A send answers `500` for the first two, and
    counts the `SIGKILL` as a crash, since it cannot tell whose fault it
    was.
  - **Stored errors.** A preparation error is stored only when it names a
    document (its code and `documentId` are both set, a `CHECK` of the
    migration), and is answered in that document's `errorDetails` only, as
    the spec file's `envelope` has none. The next change clears it.
  - **The job of a draft.** Every write of a draft that leaves work
    unprepared (a document without a mark of this build, or a pending
    anchor source) and has no stored error or block enqueues the
    `prepare_envelope` job at its new version; a write that stores an error
    enqueues none. The job prepares at that version and ends when another
    write won meanwhile. An error of the document is stored by a write at
    the job's version, which raises the version like any write and adds one
    `prepare` audit event naming only the code and the document ID. A
    server fault is retried by the queue and stores nothing: an error of
    the store, a document whose bytes cannot be read, a worker that cannot
    start or was stopped from outside, an incomplete result, or a write
    that is refused or whose commit is uncertain. The send budget does not
    bound the job: each document ends at its worker's limits, with an error
    that is stored, and a draft that takes more than 15 minutes in all is
    given up, not retried and without an error, since its send prepares it.
    These jobs run apart from the others, one for each job slot, and one
    account's drafts take at most half of the slots, rounded up. The
    job does nothing for a draft that is blocked, already holds an error,
    has no document, or has a document that is not a PDF yet, which its
    send converts and prepares.
  - **Marks.** A send reuses what is still marked prepared. Marks are
    cleared by the caller's changes that could change a result (design
    §9.2), never by preparation's own writes. On a draft a mark counts only
    for the build that set it, and only with the document's whole page list
    stored; a document that is not a PDF never counts. After the send a
    mark counts whatever build set it, and nothing is prepared again: only
    `open` for documents without pages, anchors, and the check of new or
    moved fixed tabs. Sub-project 1 design §6.2 says a send always prepares
    again; preparation is deterministic, so what a mark covers would come
    out the same.
  - **The build.** The build ID is the SHA-256 of the running executable.
    On Linux it is read through `/proc/self/exe`, from which the child is
    started too, so the child is always that build. Elsewhere it is read
    from `current_exe()`, and the pool records that file's identity and
    starts no child once the file has changed; requests then fail with
    `500` until a restart. A replacement between the process's start and
    that read goes unseen. `serve` refuses to start if the ID cannot be
    read.
  - **The stamp check.** Preparation stamps every document once with a
    test text and throws the result away; a document that cannot be
    stamped fails with `PDF_VALIDATION_FAILED`, at the send rather than
    after everyone signed.
  - **`envelopeIdStamping`** is stored on a create and on a draft's
    `PUT /envelopes`, and answered by `GET` and the lists; it is no longer
    an ignored field there. A value equal to the stored one is no edit, on
    any status; a different one on any envelope but a draft outside the
    recycle bin is `ENVELOPE_INVALID_STATUS`. A value other than `true`,
    `false` or those words as strings in any case is
    `INVALID_REQUEST_BODY`, as for 1.3's other booleans.
    `PUT …/documents` still accepts, ignores and logs it.
  - **Envelopes from before Plan 1.4b.** The migration marks no document
    prepared and enqueues no job. A draft is prepared by the job of its
    next change, or at its send. A draft whose envelope-level
    `transformPdfFields` is set and that has a document is blocked with
    `INVALID_REQUEST_PARAMETER` on its first document until its documents
    change (D-0147); a draft without a document is not. A sent envelope
    stays as it is: it has no tabs, and its documents' pages are stored by
    the first read that opens them.
  - **Too large.** `TooManyFields` (more than 10,001 widgets, or a reply
    over 8 MiB, which a legitimate form of 10,000 fields with more than
    about 800 bytes of JSON each also meets) and a page list over its cap
    (about 45,000 pages) refuse the document.
  - **Limits and slots.** Each child has its own CPU-time, wall-clock and
    memory limits, set before it reads the document: by default 2048 MiB
    of address space, 20 s of CPU and 30 s of wall clock to prepare a
    document, 10 s and 15 s for a page request. Three kinds of slot run
    them: 2 for sends and tabs after the send, 1 for the job, 2 for page
    images, so that neither page requests nor the job can hold the slots a
    send waits for. One account holds at most half of the send slots,
    rounded up, as for the job (#73): its sends, tabs after a send and
    completion trials wait for its share, and that wait counts as waiting
    for a slot (`503`), so one account cannot keep the others waiting.
  - **Platforms.** Where memory cannot be limited (any system but Linux),
    `serve` refuses to start unless `render.allow_unenforced_memory_limit`
    is true.
- **Rationale:** A file is the caller's input: whatever it does to the
  child fails its own request, and the server answers the next one. Errors
  use the documented codes with their documented meaning; the one code no
  page lists comes from a public DocuSign repository, as the maintainer
  chose. Reusing what is still prepared keeps sends inside their budget.

## D-0150: When an envelope is delivered

- **Basis:** signxline's own choice. Example — Embedded signing (1).
- **Status:** Decided (2026-12-23).
- **Sources:** Plan 1.5 design §4.1 records the decision and cites
  [status codes](https://developers.docusign.com/docs/esign-rest-api/esign101/concepts/envelopes/status-codes/)
  and [event triggers](https://developers.docusign.com/platform/webhooks/connect/event-triggers/).
- **Decision:** Continue marks one recipient as having opened the envelope.
  Opening a link alone does nothing to delivery. The envelope moves from
  `sent` to `delivered` when all signers and certified deliveries have opened
  it, including those in later routing orders. A recipient change can meet
  this condition too. Adding someone later never reverses delivery.
- **Rationale:** The public descriptions count all recipients. We exclude
  carbon copies because they have no action to take.

## D-0151: Recipient views: matching, refusals, ignored fields

- **Basis:** signxline's own choice. Example — Embedded signing (1).
- **Status:** Accepted by the maintainer (2026-12-25).
- **Context:** The public pages say what `createRecipientView` is for and list
  its fields. They don't say how each mismatch is answered, which web
  addresses are accepted, or what happens to a finished envelope: one place
  allows views of `sent` envelopes only, another has an event for final ones.
- **Sources:** all read 2026-12-24.
  - The published OpenAPI file (commit `858a3ae`),
    `Views_PostEnvelopeRecipientView`: `201` with `url`, `400` with
    `errorDetails`; once, for five minutes; `authenticationMethod` and
    `clientUserId` needed; `returnUrl` up to 470 characters, a longer one is
    cut; `viewing_complete`.
  - developers.docusign.com
    `/docs/esign-rest-api/esign101/error-codes/troubleshooting-common-errors/`:
    `RECIPIENT_NOT_IN_SEQUENCE` for a view before the recipient's turn,
    `UNKNOWN_ENVELOPE_RECIPIENT` when name, address or `clientUserId` differ,
    `ACCOUNT_NOT_AUTHORIZED_FOR_ENVELOPE` for, among other causes, a recipient
    without a `clientUserId`, and `ENVELOPE_INVALID_STATUS`. No statuses.
  - `/docs/esign-rest-api/reference/envelopes/envelopeviews/createrecipient/`,
    `…/esign101/concepts/embedding/embedded-signing/` and
    `…/how-to/request-signature-focused-view/`: `frameAncestors` and
    `messageOrigins` are origins, without a path or a slash at the end.
  - docusign.com
    `/blog/developers/deep-dive-the-embedded-signing-recipient-view`: `userId`
    with `clientUserId` instead of name and address.
- **Decision:**
  - **Who:** `userId` (the recipient's GUID), or `userName` and `email`. All
    that is given must agree exactly, `recipientId` and `clientUserId` too; an
    empty text counts as not given. If several recipients match, it is the one
    who can act now, else one who can read.
  - **Refusals**, all `400`, in this order: a draft is
    `ENVELOPE_INVALID_STATUS`; no match is `UNKNOWN_ENVELOPE_RECIPIENT`; a
    recipient without a `clientUserId` is
    `ACCOUNT_NOT_AUTHORIZED_FOR_ENVELOPE`; one whose turn has not come is
    `RECIPIENT_NOT_IN_SEQUENCE`. So is one who was never reached before the
    envelope ended, and a carbon copy while others still sign.
  - **Finished:** a recipient who has signed, or whose envelope is final, gets
    a read-only view, which ends with `viewing_complete`.
  - **Return events** (Plan 1.5 design §5.2, 2026-12-23). The server sets
    `event` in the return URL. A finish gives `signing_complete`, leaving
    for later gives `cancel` and declining gives `decline`. A lock gives
    `access_code_failed`, an idle session `session_timeout` and an expired
    or used view URL `ttl_expired`. A void during signing gives `exception`.
    A finish says only that this recipient finished (D-0156).
  - **`returnUrl`** is required: `https`, or `http` on loopback in dev mode,
    without a user name or password, spaces or backslashes. One of more than
    470 characters is refused, not cut.
  - **`frameAncestors`:** at most 20 origins of at most 300 characters, by the
    same rule for the scheme. Refused are wildcards, IPv6 addresses, names
    with other characters than letters, digits, `.` and `-` (`_` is no
    character of a host in a CSP), and names with an empty part, as `a..test`
    or one that ends with a dot, or a part of `-` alone. An international name
    is given in its `xn--` form. Without any origin, no page may frame the view.
  - **`authenticationMethod`** is required: any text that is not blank. It and
    the optional `authenticationInstant`, `assertionId` and `securityDomain` are
    at most 255 characters without control characters, and are kept in the audit
    trail as they were sent, spaces included. An empty optional one counts as
    not given, and the event doesn't name it.
  - A web address or text that breaks a rule is `INVALID_REQUEST_PARAMETER`.
  - **Accepted without effect, and logged** (D-0005): `pingUrl`,
    `pingFrequency`, `messageOrigins`, `displayFormat`, `xFrameOptions`,
    `xFrameOptionsAllowFromUrl` and `clientURLs`, whatever their values.
- **Rationale:** The codes are the documented ones. A cut address is a broken
  one, so refusing it shows the mistake where it was made. The origins become a
  security header, in which a loose rule would let a caller write other
  directives. How a copy, a repeated person and the limits are treated is an
  assumption: no public page says it.

## D-0152: Checking access codes

- **Basis:** signxline's own choice. Example — Access code (11).
- **Status:** Accepted by the maintainer (2026-12-25).
- **Sources:** Plan 1.5 design §5.4 (2026-12-23) records the case rule.
  D-0134 covers the input. The limits are local choices.
- **Decision:** Lowercase new codes before hashing. Check the entry as
  typed, then in lowercase if different. An older mixed-case code can
  still require its original spelling. Five consecutive failures lock the
  recipient for 15 minutes. A replacement code clears the lock.
  `limits.access_code_per_minute` defaults to 10 per client address.
- **Rationale:** Checking the original spelling preserves old codes.
  Counting attempts in the database before checking them keeps parallel
  requests on different servers under the same recipient limit.

## D-0153: Invitations and notices

- **Basis:** signxline's own choice. Example — Signing via email (2).
- **Status:** Accepted by the maintainer (2026-12-25).
- **Source:** Plan 1.5 design §7.4 (2026-12-23).
- **Decision:** Invite signers and certified deliveries without a
  `clientUserId` when their turn comes. During that turn, invite them
  again on a change of address, removal of `clientUserId` or a
  `PUT` of the envelope with `resend_envelope=true`. The recipient's
  `emailNotification` subject and body take precedence over the envelope's.
  On a decline, tell the sender and the other invited mail recipients.
  Only the sender gets the reason. On a void, tell invited mail recipients.
  Mail recipients on carbon copy get the completion link (D-0168).
- **Rationale:** Queue mail with the change so a rollback sends nothing.
  The worker drops stale invitations. Retries can deliver a message twice.

## D-0154: Changing a recipient who has acted

- **Basis:** signxline's own choice.
- **Status:** Accepted by the maintainer (2026-12-25).
- **Sources:** Recipient update reference in D-0006 (read 2026-12-20)
  and Plan 1.5 design §4.3 (2026-12-23).
- **Decision:** Report `RECIPIENT_UPDATE_FAILED` on the individual item
  for an attempted change or removal after opening, signing or declining.
- **Rationale:** The reference gives this error for a signer who signed.
  We extend it to protect what a recipient has already seen.

## D-0155: Session cookies in frames

- **Basis:** signxline's own choice.
- **Status:** Accepted by the maintainer (2026-12-25).
- **Source:** Plan 1.5 design §5.3 (2026-12-23).
- **Decision:** On HTTPS a view with a nonempty `frameAncestors` list gets
  `Secure; HttpOnly; SameSite=None; Partitioned`. Other sessions use
  `SameSite=Lax`, including plain HTTP in development. Each cookie's
  path covers only its session under `/signing/api/sessions/`.
  Only a session opened from a view with nonempty `frameAncestors` also
  gets its secret in the opening JSON response (`Cache-Control: no-store`).
  The page sends it as a bearer token, including when fetching images.
  The server checks the stored view and never falls back to the cookie
  when an Authorization header is present.
- **Rationale:** Playwright's WebKit on Linux drops the cross-site cookie
  when partitioned cookies are unavailable. The header lets the frame sign
  anyway. The page keeps the secret in `sessionStorage` by session ID for
  reloads and removes it when signing ends. With storage blocked it uses
  memory alone, so a reload then depends on the cookie.
- **Cost:** An injected script could read the framed session's secret.
  The page's content security policy guards against script injection.
  Other sessions keep the secret solely in an HttpOnly cookie.
  The view decides, so its page also gets the secret when it is opened
  outside a frame.
- **Not tested:** a real Safari. Per
  [Can I use](https://caniuse.com/mdn-http_headers_set-cookie_partitioned),
  Safari on iOS lacks partitioned cookies from 18.5 to 26.1.

## D-0156: Completion waits for the sealed PDF

- **Basis:** signxline's own choice. Example — Set tab values (10).
- **Status:** Accepted by the maintainer (2026-12-25).
- **Source:** Plan 1.5 design §4.4 (2026-12-23).
- **Decision:** After the last signer or certified delivery finishes,
  `all_acted()` is true. The envelope stays `delivered`. It cannot be
  voided or moved to the recycle bin then. Plan 1.6 calls `Finalize`
  after sealing. This completes the envelope and its carbon copies.
- **Rationale:** Clients and Connect must not see a completed envelope
  before the sealed document exists.

## D-0160: The working PDF

- **Basis:** signxline's own choice. Example — Embedded signing (1).
- **Status:** Implemented in Plan 1.6.
- **Context:** Annotations can cover later signatures.
- **Decision:** At send, refuse signed PDFs, ambiguous content and visible
  fields without usable appearances. Draw visible annotations and simplify
  borders. Keep safe links, remove active content, embedded files, default
  colour overrides and conformance claims. Use this working copy for anchors,
  page images and completion.
- **Rationale:** Signers see the pages that receive their values. Colours can
  differ from the upload.

## D-0161: Drawing values

- **Basis:** signxline's own choice. Example — Set tab values (10).
- **Status:** Implemented in Plan 1.6.
- **Context:** A later answer could hide an earlier one.
- **Decision:** Keep each value inside its area. Without a height use one line.
  Wrap where allowed, shrink to six points and refuse text that still fails or
  lacks a glyph. Save lines, fonts and the date at finish using the account
  format and zone. Draw the adopted image in proportion, list text and formatted
  numbers.
  A field that reaches past the end of its page moves back onto it, for the
  signer as in the file. Its position in the API stays as sent.
- **Rationale:** The printed answer must survive changes to fonts and account
  settings. A signature cut off at the
  edge, or a refusal of the whole envelope, would be worse than a field that
  moved a little.

## D-0162: The combined file

- **Basis:** signxline's own choice. Example — Download a document (8).
- **Status:** Implemented in Plan 1.6.
- **Context:** The public download option makes the certificate optional.
- **Decision:** Combine in document order. Append the certificate only for
  `certificate=true`. Reuse a single sealed document for the default. Keep page
  geometry, links, bookmarks and default layers. Drop alternative layer views,
  page labels, tags and output intents from the merge.
- **Rationale:** Each combination needs its own seal. Appending pages afterwards
  would change the signed bytes.

## D-0163: The PDF seal

- **Basis:** signxline's own choice. Example — Embedded signing (1).
- **Status:** Implemented in Plan 1.6.
- **Context:** The server holds the signing key.
- **Decision:** Seal each output once with detached SHA-256 PAdES B-B. Require
  B-T when a timestamp authority is configured. Compare two workers’ signature
  offsets and check the byte ranges and empty space before signing. Double
  insufficient space up to 128 KiB.
  Before accepting a send, try completion with the longest values and
  compare the drawn pages. Document checks can run together. Report the
  first refusal in document order and use that same order for hashes in
  the certificate and pages in the combined files.
- **Rationale:** The seal attests to server output. It cannot identify a human
  signer or withstand compromise of both workers.

## D-0164: Trust and revocation

- **Basis:** signxline's own choice. Example — Embedded signing (1).
- **Status:** Implemented in Plan 1.6.
- **Context:** A validator needs current revocation evidence even for a new
  account.
- **Decision:** Use an instance authority and per-account P-256 keys by default.
  Allow an operator identity for all accounts. Replace the list on issuance,
  revocation and weekly. Under the authority lock keep its time at least the
  latest applicable certificate start and previous list time. Allow revocation
  during clock errors. After correcting the clock use `keys reset-crl` to
  discard the old time and retain revocations.
- **Rationale:** DSS can reject an earlier list and pyHanko a future one. Start
  certificates an hour early and normally date lists five minutes back.

## D-0165: The audit hash

- **Basis:** signxline's own choice. Example — Download a document (8).
- **Status:** Implemented in Plan 1.6.
- **Context:** A file cannot contain its own final digest.
- **Decision:** Project `completed` and put its audit hash in the PDFs. Check
  the version, key and audit head before committing that event followed by
  `files_sealed` with the output hashes. Discard stale work.
- **Rationale:** The certificate covers events through completion. Subsequent
  downloads extend the trail.

## D-0166: The certificate of completion

- **Basis:** signxline's own choice. Example — Download a document (8).
- **Status:** Implemented in Plan 1.6.
- **Context:** We control the certificate layout and cannot guarantee
  conformance of uploaded pages.
- **Decision:** Use an original tagged English certificate with UTC times,
  document hashes, omitted attachments, recipient evidence and audit hash.
  Use US Letter when every page of every document measures 612 by 792
  points in either orientation, allowing one point per side. Otherwise use
  A4. Distinguish delivery and signing IP addresses and mark wrapped lines
  as continued. Show the recorded disclosure acceptance time, language,
  IP address and text SHA-256 separately. Omit missing fields. For
  embedded signing report the last `view_created` statement recorded at or
  before that signer finished. Require
  PDF/A-2b for the sealed certificate alone. Record other verdicts without
  claiming conformance.
- **Rationale:** The recipient record cannot distinguish which of several views
  was used. Wording awaits maintainer review.

## D-0167: Document downloads

- **Basis:** signxline's own choice. Example — Download a document (8).
- **Status:** Implemented in Plan 1.6.
- **Context:** Callers may request files before completion or after void or
  decline.
- **Decision:** Return originals by number and unsealed collections until
  completed. Then serve stored sealed PDFs and audit downloads. Archive contains
  documents and certificate with unique safe names, without a JSON summary.
  List the completed certificate as `summary`. Refuse portfolio and encryption.
- **Rationale:** A preview cannot attest to completion. The ZIP holds the same
  PDFs available separately.

## D-0168: Access after signing

- **Basis:** signxline's own choice.
- **Status:** Implemented in Plan 1.6.
- **Context:** Mail scanners may follow links.
- **Decision:** Mail the sender and non-embedded recipients links without
  attachments. Require a tap for a 20-minute download session and recheck access
  codes before revealing details. Links last 90 days and end on address change.
  Email signers can also get their own copy at finish, marked in progress while
  unsigned.
- **Rationale:** The app handles embedded delivery. Opening a mail link alone
  grants no file access.

## D-0170: Connect events are effects of the state machine

- **Basis:** signxline's own choice.
- **Status:** Accepted by the maintainer (2026-12-25).
- **Context:** Webhook events must match what happened to the envelope, including
  delivery and completion.
- **Sources:** Sub-project 1 design §3.3 and §11; developers.docusign.com `/platform/webhooks/connect/`,
  "JSON SIM event model", read 2026-12-22.
- **Decision:** The core state machine says which events a change causes. They
  are stored in the transaction of the change, so an event exists if and only
  if its change does. The events are `envelope-sent`, `-delivered`,
  `-completed`, `-declined`, `-voided`, and `recipient-sent`, `-delivered`,
  `-completed`, `-declined`, `-authenticationfailed`. Other names are accepted
  in a list and never fire. Upper and lower case don't matter. Of one change,
  recipients' events come before the envelope's, as the public page "Webhook
  event triggers" says of `recipient-sent` and `envelope-sent`.
- **Rationale:** One place decides, and later plans need no webhook code.

## D-0171: Connect fields that are read, refused or ignored

- **Basis:** signxline's own choice.
- **Status:** Accepted by the maintainer (2026-12-25). Amends D-0005 for `eventNotification`.
- **Context:** A configuration has many fields for formats and protections
  signxline does not have. The reference page for the update does not say what
  happens to a field that is left out.
- **Sources:** The published spec, `connectCustomConfiguration` and
  `eventNotification`; developers.docusign.com
  `/docs/esign-rest-api/reference/connect/connectconfigurations/`; the JSON SIM
  page (20 configurations per account); all read 2026-12-22. "Managing HMAC for
  multiple accounts" (`integratorManaged`), read 2026-12-23.
- **Decision:**
  - **Only JSON SIM is sent.** SOAP, XML, `envelopeEvents`, `recipientEvents`,
    another `deliveryMode` and a missing `eventData.version` (documented as
    XML) are `NOT_IMPLEMENTED_IN_THIS_RELEASE`, naming the field.
  - **Refused the same way when they ask for something:** `password`,
    `pausePublish`, `groupIds`, mutual TLS, X.509 signing, OAuth, the SOAP
    certificate header, `integratorManaged` (signing with the keys of another
    account), and the `configurationType`s `customrecipient`, `salesforce` and
    `eOriginal`.
  - **Accepted without effect:** `enableLog` and `loggingEnabled`,
    `includeDocumentFields`, `includeTimeZoneInformation` and
    `includeTimeZone`, `includeSenderAccountasCustomField` and
    `includeSenderAccountAsCustomField`, `soapNamespace` and `soapNameSpace`,
    `userName`, `disabledBy`, `senderOverride`, `senderSelectableItems`, and
    the fields of Salesforce and of external folders.
  - **`includeData`** sends `recipients`, `documents` and `custom_fields`;
    `tabs` adds recipients with signers' tabs (D-0145). Any other
    entry, as `attachments`, `folders`, `payment_tabs` or `powerform`, is
    stored and answered but adds nothing.
  - `userIds` are not checked against the account's members.
  - `/connect/failures`, `/connect/logs` and `/connect/oauth` belong to
    operations signxline doesn't have: `404`.
  - **`eventNotification`** follows the same rules in a create. A legacy one,
    which D-0005 ignored, now fails the create.
  - **`PUT /connect` changes only the fields it is given.** A list that is
    given replaces the stored one, and `eventData` is replaced whole. This is
    signxline's choice, not confirmed behaviour.
  - An account has at most 20 configurations; one more is
    `INVALID_REQUEST_PARAMETER`. A `connectId` is never used again.
  - Events waiting for a configuration are dropped when it is deleted or turned
    off, or when its users change, also if it is changed back before their
    next attempt. The log says so for each. After a change of the URL alone
    they go to the new one, at once (D-0176). An attempt that is already under
    way is not stopped.
  - A name may have 500 bytes, a URL 4096 and an entry of `events` or
    `includeData` 100, and those two lists and `userIds` 1000 entries. More is
    `INVALID_REQUEST_PARAMETER`. The 4096 bytes are the published spec's; the
    other limits are signxline's.
- **Rationale:** Nobody should believe that a webhook is protected or paused
  when it is not. Replacing everything would turn a webhook off, and drop its
  waiting events, on a mere rename.

## D-0172: The certificate of completion in a message

- **Basis:** signxline's own choice.
- **Status:** Accepted by the maintainer (2026-12-25).
- **Context:** `includeCertificateOfCompletion` asks for a document that Plan
  1.6 builds.
- **Sources:** The published spec; sub-project 1 design §11.
- **Decision:** When requested, include `certificate.pdf` in
  `envelopeDocuments` if the event summary has status `completed`,
  even if no other documents were requested. D-0175 limits still apply.
- **Rationale:** The certificate belongs to the completed envelope.
  Retrying an earlier event must not add it.

## D-0173: HMAC keys

- **Basis:** signxline's own choice. The maintainer decided the response shape
  without a public page settling it.
- **Status:** Accepted by the maintainer (2026-12-25). The maintainer chose the response bodies on 2026-12-23.
- **Context:** The public pages give no response body for `/connect/secret`.
- **Sources:** developers.docusign.com `/platform/webhooks/connect/`, "Using HMAC
  Security" and "How to validate an HMAC signature"; developers.docusign.com
  `/docs/esign-rest-api/reference/connect/connectconfigurations/`, the pages
  `createConnectSecret`, `getConnectSecret` and `deleteConnectSecret`; read
  2026-12-22; sub-project 1 design §11. The published Admin API spec
  (`admin.rest.swagger-v2.1.json`, same repository and commit as the
  eSignature one), `OrganizationConnectHmacSecretsResponse`; read 2026-12-24.
- **Decision:**
  - The signature is base64(HMAC-SHA256(key, body)) in
    `X-DocuSign-Signature-1` and `-2`. The key is the secret's text in UTF-8.
  - An account has at most 2 keys, where the public page allows 100.
  - `GET` answers `{"secrets": ["<start>", …]}`, oldest first, each secret with
    its first four characters. `POST` answers the same object with the new
    secret alone, whole, and no other answer shows it. The shape is that of the
    Admin API's operations of the same name for an organization. That the
    eSignature operations share it is an inference, and that `POST` answers
    only the new secret, and whole, is signxline's choice.
  - `keyId` is the key's place in the list, from 1, oldest first. After a
    delete the next key takes its place, so a repeated delete removes that one.
  - `includeHMAC` without a key sends nothing: the attempt fails, with a
    warning in the log, and is tried again as D-0176 says. So a key that is
    added in time still gets the message delivered, unless the receiver gets
    only one try (D-0178; maintainer, 2026-12-25;
    v0.1.0-rc.2 sent it unsigned). A key that cannot be read fails the
    attempt too.
  - Any sender can ask for signatures in an `eventNotification`, as the field
    is documented, so a valid signature proves that signxline made a message
    for this account, not for this receiver. A receiver should also check
    `configurationId`, which those messages lack.
- **Rationale:** Two keys are enough to change one without a gap.

## D-0174: `configurationId` of an envelope's own webhook

- **Basis:** signxline's own choice.
- **Status:** Accepted by the maintainer (2026-12-25).
- **Context:** Messages name their configuration, and an `eventNotification`
  has none.
- **Sources:** The JSON SIM page, read 2026-12-22.
- **Decision:** `configurationId` is left out of those messages.
- **Rationale:** An invented ID could be taken for a real configuration.

## D-0175: Messages that are too large

- **Basis:** signxline's own choice.
- **Status:** Accepted by the maintainer (2026-12-25).
- **Context:** Documents can make a message larger than a receiver takes.
- **Sources:** Sub-project 1 design §11. The public pages read do not cover it,
  but for `emailBlurb`: developers.docusign.com
  `/docs/esign-rest-api/reference/envelopes/envelopes/create`, read 2026-12-24.
- **Decision:** Over `connect.max_payload_bytes` (25 MiB; at least 64 KiB) the documents' bytes
  are left out and `data.documentsOmitted` is true. If the message is still
  too large, `envelopeSummary` is left out as well and
  `data.summaryOmitted` is true. A message describes its event. If its
  receiver began to ask for the documents or the summary only later, the same
  flags say that they are missing. Recipients and custom fields asked for later
  are missing without a flag.
  A summary of more than 2 MiB, without the documents' bytes, is not stored,
  since every attempt at every message reads it; those messages have
  `data.summaryOmitted` too. An `emailBlurb` may have 10,000 characters, as the
  reference says; more is `INVALID_REQUEST_PARAMETER`, also for a draft.
- **Rationale:** The receiver still learns of the event and can fetch the
  documents.

## D-0176: Order, retries and time limits of messages

- **Basis:** signxline's own choice. The maintainer decided the retry window
  without a public page settling it.
- **Status:** Accepted by the maintainer (2026-12-25).
- **Context:** Receivers fail, and later events must not overtake earlier ones.
- **Sources:** developers.docusign.com `/platform/webhooks/connect/`, read 2026-12-22;
  sub-project 1 design §11.
- **Decision:** The events of one envelope to one receiver go out one at a
  time, in order. A failed message is tried up to 33 times over about 23.4
  hours, then given up, and the next one goes. An event more than three days
  old is given up at its next failure, so a receiver that is gone doesn't get
  a day of attempts for each event in turn. When the URL of a configuration
  changes, its waiting messages are tried at once, so that a corrected URL
  takes effect without a wait of up to an hour. That try counts like any
  other. Only a 2xx answer counts;
  redirects are not followed. An attempt has 30 s
  (`connect.timeout_secs`), where the documentation gives 100 s, and as long
  before it to read the documents from storage. A message can
  arrive more than once. A receiver whose address is not allowed fails at once.
  At most half of `connect.workers`, rounded up, work for one receiver at once, where the
  envelopes' own webhooks of an account count as one receiver, and free
  workers go first to the receiver with the fewest at work.
- **Rationale:** One dead receiver delays only its own envelope's events, and
  several together delay the others by a few attempts at most.
- **Difference:** The page's "Retry mechanism" (read 2026-12-23) tries again
  after 5, 10, 20 and 40 minutes, one and two hours and a day, then daily for
  15 days. signxline tries more often at first and stops after a day, as
  design §11 says, so a receiver that is down for longer loses events that
  DocuSign would still send. The maintainer kept the 24 hours on 2026-12-23;
  matching the 15 days is a follow-up.

## D-0177: Conversion to PDF

- **Basis:** signxline's own choice. Example — Signing via email (2).
- **Status:** Accepted by the maintainer (2026-12-25).
- **Context:** The API takes many file formats, and signing needs a PDF.
- **Sources:** Sub-project 1 design §2.3 and §7; Gotenberg's public
  documentation, read 2026-12-22.
- **Decision:**
  - A Gotenberg sidecar converts `html`, `htm`, `docx`, `doc`, `xlsx`, `xls`,
    `pptx`, `odt`, `rtf`, `txt`, `png`, `jpg` and `jpeg`. Without one they are
    `UNSUPPORTED_FILE_TYPE`.
  - A `docx`, `xlsx`, `pptx`, `odt`, `png`, `jpg` or `jpeg` that doesn't begin
    as its format does is `UNABLE_TO_LOAD_DOCUMENT` when it is received. The
    converter would print it as text.
  - A new content of a draft's document is read by the `fileExtension` or
    `name` that comes with it, and as a PDF without either; the stored name
    plays no part.
  - HTML that loads a picture, style sheet or script data from elsewhere can't
    be converted. A link to click on is no hindrance, and a frame of another
    site stays empty.
  - A document is converted when its envelope is sent. The original is kept,
    and a draft serves the original. A document that cannot be converted is
    `UNABLE_TO_LOAD_DOCUMENT` with its ID, and nothing is sent.
  - A send has `api.send_budget_secs` plus 20 s for each document to convert,
    at most 120 s, also when it has to start over.
  - The PDFs of an envelope, converted ones included, keep to
    `api.envelope_max_bytes` together. The document that goes over is
    `UNABLE_TO_LOAD_DOCUMENT`.
  - Images become a page without text; nothing is read from them.
  - Form fields of Office files stay form fields.
  - The sidecar must run without outbound network, which signxline cannot check.
- **Rationale:** The server never opens an untrusted Office file or image
  itself. Text read from images costs much and can be wrong, which matters in
  an agreement.

## D-0178: `requiresAcknowledgement`

- **Basis:** signxline's own choice.
- **Status:** Accepted by the maintainer (2026-12-25).
- **Context:** The field decides whether a failed message is tried again.
- **Sources:** The published spec, `connectCustomConfiguration`; the JSON SIM
  page, read 2026-12-22.
- **Decision:** `false` means one attempt. `true`, or no value, means the
  retries of D-0176. A failing message holds back only the later events of its
  own envelope to that receiver.
- **Rationale:** Losing events silently is the worse default.

## D-0157: Defaults for fields on the signing page

- **Basis:** signxline's own choice. Example — Set tab values (10).

2026-12-25. The pinned MIT eSignature REST 2.1 schema used by
`make api` gives no default for the flags below. These are signxline's
choices when a sender omits a flag.
A silent sender has not asked for a mandatory answer or a lock. Inferring
either could prevent signing or prevent a correction. Preserve every explicit
flag, including a lock or requirement on any member of a radio group.
Signatures and initials are the acts of signing, so omitting them needs an
explicit opt-out.

- Signatures and initials are required unless the sender marks them optional.
- Company, title, text, email, number, numerical, date, checkbox and list
  fields start unlocked and optional. Honour explicit locks and requirements.
  A prefilled value alone says nothing about whether it may be changed.
- A radio group starts unlocked and optional. Keep an unselected group
  distinct from a selection whose value is an empty string.
- Full, first and last names, the recipient email address, signing date and
  notes are read-only. The recipient has no answer to supply for them.

## D-0158: Tab status after a recipient acts

- **Basis:** signxline's own choice.
- **Date:** 2026-12-25
- **Source:** Published eSignature REST v2.1 specification pinned in
  api/README.md, definitions signHere, initialHere, text, checkbox and
  radio, property `status`.
  The schema specifies a string without enumerating values. The spellings
  below are local compatibility choices.
- **Decision:** Amend D-0005 and D-0145. A recipient's committed finish
  makes their placed tabs `signed`, including optional fields left empty.
  The recipient who declines has `declined` tabs. Saving drafts and adopting
  an image leave the tabs `active`. A radio group has no status of its own.
  The server derives this property and ignores a caller's value.
- When filling name tabs at finish, use the recipient's recorded name.
  The full name retains middle names. First and last use the first and last
  words because the parts cannot be inferred reliably. A one-word name has
  an empty last name.

## D-0180: Field names in a request match in any case

- **Basis:** Decided by the maintainer without a public page settling case or
  duplicates. Example — Node access code (11) and Java tab positions.
- **Status:** Decided by the maintainer on 2026-12-23; built in Plan 1.8.
  Amended by the maintainer on 2026-12-24: a repeated name with the same
  value is accepted. Both rest on these decisions: no public page read
  states how names are matched, or what a repeated one does.
- **Context:** Three Node examples write request fields with a capital
  (`Status`, `Signers`, `Name`, `DocumentId` and others), and the SDK sends
  them as written. signxline compares names exactly, so it finds no document
  ID and refuses the request. The Java SDK 6.4.0 writes some fields twice,
  under two spellings and with the same value, such as `"xposition":"75"`
  and `"xPosition":"75"`. Its model classes annotate a private field with the
  contract's name, and Jackson also takes a name from the getter. Tried with
  the SDK's own mapper, these are doubled: `xPosition` and `yPosition` in 44
  classes, `xFrameOptions` and `xFrameOptionsAllowFromUrl` of the two view
  requests, `uSigState` of envelopes and templates, `iBAN` and
  `eNoteConfigured`. When every repeated name was refused, no Java program
  could set a tab's position.
- **Sources:** `docusign/code-examples-node` commit `079c5eb2`, under
  `lib/eSignature/examples/`: `accessCodeAuthentication.js` lines 61 to 102,
  `smsAuthentication.js` 57 to 101, `kbaAuthentication.js` 61 to 102.
  developers.docusign.com, read 2026-12-23:
  `/docs/esign-rest-api/how-to/knowledge-based-authentication/` and
  `…/require-access-code-recipient/` show the same Node code, capitals
  included. Their raw JSON requests, and the API reference, write the names
  in camelCase. No page read, and no published OpenAPI file of any API
  (`docusign/OpenAPI-Specifications` commit `858a3ae5`), says whether case
  matters in a field name. A search of the support site and blog showed no
  page that does. For the repeats: `docusign/docusign-esign-java-client`
  commit `c4aee209` (tag `v6.4.0`), under
  `src/main/java/com/docusign/esign/`: `model/SignHere.java` lines 285 and
  2648, `model/EnvelopeDefinition.java` 299 and 2780,
  `model/RecipientViewRequest.java` 69 and 549, `client/JSON.java`. That an
  SDK sends this confirms nothing about how DocuSign treats it.
- **Decision:** A name that the contract knows matches in any case. It is
  done in one place, which both the parser and the probe of refused fields
  use. Names chosen by callers are left alone. A name that one object has
  more than once is kept once if all its values are exactly the same, and
  the request is refused if one differs. This too is done there, while the
  text is read. The same means the same type and content: `"75"` and `75`
  differ, and so do `1` and `1.0`. Strings are compared by their text, not
  by how it is escaped. Objects have the same names with the same values in
  any order, lists the same items in the same order, after this rule was
  applied inside them. In an object of the contract,
  names that differ in case only are the same name, also where the contract
  has no such field. In a map whose keys the caller chooses, and below a
  field the contract doesn't have, only exactly equal names are. This holds
  in fields that nobody reads too. The error is that of a body that is no
  valid JSON, and quotes no value. Two exceptions, decided by the maintainer
  on 2026-12-24:
  - Between two values, names that the contract doesn't know are compared as
    they are spelled. So a request is refused if two values differ only in
    the case of such a name, which is the safe side.
  - A name without a text (half of a surrogate pair, or no valid UTF-8) can
    stay repeated. Every reader refuses such a name, so only an object that
    nobody reads can have one.
- **Limits:** Set while this was built, not decided by the maintainer: a
  JSON body may be nested 1000 levels deep and hold 2,000,000 names and
  values, each object and each list counted twice. Both are counted while
  the text is read, and reading ends at the first one too many, with the
  same error as for a body that is no valid JSON. No page read and no
  published specification has a code for such a request. A document's base64
  is one value, so the limits don't touch it.
  - The levels: the parser goes 128 deep in what it reads, but skips any
    depth in fields that nobody reads. So a body of more than 1000 levels
    there was accepted before and is refused now.
  - The number: DocuSign's page on limits names 100 recipients, 3000 anchor
    tabs and 500 custom fields. With these, 1000 documents, and every plain
    field of the contract in each, a request needs under a quarter of it. It
    still passes if each tab also has all its metadata objects.
    (developers.docusign.com, `/docs/esign-rest-api/esign101/rules-and-limits/`,
    read 2026-12-24. It limits a request by its size, about 36 MB, and names
    no limit of values or levels.)
- **Tabs** (Plan 1.4b): their names match in the same way, in a create, with a
  recipient and in the calls for tabs alone, and so do the refused tab lists
  and fields (D-0145). As everywhere, this holds where the contract has the
  name. A few refused fields are looked for on every tab, also where the
  contract's type of tab doesn't have them; there they are found only as
  they are spelled in the contract, and are unknown fields otherwise.
- **Rationale:** The published how-to code only works if such names are
  taken. What comes out of that one place has each name once, but for the
  second exception, and every reader reads that: the probe of refused
  fields, the log of ignored ones and the parser. So a check and its use
  still can't see different values, and which of the equal ones is kept
  doesn't matter. For a body of `n` bytes, comparing looks at a fixed
  multiple of `n` bytes, and at up to `log n` times as many to sort names,
  however often names repeat, however long they are and however deep. Memory
  is a fixed multiple of `n`.

## D-0181: The envelope's status in a request matches in any case

- **Basis:** Decided by the maintainer without a public page settling all
  spellings. The public require-access-code-recipient how-to confirms `Sent`.
  Example — Node and C# access code (11).
- **Status:** Decided by the maintainer on 2026-12-23; built in Plan 1.8.
  Public pages show `Sent` in requests. Other spellings rest on the
  maintainer's decision.
- **Context:** Examples in all four languages send `"status": "Sent"`.
  signxline takes only `sent` and `created`.
- **Sources:**
  - `docusign/code-examples-node` commit `079c5eb2`,
    `lib/eSignature/examples/`: `accessCodeAuthentication.js:61`,
    `smsAuthentication.js:57`, `kbaAuthentication.js:61`,
    `idvAuthentication.js:110`, `phoneAuthentication.js:112`.
  - `docusign/code-examples-csharp` commit `523695c8`,
    `launcher-csharp/eSignature/Examples/`: `RecipientAuthAccessCode.cs:40`,
    `RecipientAuthKBA.cs:39`, `RecipientAuthIDV.cs:65`,
    `RecipientAuthPhone.cs:66`.
  - `docusign/code-examples-java` commit `e9aa39ed`,
    `src/main/java/com/docusign/controller/eSignature/services/IdvAuthenticationService.java:73`.
  - `docusign/code-examples-python` commit `1795aa63`,
    `app/eSignature/examples/eg032_pause_signature_workflow.py:29`.
  - developers.docusign.com, read 2026-12-23:
    `/docs/esign-rest-api/how-to/knowledge-based-authentication/` and
    `…/require-access-code-recipient/` send `"status": "Sent"` in their raw
    JSON requests.
    `/docs/esign-rest-api/reference/envelopes/envelopes/create/` lists the
    values as `created` and `sent`, and says nothing about case. So do the
    published OpenAPI files (commit `858a3ae5`).
- **Decision:** The envelope's `status` in a request is read in any case.
  Responses stay lowercase.
- **Rationale:** The published requests show that `Sent` is meant to work,
  and the two values can't be confused.

## D-0182: An unclosed quote in a multipart part's header

- **Basis:** Decided by the maintainer without a public page settling the
  broken header. Example — C# binary documents (3).
- **Status:** Decided by the maintainer on 2026-12-23; built in Plan 1.8.
  It rests on that decision: no public page read covers such a request.
- **Context:** One C# example never closes the quote around the file name:
  `file; filename="a.pdf;documentid=3`. signxline reads the rest of the line
  as the name and finds no document ID.
- **Sources:** `docusign/code-examples-csharp` commit `523695c8`,
  `launcher-csharp/eSignature/Examples/CreateEnvelopeWithMultipleDocumentTypes.cs:108`.
  developers.docusign.com, read 2026-12-23:
  `/docs/esign-rest-api/how-to/send-binary/` and
  `/docs/esign-rest-api/esign101/rules-and-limits/requests/` say how to send
  documents as parts; where they quote the file name, they close the quote.
  The reference page of Envelopes:create and the published OpenAPI files
  (commit `858a3ae5`) do not say how a broken header is read. The page of
  EnvelopeDocuments:get shows an unbalanced quote around the `documentid`
  of a response header, which is not this case. A search of the support site
  and blog showed no page on it.
- **Decision:** Only if a header's last quote is never closed, a final
  `;documentid=` with nothing but digits after it counts as the document ID,
  and not as part of the name. The unclosed quote is not part of the name
  either, with or without such an ID. In a correct header a semicolon inside
  quotes stays part of the name.
- **Rationale:** It takes the one broken form that is known and changes
  nothing for a correct header.

## D-0183: Names of the system folders

- **Basis:** Confirmed by the public Folders:list reference response. Example
  — Delete and restore (13).
- **Status:** Built in Plan 1.8. Rests on the reference page. On 2026-12-23
  the maintainer accepted new display names, with `Recycle Bin` for the bin.
  The page contradicts that one name, so `Deleted Items` was chosen under the
  maintainer's standing instruction to follow what DocuSign publishes. The
  maintainer has been told, but has not confirmed this name.
- **Context:** The examples look up a folder by its name. signxline's system
  folders have their IDs as names (D-0136). The proposal was `Draft`,
  `Inbox`, `Sent Items` and `Recycle Bin`, with the IDs unchanged.
- **Sources:**
  - `docusign/code-examples-csharp` commit `523695c8`,
    `launcher-csharp/eSignature/Controllers/DeleteRestoreEnvelope.cs:21`
    (`Sent Items`) and `…/Examples/DeleteRestoreEnvelope.cs:143` (exact
    comparison).
  - `docusign/code-examples-java` commit `e9aa39ed`, under
    `src/main/java/com/docusign/controller/eSignature/`:
    `examples/EG045ControllerDeleteRestoreEnvelope.java:30` (`Sent items`)
    and `services/DeleteRestoreEnvelopeService.java:91` (exact comparison).
  - `docusign/code-examples-node` commit `079c5eb2`,
    `lib/eSignature/getData.js:17`, and `docusign/code-examples-python`
    commit `1795aa63`, `app/eSignature/utils.py:3`, compare in any case.
  - developers.docusign.com, read 2026-12-23:
    `/docs/esign-rest-api/reference/folders/folders/list/`: the example
    responses name the system folders `Draft`, `Inbox`, `Sent Items` and,
    for the type `recyclebin`, **`Deleted Items`**. The same text is in
    `esignature.rest.swagger-v2.1.json` (commit `858a3ae5`, line 12048).
    `/docs/esign-rest-api/how-to/delete-restore-envelope/` calls the default
    folders Inbox, Sent Items and Recycle Bin in its prose.
  - The public blog post
    https://www.docusign.com/blog/developers/common-api-tasks-delete-and-undelete-envelope,
    read 2026-12-23, calls the folder "Recycle Bin" in its text, but its
    code finds it by the `name` `Deleted Items`.
- **Finding:** `Draft`, `Inbox` and `Sent Items` are confirmed as `name`
  values by the reference page. For the recycle bin the page shows the
  `name` `Deleted Items`; "Recycle Bin" is what the prose calls the folder.
- **Decision:** The `name`s are `Draft`, `Inbox`, `Sent Items` and
  `Deleted Items`. The `folderId`s and `type`s stay `draft`, `inbox`,
  `sentitems` and `recyclebin`.
- **Rationale:** These are the names in the reference page's responses, and a
  program that looks a folder up by name finds it. None of the examples looks
  for the bin by name; they use `recyclebin`. Java's default, `Sent items`,
  differs in case from the page and still needs the name given.

## D-0184: Who runs an example and what counts as a pass

- **Basis:** signxline's own choice. All 39 scenarios.
- **Status:** Accepted by the maintainer (2026-12-25).
- **Context:** A test that stops at an envelope ID cannot tell whether
  someone can sign or retrieve the promised file.
- **Sources:** Plan 1.8 design §4 and the harness in `tests/conformance`,
  in particular `pins.toml` and `lib/{results,scenarios,sealed}.mjs`.
- **Decision:** In Node, Python, Java and C#, our driver calls each of
  the 39 examples and checks the result against a separate API read.
  For 1, 2 and 10 the upstream suite must also pass exactly the pinned
  tests. For 1, 2, 10 and 11 the driver has a browser sign at both B-T
  and B-B, waits for completion and checks the seals with pyHanko and
  DSS. The harness records veraPDF separately. Other drivers run once.
  Examples 4 and 5 need 1, 6 to 8 need 2, and 9 and 12 need 10. If the
  source fails, its dependants count as `not run`. 16 needs 15. An
  example that can't work at the pinned commit counts as `faulty example`.
  `results.mjs` names each with its reason, the run has to see that very
  fault, and the corrected request has to work.
- For 37 (example 20), look up Phone Authentication by name. Open the mail
  link and ask for a text on the signing page. The envelope stays hidden
  until the right code follows a rejected one. Sign and check completion,
  `identityVerificationResult` (`Pass`), the masked number in the trail
  and the proof on the certificate.
- For 38 and 39 (examples 37 and 46), choose SMS on the form. Sign through
  the text link. Both people get the completed documents by text. In 38
  neither gets mail. In 39 each message also comes by mail with a separate
  link. Count each message once per channel and check the recipients.
  All three scenarios read the files of the log driver.
- **Rationale:** Each of the 156 cells needs the pinned source and a
  passing report with exactly one of each required run, each with its
  own log and a nonnegative elapsed time. A missing check cannot earn
  a pass. Elapsed time is evidence only.

## D-0185: The Docker image

- **Basis:** signxline's own choice. Example — All four drivers.
- **Status:** Accepted by the maintainer (2026-12-25).
- **Sources:** Plan 1.8 design §7.1 and the final stage and embedded
  configuration in `Dockerfile`.
- **Context:** The conformance harness and the release use one image (Plan 1.8
  spec §7.1). People start it from a published example, so its defaults decide
  how safely it runs.
- **Decision:**
  - Base: Debian 13 (`trixie-slim`), pinned by digest like the image that
    compiles. For `linux/amd64` and `linux/arm64`; both are compiled on the
    machine's own platform, not emulated. Two builds of one commit are not
    the same bit for bit: the compiler's packages and the CA certificates in the
    image come from Debian's live mirror, and nothing pins them to a day. So a
    release publishes the very image that was tested, and builds none after that.
  - Published as `ghcr.io/occupysaas/signxline` from the branch `release` (the
    maintainer, 2026-12-25; Plan 1.8 spec §7.2), with the tag `<version>`.
    `latest` and `<major>.<minor>` are never a pre-release, and never go back.
  - User and group 10001, without a name. The default command is `serve`.
    The root can be read-only and all capabilities
    dropped. `/data` is the only place it writes to.
  - The configuration is `/etc/signxline/config.yaml`. The one inside sets
    `server.listen` to `0.0.0.0:8443`, and SQLite and documents in `/data`.
    Extra Noto fonts come from `/usr/share/fonts/signxline`.
    The mode stays `prod`. Without a master key and a certificate it refuses to
    start: there is no default key, password, account or certificate.
  - The health check is `signxline healthcheck`, which asks `/readyz` on the
    address of the configuration. It doesn't check the certificate, which is
    for the public name; it asks its own machine and sends nothing.
  - `store.password_file` takes the database password from a file, so that the
    example needs none in a configuration file or environment variable.
- **Rationale:** The image has no `curl`, and a fixed address in the health
  check would be wrong for whoever changes `server.listen` or runs in dev
  mode.

## D-0210: A template is an envelope of another kind

- **Basis:** signxline's own choice. The contract gives templates the same
  bodies and answers as drafts (`envelopeDefinition`, `templateRecipients`,
  `templateTabs`, `envelopeDocument`) but says nothing of how they are kept.
- **Status:** Built in Plan 2.1. Agreed by the maintainer on #11
  (2026-12-27), with the three conditions below.
- **Decision:** A template is a row of `envelope` with `kind = 'template'`. Its
  documents, recipients, tabs and custom fields are rows of the same tables,
  written through the same write path as a draft's, with the same checks,
  errors and audit chain. A table `template` holds its name, description, who
  changed it last and when, and when it was last used. The kind is a required
  argument of every visibility check of the store, so an envelope operation
  given a template's ID finds nothing, and the reverse. Every query that reads
  `envelope` without that check (signing, completion, Connect, the workflow,
  notice and bulk jobs, lists and purging) names the kind it means. The core
  refuses every action on a template but adding, changing and removing
  recipients and moving it to and from the recycle bin, and a `CHECK` on both
  databases keeps a template's status at `created`.
- **Rationale:** The rules of a draft are most of the work and are right
  already; a second set of tables would drift from them. What later plans build
  for drafts comes to templates with a route.
- **Sources:** Plan 2.1 design §2.1, §7 and §11; the pinned
  `esignature.rest.swagger-v2.1.json`.

## D-0211: The template operations, and the list of templates

- **Basis:** The contract names the operations. The list's defaults and its
  search are signxline's own choice; 2,000 is the reference's default limit.
- **Status:** Built in Plan 2.1.
- **Decision:** 25 operations on templates: create, list, read and change a
  template, and its documents, recipients, tabs of a recipient, tabs of a
  document, custom fields and page images. Each does what its twin does on a
  draft, with the same body, answer and errors, unless the design says
  otherwise. `Templates_GetTemplates` reads `search_text` (at most 48
  characters; ASCII letters in any case, other letters as written, `%` and `_`
  literal), `count` (2,000 when absent and at most), `start_position` (from
  0), `order` (`asc`, `desc`), `order_by` (`name`, `modified`, `used`),
  `folder_types` (`recyclebin`, also spelt `recylebin` as in the reference;
  other values ignored) and `include` (`recipients`, `documents`,
  `custom_fields`). It is by name, byte by byte, ascending by default, then by
  ID; a template never used comes last whichever way `used` runs. Other
  filters are ignored. A value it can't read is `INVALID_REQUEST_PARAMETER`.
  `Templates_GetTemplate` always answers recipients and custom fields;
  `include=documents` and `include=tabs` add the rest. `owner` carries the
  `userId` only, and `pageCount` is left out. Sharing, locks, notification,
  workflow, HTML definitions, favourites and automatic matching have no route.
- **Rationale:** A twin that behaves as on a draft needs no rules of its own.
  Searching only ASCII letters in any case gives the same result on SQLite and
  PostgreSQL.
- **Sources:** Plan 2.1 design §3 and §4; the Templates reference
  (`/docs/esign-rest-api/reference/templates/templates/`), read 2026-12-26.

## D-0212: Deleting a template is a move to the recycle bin

- **Basis:** The Templates reference speaks of deleted templates and a bin they
  stay in, and says that a saved template can be purged with the update method,
  without explaining how. No operation of the contract deletes a template. The
  rest is signxline's own choice.
- **Status:** Built in Plan 2.1. Agreed by the maintainer on #11
  (2026-12-27), with the refusal of `purgeState`.
- **Decision:** `PUT /folders/recyclebin` with a template's ID in
  `envelopeIds` deletes it, and a move to `inbox` or `sentitems` brings it
  back. One call may name envelopes and templates. In the bin a template
  follows a draft's rules (D-0004): it can't be changed or used, only
  `folder_types=recyclebin` lists it, and it is purged after
  `api.draft_retention_days`. An ID that is neither an envelope nor a template
  the caller may see is `ENVELOPE_DOES_NOT_EXIST`, as the body names envelopes.
  `GET /folders/{folderId}` lists envelopes only. `purgeState` on
  `Templates_PutTemplate` is refused by name with
  `NOT_IMPLEMENTED_IN_THIS_RELEASE`, so that nobody believes a template was
  purged.
- **Rationale:** The folder move already does what a delete of a draft needs.
- **Sources:** Plan 2.1 design §4; the Templates reference, read 2026-12-26.

## D-0213: Roles when an envelope is made from a template

- **Basis:** The troubleshooting page: a role without a name and an address
  "will be dropped if it is not set as required", and a role whose name doesn't
  fit the template is `INVALID_USERNAME_FOR_RECIPIENT`. The rest is signxline's
  own choice.
- **Status:** Built in Plan 2.1. The documented part was agreed by the
  maintainer on #11 (2026-12-27).
- **Decision:** A role of `templateRoles` goes to the template recipient with
  the same `roleName`, byte for byte. A role the template doesn't have, or one
  named twice, is `INVALID_REQUEST_PARAMETER` with its path. Name and email
  come from the role where the template has none; where both differ, the
  request is refused with `INVALID_USERNAME_FOR_RECIPIENT` (an email compares
  without the case of its ASCII letters). A recipient left without a name and
  an email is left out with its tabs, unless the template marks it
  `templateRequired` (then `INVALID_USERNAME_FOR_RECIPIENT`); one with an email
  but no name is `INVALID_USERNAME_FOR_RECIPIENT`, one with a name but no email
  `INVALID_EMAIL_ADDRESS_FOR_RECIPIENT`. These errors name the template
  recipient's `recipientId`. The audit event of the create names the roles left
  out and the templates used. Within a template, each recipient needs a
  `roleName` that isn't blank and that no other recipient has, byte for byte.
  On an in-person signer the role's name and email are the host's. A template
  recipient's access code is stored hashed, so the envelope keeps its hash; a
  role's own `accessCode` replaces it. An access code format set for the
  account (D-0351) holds for a role's own `accessCode`; the
  template's stored code was checked when it was set and isn't checked again.
  `merge_roles_on_draft` is ignored.
- **Rationale:** What remains after the roles are filled passes the ordinary
  checks of a create, so a template can't bring in what a create refuses.
- **Sources:** Plan 2.1 design §5.1, §5.3 and §6.2;
  `/docs/esign-rest-api/esign101/error-codes/troubleshooting-common-errors/`,
  read 2026-12-26.

## D-0214: Tabs sent with a role

- **Basis:** The composite templates page and the how-to on setting template
  tab values: tabs are matched by label, type and document, case-sensitively,
  and a tab that matches none can be added. The rest is signxline's own
  choice.
- **Status:** Built in Plan 2.1. Agreed by the maintainer on #11
  (2026-12-27): the item without label and place is ignored and logged, and the
  published Node example works.
- **Decision:** A tab sent with a role changes every tab of that recipient in
  the same list with the same `tabLabel` (and on its `documentId`, if it names
  one); a radio group matches by `groupName` and its radios by `value`.
  `signHereTabs`, `initialHereTabs`, `companyTabs`, `envelopeIdTabs` and
  `fullNameTabs` match only a tab at the same page and position. An item that
  matches nothing and has a place (a position or an anchor) is added; one with
  a label but no place is `INVALID_REQUEST_PARAMETER` with its path; one with
  neither is left out and logged. A label with `*` is compared as written.
  A list tab's `value` without `listItems` selects the stored option with that
  value: the same spelling first, else the only one that differs in letter
  case. A value that fits no option or several is `INVALID_REQUEST_PARAMETER`,
  and an empty one selects none (Plan 2.6).
- **Rationale:** A mistyped label must not lose its value without a word. The
  Node example sends a tab whose label and place its SDK drops, and it must
  still work.
- **Sources:** Plan 2.1 design §5.2 and §5.3;
  `/docs/esign-rest-api/esign101/concepts/templates/composite/` and
  `/docs/esign-rest-api/how-to/set-template-tab-values/`, read 2026-12-26; the
  example programs at the commits of `tests/conformance/pins.toml`.

## D-0215: Composite templates

- **Basis:** The composite templates page: templates are applied by
  `sequence`, later ones change earlier ones, an item's `document` replaces a
  server template's, IDs of documents and recipients change, and equal
  recipients become one. The order of equal sequences, the conflicts and which
  subject wins are signxline's own choice.
- **Status:** Built in Plan 2.1.
- **Decision:** Each item is put together on its own, by `sequence` (a whole
  number from 1, as a number or digits; a server template first when two are
  equal, then the order sent). An item's `document` is its only document and
  takes the place of a server template's, which may then have one document at
  most. A later template's recipient with a known `roleName` changes it; a
  role in another recipient list is `INVALID_REQUEST_PARAMETER`. Then documents
  are numbered from 1 in item order and recipients from 1 in the order they
  first appear, within an item signers first, then carbon copies, certified
  deliveries and in-person signers (Plan 2.6). Recipients of one type with the same name, email and routing
  order (1 when absent) become one. In-person signers must also agree on
  `signerName` and `signerEmail`. Two different values of `clientUserId`,
  `accessCode`, `note` or `emailNotification` are `INVALID_REQUEST_PARAMETER`.
  A non-empty subject or blurb at the top wins, else the last one applied.
  `customFields` at the top are ignored and logged. `documents`, `recipients`,
  `templateId` or `templateRoles` beside `compositeTemplates` are
  `INVALID_REQUEST_PARAMETER`. In a multipart request a part names its document
  with `documentId` and, beside it in its `Content-Disposition`,
  `compositeTemplateId`; without it the `documentId` must fit exactly one
  document of the request. At most 1,000 items. Documents, recipients and
  tabs count against the create limits as they are applied, before joining.
  Document IDs must be unique within an item. Stored tabs follow a replacement
  document before later overlays. Stored custom fields get fresh IDs.
  A document's `assignTabsToRecipientId` follows its recipient through role
  changes and joining. An unknown or ambiguous ID is `INVALID_REQUEST_PARAMETER`
  at that field. With or without composites, an omitted role loses its assignment unless `transformPdfFields`
  is true and another signer remains. Then the request is refused because
  preparation would give the fields to signer 1 or the first signer by routing
  order and ID. A joined recipient's `excludedDocuments` are united after
  renumbering. Different items own disjoint documents, so each hides only
  what it asked for. Within an item the sets must agree, including an absent
  list as empty, or the request is `INVALID_REQUEST_PARAMETER`.
- **Rationale:** Each rule follows the documented one; the conflicts are
  refused rather than settled silently, since either value would change what a
  signer gets.
- **Sources:** Plan 2.1 design §6, §6.1 and §6.2;
  `/docs/esign-rest-api/esign101/concepts/templates/composite/`, read
  2026-12-26.

## D-0216: Template fields that are refused or ignored

- **Basis:** signxline's own choice, by the rules of D-0005.
- **Status:** Built in Plan 2.1.
- **Decision:** Refused by name with `NOT_IMPLEMENTED_IN_THIS_RELEASE`:
  `shared` true (until sharing is built), `workflow`, `notification`,
  `eventNotification` and `enforceSignerVisibility` true on a template, and on
  a template's change `purgeState`, `recipients`, `documents` and
  `customFields`, which change through their own operations. On a template's
  create and change, `allowRecipientRecursion` true, `passwordProtected` true
  and a `newPassword` that isn't blank; on its recipients (create and
  recipient operations) `templateLocked` and `defaultRecipient` true. A role
  of `templateRoles` and a recipient of an inline template get the checks of
  a create's recipient before the template is filled (so
  `recipientSignatureProviders` and `deliveryMethod` outside D-0342 are
  refused by name, as on a create, even on a role that is then left out), and
  `defaultRecipient` true is refused there too. An inline template's
  `envelope` gives only `emailSubject` and `emailBlurb`: it gets a create's
  checks, and `status`, `documents`, `recipients`, `customFields`,
  `notification`, `eventNotification`, `workflow`,
  `enforceSignerVisibility`, `allowReassign` and `envelopeIdStamping` with
  any value but `null` are refused by name there, since the create would read
  them at the top of the request and the template would drop them. Refused with
  `INVALID_REQUEST_PARAMETER`: a template `status` other than `created`, and
  `pdfMetaDataTemplateSequence` on a composite item. Ignored: the query
  parameter `merge_roles_on_draft`, and `templateLocked` and
  `templateRequired` on tabs, as before, and the template's own fields that
  change nothing an envelope made from it does: `autoMatch`, `folderId`,
  `folderIds`, `folderName`, `isDocGenTemplate`, `isAceGenTemplate`,
  `powerForms`, and those the server sets (`created`, `lastModified`,
  `lastModifiedBy`, `lastUsed`, `owner`, `pageCount`, `uri`,
  `favoritedByMe`, `autoMatchSpecifiedByUser`). The other fields of
  `envelopeTemplate` are read as on an envelope's create or change
  (D-0005). Labels with `*` aren't patterns. A
  create reads JSON or multipart only, so a zip of several templates isn't
  taken.
- **Rationale:** Ignoring any of the refused fields would change what the
  envelopes made from a template do, who signs them, or who may use the
  template. A role is checked before the template is filled because a role
  without a name and an email is left out, and its fields with it.
- **Sources:** Plan 2.1 design §4, §5.2, §6.1.

## D-0217: `TEMPLATE_DOES_NOT_EXIST`

- **Basis:** signxline's own code (D-0006): the public pages list none for a
  missing template.
- **Status:** Built in Plan 2.1.
- **Decision:** `TEMPLATE_DOES_NOT_EXIST`, `404`, "The template does not
  exist.", for a template that doesn't exist, that the caller may not see,
  that is in the recycle bin when it is used, or whose ID is an envelope's. A
  template ID that isn't a GUID gets the same. In a create the answer is the
  same and doesn't say which of the request's templates is missing.
- **Rationale:** One answer for missing and hidden templates says nothing about
  another account's templates.
- **Sources:** Plan 2.1 design §2.1 and §6.2.

## D-0218: A template isn't prepared

- **Basis:** signxline's own choice.
- **Status:** Built in Plan 2.1.
- **Decision:** A template's anchors aren't looked for and its form fields
  don't become tabs: the document an anchor is looked for in may only come
  with the request that uses it. Its tabs are checked as a draft's before its
  preparation, so a tab on a page its document lacks is found when an envelope
  is made. An envelope gets copies of the template's documents, as they were
  stored (a converted document as its PDF), and never depends on the template
  afterwards. The create reads all templates in one consistent snapshot.
  A later move or purge does not prevent use of a copy already read. If a
  blob row or object has disappeared, the create reads the request and all
  templates again, at most twice. A missing template or a blob still missing
  after both retries gives `TEMPLATE_DOES_NOT_EXIST`. A template gets no copies of the account's custom
  fields; an envelope made from it gets them in the ordinary create, and a
  template field with an account field's name gives it its value. A type of
  field the account turned off after a template got one stays on the
  template, and a create from it is refused with `ACCOUNT_LACKS_PERMISSIONS`,
  as any create that adds that type. A template's documents are read one by
  one: `combined`, `archive` and `certificate` are refused by name. Its page
  images are rendered when asked, as a draft's before preparation, and its
  documents answer no `pages`. A request may name 1,000 composite items and
  100 different stored templates.
- **Rationale:** Preparing a template would look for anchors in documents that
  are replaced when it is used. Locking a template for the length of a create
  would make every edit of a busy template wait, and a copy of the account's
  custom fields would keep that day's names and IDs in every later envelope.
- **Sources:** Plan 2.1 design §4, §6.2 and §7.

## D-0219: No native templates through the API yet

- **Basis:** signxline's own choice.
- **Status:** Plan 2.1.
- **Decision:** A template of the API holds documents, as an envelope does. A
  native `.sxl.json` template (Plan 2.2) is filled and rendered before it is
  uploaded. The contract has no field for the values of its variables; the
  nearest, `docGenFormFields`, belongs to document generation.
- **Rationale:** Taking native templates needs a design of its own.
- **Sources:** Plan 2.1 design §8; Plan 2.2 design.

## D-0220: Native templates have a layout of our own, not Typst

- **Basis:** signxline's own choice.
- **Status:** Built in Plan 2.2. Decided by the agent that built it, on
  2026-12-26, under the maintainer's instruction to go on without asking. It
  departs from the roadmap (§9 there calls Typst "a call open to change"), so the
  maintainer should look at it.
- **Context:** Typst 0.15.1 always embeds the citation styles and locales of
  `hayagriva` 0.10.1, which are under CC BY-SA 3.0. Share-alike isn't among the
  approved licences, and `cargo deny` doesn't see it.
- **Decision:** `signxline-templates` breaks lines and pages itself, on
  `signxline-fonts` and `krilla`, which draw the certificate already.
- **Rationale:** A template only says what is there. If Typst drops the embedded
  data, it can take the place of our layout, and no file changes.
- **Sources:** Plan 2.2 design §2.1.

## D-0221: Unknown parts of a template are errors

- **Basis:** signxline's own choice.
- **Status:** Built in Plan 2.2. Decided like D-0220.
- **Decision:** A field or node that version 1 doesn't have is refused, with its
  place. Every addition to the format is a new version, and a reader refuses a
  version that is newer than itself.
- **Rationale:** Whoever signs has to see all that the author wrote. A reader that
  skips what it doesn't know would print a contract with a gap.
- **Sources:** Plan 2.2 design §4 and §7.

## D-0222: Values of a template are plain text

- **Basis:** signxline's own choice.
- **Status:** Built in Plan 2.2. Decided like D-0220.
- **Decision:** What fills a blank is never read as markup, and braces in it stay
  braces. Characters that turn the direction of text around are refused.
- **Rationale:** A value can't change the contract around it.
- **Sources:** Plan 2.2 design §4.

## D-0223: Month names and grouped numbers only in English

- **Basis:** signxline's own choice.
- **Status:** Built in Plan 2.2. Decided like D-0220.
- **Decision:** Version 1 has formats with words or grouped digits for English
  templates only. All others have dates and numbers without words.
- **Rationale:** A wrong month name in a contract is worse than a plain date. A
  table for each language can follow.
- **Sources:** Plan 2.2 design §4.

## D-0224: A template's notice and sources aren't printed

- **Basis:** signxline's own choice.
- **Status:** Built in Plan 2.2. Decided like D-0220. The maintainer should look at
  it, because of the credit that CC BY 4.0 asks for.
- **Decision:** `notice` is for the person who fills the template in, `sources`
  names adapted texts. Whatever offers a template shows both. Neither is in the PDF.
- **Rationale:** "This is not legal advice" would confuse in a signed contract.
  CC BY 4.0 asks for the credit "in any reasonable manner".
- **Sources:** Plan 2.2 design §4; CC BY 4.0, section 3(a)(2).

## D-0225: A place to sign shows only a line below it

- **Basis:** signxline's own choice.
- **Status:** Built in Plan 2.2. Decided like D-0220.
- **Decision:** The PDF of a template has a thin line 2 points below the room for a
  signature or a value, and nothing inside it. A checkbox gets its box when the
  document is completed.
- **Rationale:** Anything inside the room could hide a part of the signature.
- **Sources:** Plan 2.2 design §5.

## D-0226: The signing page asks with a field's `tooltip`

- **Basis:** DocuSign's MIT-licensed schema describes `tooltip` as the text shown
  when a user hovers over a field, and `tabLabel` as the label of the tab. Date
  signed, email address, note, approve and decline tabs never show a tooltip. What
  a signer sees without a tooltip isn't said there, nor in the guide to tabs. That
  part is signxline's own choice.
- **Status:** Built in Plan 2.2. Decided like D-0220.
- **Decision:** For a field that the signer fills in, the page's question is its
  `tooltip`, else its `tabLabel`, else its kind and place. Fields that aren't
  filled in keep the `tabLabel`. The API gives both back unchanged.
  When a name or another value of the server doesn't fit its field, the refusal of
  the send names the `tabLabel`, if that looks like a program's name (lowercase
  letters, digits and underscores). Other labels may hold private text and are
  left out.
- **Rationale:** A name for programs, such as `ref_2`, says nothing to a signer.
- **Sources:** `esignature.rest.swagger-v2.1.json` in
  `docusign/OpenAPI-Specifications`, read on 2026-12-26.

## D-0230: Separate sending and signing pages

- **Basis:** signxline's own delivery model.
- **Status:** Built in Plan 2.3.
- **Decision:** Embed the console separately on the OAuth origin. Share page
  geometry with the signer. Keep scripts, routes and credentials separate.
- **Rationale:** A signer should download only what signing needs.
- **Sources:** [Sending console design](../superpowers/specs/2026-12-26-signxline-plan-2.3-sending-console-design.md), §2.

## D-0231: Console login

- **Basis:** The server already authenticates people for OAuth.
- **Status:** Built in Plan 2.3.
- **Decision:** Use the same password and second factor checks for the console.
  Give the browser a first-party grant bound to its login. Check membership
  again and change the scope when the person switches accounts.
- **Rationale:** A tab left open on the first account must never write to the next.
- **Sources:** Sending console design §2 and signxline's OAuth login.

## D-0232: Browser operations

- **Basis:** REST requires the caller's token and signature scope.
- **Status:** Built in Plan 2.3.
- **Decision:** Give the browser private same-origin operations. Share the Rust
  checks on the actor, affected rows, audit and mail with the public API.
  Senders see their own work and administrators see the account.
- **Rationale:** A browser session must confer no REST token or arbitrary API access.
- **Sources:** Sending console design §3 and the [Envelopes resource](https://developers.docusign.com/docs/esign-rest-api/reference/envelopes/envelopes/).

## D-0233: Save and review

- **Basis:** A draft may also change through REST.
- **Status:** Built in Plan 2.3.
- **Decision:** Apply named edits together against the browser's revision.
  Preparation alone leaves that revision unchanged. Check the prepared pages,
  account rules, changes and mail again at confirmation. Keep request receipts for 24 hours.
- **Rationale:** Retrying after a lost reply must never send twice or overwrite
  another editor's work.
- **Sources:** Sending console design §3 and [Envelopes update](https://developers.docusign.com/docs/esign-rest-api/reference/envelopes/envelopes/update/).

## D-0234: Place fields on prepared pages

- **Basis:** An anchor can place several fields. Imported forms also produce fields.
- **Status:** Built in Plan 2.3.
- **Decision:** Use the server's converted pages and displayed coordinates.
  Keep originals. Protect fields derived from anchors and forms during edits.
- **Rationale:** A position chosen on a rotated page must agree with signing
  and the completed PDF. Moving a derived field could lose its source.
- **Sources:** D-0149, sending console design §4 and [Tabs](https://developers.docusign.com/docs/esign-rest-api/esign101/concepts/tabs/).

## D-0235: Preserve workflows

- **Basis:** Routing can depend on people, documents and fields.
- **Status:** Built in Plan 2.3.
- **Decision:** Allow draft reminders and expiry. Show existing routing and
  schedules. Protect their dependencies and freeze bulk sources and queued
  copies while work is pending. Recheck scheduled delivery before sending.
- **Rationale:** Editing a draft must preserve who receives which documents and when.
- **Sources:** Sending console design §4, D-0250 through D-0259 and
  [Notification settings](https://developers.docusign.com/docs/esign-rest-api/reference/envelopes/envelopes/updatenotificationsettings/).

## D-0236: Rights of a sending view

- **Basis:** The published view descriptions make edit a sender alias and
  give console access to the account. The envelope request describes two
  required strings even though the body is optional in the schema.
- **Status:** Built in Plan 2.3.
- **Decision:** Require `viewAccess: "envelope"` and `returnUrl` for sender,
  edit and correct. Refuse legacy bodies. Sender and edit can send a draft.
  Correct is limited to pending recipients on a sent or delivered envelope.
  For console, an optional envelope ID picks the first screen only. Keep the
  issuer's rights in that account. An unknown envelope gets 400
  `ENVELOPE_DOES_NOT_EXIST`. Ignore unknown top-level names and null settings.
  Refuse unknown settings. Enforce the stored step and allowed changes on the server.
- **Rationale:** Ignoring a restriction could give a visitor extra rights.
  Use a dedicated sender with the least access needed.
- **Sources:** DocuSign's MIT [v2.1 schema](https://github.com/docusign/OpenAPI-Specifications/blob/858a3ae59b0edbc8beea4fa3a6d7fe803833dd68/esignature.rest.swagger-v2.1.json),
  `envelopeViewRequest`, `envelopeViewSettings`, `consoleViewRequest` and
  [sender](https://developers.docusign.com/docs/esign-rest-api/reference/envelopes/envelopeviews/createsender/),
  [edit](https://developers.docusign.com/docs/esign-rest-api/reference/envelopes/envelopeviews/createedit/),
  [correct](https://developers.docusign.com/docs/esign-rest-api/reference/envelopes/envelopeviews/createcorrect/),
  [console](https://developers.docusign.com/docs/esign-rest-api/reference/envelopes/envelopeviews/createconsole/).
  See also the [pinned examples](../../tests/conformance/pins.toml) eg011 and eg012.

## D-0237: Opening and leaving a view

- **Basis:** The published operations give the caller a URL. Lifetime,
  isolation and the following return extensions are signxline choices.
- **Status:** Built in Plan 2.3. The frame fallback without a header secret recorded for #107.
- **Decision:** All four operations issue a one-use ticket valid for ten
  minutes. A link scanner can spend it. Visits last 30 minutes without a
  change and at most two hours. Recheck the issuer and integration key.
  Only envelope visits may be framed, only by exact HTTPS origins in
  `console.frame_ancestors` and by none by default. Never frame an account.
  Keep the OAuth origin exclusive to signxline. Trust each listed site with
  the confirmation screen.
  `previousPage` goes back internally or cancels. Return only to HTTPS
  addresses (plain HTTP loopback in development without TLS). Envelope
  returns replace `event` with `send`, `save`, `cancel`, `error` or
  `sessionEnd`. Send and save also replace `envelopeId`. Preserve the other
  query parts and fragment. Account returns use the supplied address
  unchanged, automatically on leaving a draft or explicitly from list and
  document starts. Revocation stops locally.
  A framed view whose browser keeps no cookie for the console's site in
  another site's frame (some Safari versions) explains how to open the
  view in a tab of its own and offers it. Unlike the signing page
  (D-0155), the view never gets its secret in a response for the page to
  send as a header: a signing secret opens one person's signing session,
  but a sending view's secret can send envelopes, so it stays in an
  HttpOnly cookie out of reach of scripts (#107, agreed by the maintainer
  2027-01-01).
- **Rationale:** Browser history could lead elsewhere. The application must
  authenticate callbacks and verify the actual outcome through REST.
- **Sources:** D-0236, D-0155, the published view operations above and
  sending console design §5.

## D-0238: One layout for keyboard and touch

- **Basis:** signxline's own interaction design.
- **Status:** Built in Plan 2.3.
- **Decision:** Keep one reading order at all widths. Offer a field list
  and keyboard controls alongside direct placement on the page.
- **Rationale:** Sending must be possible without a mouse or precision dragging.
- **Sources:** Sending console design §6 and [WCAG 2.2](https://www.w3.org/TR/WCAG22/).

## D-0239: Protect console data

- **Basis:** The OAuth origin serves private account data and document images.
- **Status:** Built in Plan 2.3.
- **Decision:** Serve local assets, mark private responses no-store, render
  supplied names as text and check origin, scope and CSRF on writes. Bound
  uploads and page rendering. Keep credentials out of browser storage and logs.
  The record of who did what in the console (`console_access`, denied
  requests included) is kept for `console.access_retention_days` (365, from
  1 to 3650); the hourly cleanup deletes older rows (#107). Repeated denials
  are not merged: each row stays what happened.
- **Rationale:** An uploaded document or stale tab must never act as the sender.
- **Sources:** Sending console design §6 and D-0230 through D-0232.

## D-0240: One resolved document, laid out when it is stored

- **Basis:** The published pages describe what an HTML source may hold, not
  when or how a server lays it out.
- **Status:** Built in Plan 2.4.
- **Decision:** Read an HTML source into the template format's resolved
  document and lay it out in the render worker when the document is created
  or replaced, not at send. Store the PDF as the document and the HTML as
  sent as its source, like a converted document. Lay out on US Letter with
  one-inch margins in an 11-point serif face, in English unless `<html lang>`
  says otherwise. Title the PDF with the document's `name`, or `Document <id>`
  when it has none that can be a title; cut longer names at 200 characters.
- **Rationale:** The PDF, its fields and the phone-friendly view come from one
  layout, so they can't disagree. Fields need a page and a place before the
  send, and a mistake in the HTML is then a 400 on create, not on send.
- **Sources:** [Responsive signing design](../superpowers/specs/2026-12-27-signxline-plan-2.4-responsive-signing-design.md), §2.1 and §13.1; [Responsive signing](https://developers.docusign.com/docs/esign-rest-api/esign101/concepts/responsive/).

## D-0241: What an HTML source may hold

- **Basis:** DocuSign's guide lists the HTML tags a responsive document may
  use. What happens to the rest is not described.
- **Status:** Built in Plan 2.4; images and merged cells added for issue
  #116.
- **Decision:** Map each listed tag to the template format's blocks and
  spots, or refuse it by name. Refuse `<sub>`, `<sup>`, `<s>`, `<strike>`,
  `<del>`, `<script>`, `<map>`, `<picture>`, the inline styles that strike
  text or set it as a subscript or superscript, and text hidden by inline
  style (`display: none`, `visibility: hidden`, zero size or opacity, the
  `font` shorthand with a zero size included, the `hidden` attribute), and
  `value` or `type` on `<li>`, which would renumber a list. A refused tag
  stays refused when it carries a field attribute; only form controls
  (`<input>`, `<select>`, `<textarea>`, …) become fields. An inline style is
  read as CSS tokenizes it: a `/*` or `;` inside a quoted string or an
  unquoted `url(…)` neither starts a comment nor ends a declaration, a quote
  inside an unquoted `url(…)` is text, and comments count inside brackets.
  The word `url` after `#` or `@` is a hash or an at-keyword in CSS, not a
  function name, so the bracket after it is an ordinary one.
  A style with a quote, comment, `url(…)` or bracket that is never closed,
  a bracket closed by another kind, or a line break inside a string is
  refused, since a browser would read the rest differently. A style value that could
  hide text and can't be checked, such as `calc(…)`, `var(…)` or an
  unknown font size, is refused. A list inside a heading becomes lines of
  the heading. Ignore `<style>`, `<link>` and `<base>` and log their names.
  `number` is a spot kind of the resolved document only.
  - **Images (#116).** `<img>` is read when `src` is a `data:` URL of a PNG,
    JPEG or GIF; any other source is refused by name. The render worker
    decodes it, after checking the header against 4096 pixels a side,
    16 million pixels, 64 MiB decoded for the whole source and 100 pictures,
    and writes it again (PNG and GIF as an 8-bit PNG showing the first
    frame, JPEG as a JPEG at quality 90), turned first the way its Exif
    orientation says, as a browser shows it; only those bytes, at most 8 MiB
    for all pictures, are kept and drawn. `alt` (200 characters, like
    `title`) tags it as a `Figure`; without `alt` it is an artifact.
    `width` and `height` (whole pixels read as points, 1 to 10000) size it,
    one of them keeping the ratio, neither giving its pixel size at 72 per
    inch, and it is made smaller to fit its column and one page. The
    styles that size a picture are refused on `<img>` by name, so one way
    sizes it. An image inside a paragraph, list item or cell starts a block
    of its own there (the PDF and the text view show the same; nothing is
    lost, and true inline pictures would be a change of their own, agreed
    with the maintainer on #116); inside a heading, or carrying a field, it
    is refused.
    A style that shows a picture (`url(…)`, `image-set(…)`, `element(…)`,
    …, whatever the property) is refused by name, since dropping it would
    hide a picture; gradients are dropped like any other look.
  - **Merged cells (#116).** `colspan` and `rowspan` take 1 to 12, in
    digits. Cells are placed on the grid as a browser places them; a cell
    overlapping one coming down from above, a `rowspan` past the last row,
    or an empty column before a covered one is refused naming the row.
    Spanned columns count toward the 12. Rows joined by a `rowspan` move to
    the next page together; a group taller than one page is
    `UNABLE_TO_LOAD_DOCUMENT`. Rules stop where a merged cell passes, and
    the PDF tags carry `ColSpan` and `RowSpan`. Native templates still
    refuse spans.
- **Rationale:** The signer must see what the sender wrote. Ignoring a tag
  that hides or strikes text would change what is signed. A browser fills a
  hole in a table and moves the cells after it, so a table that isn't
  filled exactly would look different to the signer than to the sender.
- **Sources:** [Responsive signing design](../superpowers/specs/2026-12-27-signxline-plan-2.4-responsive-signing-design.md), §4 and §4.3; [Responsive signing](https://developers.docusign.com/docs/esign-rest-api/esign101/concepts/responsive/); [issue #116 design](../superpowers/specs/2027-01-01-signxline-116-responsive-sources-design.md), §3 and §4.

## D-0242: The fields of `htmlDefinition`

- **Basis:** The pinned v2.1 schema describes `documentHtmlDefinition`.
  Combinations with document bytes are not described.
- **Status:** Built in Plan 2.4.
- **Decision:** Read `source` (HTML), `maxScreenWidth`,
  `showMobileOptimizedToggle`, `headerLabel` and `removeEmptyTags`:
  `maxScreenWidth` 1 to 10000, `headerLabel` at most 200 characters, a
  `documentId` other than the document's own refused; blank text in any of
  them, `showMobileOptimizedToggle` included, asks for nothing. Ignore
  and log `displayOrder`, `displayPageNumber` and `documentGuid`. Ignore
  `source: "document"`, or no `source`, beside document bytes, as before,
  the whole object with it, even fields of the wrong type, and refuse it
  without them. The PDF that HTML lays out counts against the
  document and envelope size limits like bytes sent; on `PUT …/documents`
  a document replaced by HTML no longer counts its old size. The worker's
  answer must place each field of the source once, with one tab; any other
  answer is the server's fault, 500, and nothing is stored. Every HTML read of one
  call shares one `api.send_budget_secs`, as the worker work of
  `POST …/recipients` does: a read still running at its end fails its
  document with `UNABLE_TO_LOAD_DOCUMENT`, and a later read is not started.
  A read still waiting for a render slot then is the server's being busy,
  503, as for a send, and a worker that can't start is 500. A create that
  also sends spends this budget on its HTML reads, then the send's own.
  Refuse HTML beside `documentBase64`, a multipart part or a
  `fileExtension`, and refuse `displayAnchors` and `displayAnchorPrefix` when
  they ask for something. On `PUT …/documents`, a refused document gets its
  own `errorDetails` and the others are saved; a busy worker fails the call
  with 503, and so does a change of the recipients during the layout. An HTML
  source that replaces a document takes the place of the fields placed on
  the old pages. A document replaced by bytes is an ordinary document again.
- **Rationale:** Smart sections change what a signer sees, so they are
  refused rather than ignored. The document errors follow the call's
  existing per-document errors.
- **Sources:** [Responsive signing design](../superpowers/specs/2026-12-27-signxline-plan-2.4-responsive-signing-design.md), §3 and §13.4 item 6; the pinned
  `esignature.rest.swagger-v2.1.json`, `documentHtmlDefinition`.

## D-0243: The `htmlDefinitions` operations

- **Basis:** The pinned schema has envelope and template operations.
- **Status:** Built in Plan 2.4.
- **Decision:** Offer the four envelope operations; leave out the template
  ones. Answer an HTML document's original source, and generated HTML for a
  template document, with the stored settings as strings. A preview is
  written by signxline from the stored layout, never from the sender's HTML
  again: a `section` with `data-max-screen-width` and
  `data-show-mobile-optimized-toggle`, a `header` with the header label, the
  document's name as `h1`, then the reflowed text. The body's
  `maxScreenWidth`, `showMobileOptimizedToggle` and `headerLabel` change that
  answer only; `source` and a `documentId` other than the path's are
  `INVALID_REQUEST_PARAMETER`; a `removeEmptyTags` other than the stored is
  `NOT_IMPLEMENTED_IN_THIS_RELEASE`, since it would need the source read and
  laid out again; the envelope's preview ignores and logs `documentId`. A
  `documentId` that names none of the envelope's documents is `{}` on the
  definitions, as the public description says, and
  `DOCUMENT_DOES_NOT_EXIST` on a document preview.
- **Rationale:** The server keeps no native templates (D-0219). The public
  pages don't show a preview's HTML; one written from the stored layout
  shows what the signer will get and parses no sender HTML in the server.
- **Sources:** [Responsive signing design](../superpowers/specs/2026-12-27-signxline-plan-2.4-responsive-signing-design.md), §5 and §13.3;
  the public reference page
  [EnvelopeDocumentHtmlDefinitions: get](https://developers.docusign.com/docs/esign-rest-api/reference/envelopes/envelopedocumenthtmldefinitions/get/)
  ("If an invalid document ID is provided, this endpoint will return a
  200-OK response and an empty JSON body"); `docusign/OpenAPI-Specifications`
  commit `858a3ae5`, `esignature.rest.swagger-v2.1.json`, operation
  `ResponsiveHtml_GetEnvelopeDocumentHtmlDefinitions`, which says the same.

## D-0244: The phone-friendly view

- **Basis:** signxline's own signing page.
- **Status:** Built in Plan 2.4; the tree's pictures, cell spans and list, radio and note spots added for issue #116.
- **Decision:** The signing app fetches a JSON tree for each document when it
  is opened and draws it with its own components, never the sender's markup.
  It honours `maxScreenWidth` and the toggle. Another recipient's field shows
  only its kind. When a field of the signer was moved or added after the
  layout, the document has no tree and shows its pages.
  - **Issue #116.** The tree gains `image` nodes (`ref`, `width`, `height`,
    `alt`); the app fetches picture `ref` from
    `GET /signing/api/sessions/{id}/documents/{doc}/reflow/images/{n}`,
    which answers the stored bytes with a fixed `Content-Type`, `nosniff`,
    `inline` and `private, no-store`, under the same access as the tree,
    and 404 past the last picture. Table cells carry `colspan` and
    `rowspan` when not 1. A list is the signer's `select`, a radio is one
    option of its group's field, a note the read-only text the pages show;
    another signer's is `{"other": "list"}`, `"radio"` or `"note"` and its
    text isn't sent. The previews write a picture as `<img>` with a `data:`
    URL of the stored bytes.
- **Rationale:** Sender HTML must never run in the signing page.
- **Sources:** [Responsive signing design](../superpowers/specs/2026-12-27-signxline-plan-2.4-responsive-signing-design.md), §6.

## D-0245: Documents from templates

- **Basis:** Plan 2.1 keeps template documents as envelope documents (D-0219).
- **Status:** Built in Plan 2.4.
- **Decision:** A template's HTML-source document is copied with its
  resolved document, so a later change of the template changes nothing a
  signer saw. The copy's spots get the recipient IDs that Plan 2.1 gives
  the copied recipients (equal recipients of composite templates become one):
  each spot takes the ID of the recipient that holds the copied tab in its
  place. An HTML source sent in a composite template's item names only
  that item's recipients: a tag's recipient ID or role is matched against
  the ID or role the item gave each recipient, without rewriting the HTML,
  and an ID or role the item gives two recipients names neither. A
  `{{"tabLabel": …}}` marker's tab is the envelope's own, so it keeps the
  recipient the item gave it. The spots of a role left out are dropped and read as plain text.
  The copy holds the PDF, not the HTML as sent, so it is stored as a
  `template` reflow, and its `htmlDefinitions` answer is the HTML written
  from the resolved document. A bulk send copies the resolved document with
  the envelope's. A field moved after the layout shows the pages instead of
  the phone-friendly view.
- **Rationale:** The view must show the fields where the PDF has them.
- **Sources:** [Responsive signing design](../superpowers/specs/2026-12-27-signxline-plan-2.4-responsive-signing-design.md), §7 and §13.1.

## D-0246: Fields in HTML sources

- **Basis:** DocuSign's guide describes field tags and JSON markers. Many
  details are not described.
- **Status:** Built in Plan 2.4; list, radioGroup and note fields and the narrowing of wide fields added for issue #116.
- **Decision:** Take fields from `data-ds-type` tags in thirteen kinds and from
  `{{"tabLabel": ...}}` and `{{"groupName": ..., "value": ...}}` markers
  that a request tab names. A request tab on an
  HTML document loses its position and anchor fields; without a marker it is
  refused, with a message that anchors don't work in HTML sources. A tag
  without a role or recipient takes the only signer; `name` is optional and
  generated as `<kind>_<n>`; `<ds-signature>` counts as empty. Accept
  `value`, `checked`, `readonly` and `maxlength` where the tab type has the
  field; refuse `disabled`, `pattern`, conditional and shared attributes. A
  tag's field is required
  unless it says `required="false"`, a checkbox optional unless it says
  `required`. `width` (24 to 400 points) sizes a tag's field or a marker's
  tab in the layout, except a signature's or a checkbox's, which have their
  own size (on a tag it is refused, on a marker's tab ignored). A marker's tab
  takes the size the layout gave its spot: its `width` and `height` become
  the spot's, a `fontSize` doesn't make it taller, and `scaleValue` is
  ignored and logged. A field without a `width` (other than a signature, a
  checkbox or a radio) that is wider than the room on its line narrows to
  that room, down to 24 points, and its tab takes that width: a text or
  number field's usual 120 points don't fit a cell of a table of four
  columns (example 038's form, #116). Each placed field passes the
  same tab rules as a JSON tab, and a refusal names the field in the source.
  - **List, radio and note fields (#116).** `list` comes from
    `<select data-ds-type="list">` with 1 to 100 `<option>`s (text and
    `value` 1 to 100 characters each, at most one `selected`, no other
    attribute, no `optgroup` or other content), or from a `listTabs` item's
    marker, which keeps its `listItems`. A radio group comes from
    `<input type="radio" data-ds-type="radioGroup" name="G" value="V">`
    (our choice: the guide shows none) — the radios of one name are one
    `radioGroupTabs` item of one recipient, with unique values and at most
    one `checked` — or from the guide's `{{"groupName": "G", "value":
    "V"}}` markers, one for each radio of a request's group, whose values
    must then be unique and not blank. A radio tag may not take a request
    group's name. `note` comes from `data-ds-type="note"` with a `value` or
    its text (not both), or from a `noteTabs` item's marker; `required`,
    `readonly`, `maxlength` and `checked` on it are refused by name. These
    kinds pass the account's switches as JSON tabs do.
  A field is never dropped without a word: one on `<li>`, on a table's own
  tags (`tr`, `td`, `th`, `thead`, `tbody`, `tfoot`, `caption`) or on a tag
  the reader passes over (`style`, `col`, …) is refused by name, and
  `removeEmptyTags` never removes a field. The layout's limits are checked
  where the sender wrote them: a tag's `name` at most 60 characters and 64
  bytes, a tag's `title` or a marker's tab `tooltip` at most 200 characters
  without control or direction characters, a marker's `tabLabel` at most 64
  bytes.
- **Rationale:** A field the server can't place where the sender meant must
  fail loudly.
- **Sources:** [Responsive signing design](../superpowers/specs/2026-12-27-signxline-plan-2.4-responsive-signing-design.md), §4.1 and §13.4 item 6; [Responsive signing](https://developers.docusign.com/docs/esign-rest-api/esign101/concepts/responsive/).

## D-0247: Sender HTML stays out of the signing page

- **Basis:** signxline's own security design.
- **Status:** Built in Plan 2.4.
- **Decision:** Parse and lay out HTML in the render worker child, under its
  CPU, time and memory limits. Stop the parser past 20,000 nodes or 128
  levels, and refuse a source nested more than 32 deep. Never serve sender markup to the signing page.
- **Rationale:** Untrusted HTML must not run in a signer's browser or tie up
  the server.
- **Sources:** [Responsive signing design](../superpowers/specs/2026-12-27-signxline-plan-2.4-responsive-signing-design.md), §9.

## D-0248: Limits of HTML sources

- **Basis:** signxline's own limits.
- **Status:** Built in Plan 2.4.
- **Decision:** Reuse the template format's limits: at most 2 MiB of HTML,
  refused before a worker starts, and at most 12 columns in a table. A layout past the worker's limits is
  `UNABLE_TO_LOAD_DOCUMENT` naming the document.
- **Rationale:** One set of limits for both sources of a resolved document.
- **Sources:** [Responsive signing design](../superpowers/specs/2026-12-27-signxline-plan-2.4-responsive-signing-design.md), §4.2.

## D-0249: Storage of a reflowed document

- **Basis:** signxline's own storage.
- **Status:** Built in Plan 2.4; version 2 of the stored document and its migration added for issue #116.
- **Decision:** One migration adds nullable `reflow_kind`,
  `reflow_document`, `reflow_max_screen_width`, `reflow_toggle`,
  `reflow_header_label` and `reflow_remove_empty_tags` to `document`; the
  HTML as sent is the document's existing source. Replacing, deleting or
  purging a document also removes its source. Parse with `html5ever`.
  - **Issue #116.** Pictures are kept inside the stored resolved document,
    as base64 of the rewritten bytes; no new column or table. A document
    with pictures, merged cells, or list, radio or note spots is stored as
    version 2, and every other document as version 1, as before. A server
    older than #116 answers `500` for a version-2 document, so a migration
    of its own that changes no table is marked `oldest-server: this`: all
    servers stop once for the upgrade instead of failing a signer midway
    (maintainer, #116).
- **Rationale:** Older documents read NULL and behave as before. Servers older
  than the migration must not replace such a document, so it is marked
  `oldest-server: this`.
- **Sources:** [Responsive signing design](../superpowers/specs/2026-12-27-signxline-plan-2.4-responsive-signing-design.md), §8 and §13.1.

## D-0250 Routing and completion

A held order has no current recipient. Its actors stay created until release.
Copies below the hold can proceed. A skipped slot leaves its parallel peers
responsible for their own actions. Completion and recovery both wait for
every remaining actor and every closed gate.

The envelope version decides which transition wins. The same transaction
records step decisions, audit, mail, Connect deliveries and completion work.
File trials run after rollback. A changed policy, proposed edit or evidence
invalidates the trial. A lost commit reply never triggers a second create.
These are local consistency and recovery rules.

## D-0251 Durable workflow deadlines

Store absolute UTC milliseconds and enqueue the wakeup with its timer. A
per-envelope counter gives each replacement a new generation. Under the
envelope lock, compare the occurrence, generation, deadline and current time
before consuming a timer with its effect. Startup and minute scans repair
overdue jobs with a persisted minute between attempts. A backward clock jump
delays work. Synchronise hosts and alert on drift because skew can send early.
Queue retries cannot guarantee exactly-once SMTP delivery.

An unowned deadline closes access and records one workflow failure. Only
the sender sees its code in `workflow.workflowStatus` on an envelope read.

## D-0252 Notification settings and expiry

The envelope notification references give 120 days from first send. Use
`api.default_expiry_days` for all accounts (0 disables the default). Snapshot
it on send, including for older drafts. Envelopes sent before upgrade keep
no deadline. An enabled override requires 1–3650 days. A warning must be
shorter than the lifetime. Zero suppresses it. Expiry voids with “Expired”.

Days are 86,400 seconds. Reminder delay and frequency are 0–3650 days from
activation and between reminders respectively. Zero delay counts the invitation
and zero frequency stops after one occurrence. Replacing settings preserves
activation times and skips elapsed reminders. This supersedes D-0005 for
`notification` only.

## D-0253 Scheduled sending

Per `how-to/schedule-an-envelope`, an envelope with a schedule reads as `sent`
at once. `envelope-sent` fires then, but nobody is reached and no deadline runs
until the planned time. Consumers of webhooks must not read `sent` as proof of
an invitation.

A schedule has one rule: a delay, as `[days.]hours:mm:ss`, or a `resumeDate`
with a time zone. We read a date alone (`YYYY-MM-DD` or `MM/DD/YYYY`) as midnight
UTC. The time must lie ahead, by 30 days at most. It is checked when the rule is
written and again when the envelope is sent.

During the countdown PUT of the schedule sets a new time. DELETE of the schedule
works in a draft only and otherwise gets `WORKFLOW_UPDATE_NOT_ALLOWED`; PUT or
DELETE of the whole workflow takes the send back, as in D-0254. With a pause as
well, the envelope goes out once both are over, in either order.

If the sender is inactive or lacks Send at the planned time,
nothing is sent. The envelope becomes a draft again, its audit trail says why,
and the sender gets a mail. The documentation we read doesn't cover this.

`bulkListId` is refused.

## D-0254 Pauses and delays

An initial pause marks the envelope as sent and fires `envelope-sent`, but
nobody is reached, copies included, and no deadline runs until it ends. The
deadline runs through every pause before a routing order.

Per `how-to/unpause-workflow`, the envelope PUT ends a pause. With
`resend_envelope=true` it still sends one invitation per newly active recipient.
A request ends only the pause it found first: with two pauses in a row, the
loser of a race gets `WORKFLOW_UPDATE_NOT_ALLOWED`. A later request ends the
next one, so clients should read the workflow first. The workflow PUT describes
a workflow and never ends a pause.

Before the dispatch the envelope is locked. PUT or DELETE of the whole workflow
takes the send back: the envelope is a draft again, without a sent date, and
needs a new send. The documentation we read doesn't say what happens to
`envelope-sent`; we fire it again with the new send.

The next recipients are invited in the sender's name. Before first
dispatch, releasing a pause checks the sender's right to send. If it is
missing the envelope returns to draft. After dispatch an admin can end
a pause even if the sender has left.

A step with `delayedRouting` waits for the clock instead, and a request can't
end it. Its one rule is written as in D-0253, but a date needs a time and a time
zone, and may have passed: then the order opens as soon as it is reached. A
delay counts from the last action of the order before, or from the dispatch for
the first order. The envelope's deadline runs on, and wins if both end at once.

While the envelope is out, PUT of a step or of its delay changes a step that is
still to come, and PUT of a running delay starts it again from now. DELETE of a
delay leaves a pause. It is refused once the delay runs, as are changes of a
step that was reached. After first dispatch the order opens when the delay
ends even if the sender has left (D-0323).

A void or a decline ends every step that is left: they read as `completed`,
without a `completedDate`.

`workflowStatus`, IDs, dates and progress in a request are ignored where a client
may be sending back what it read, except for the values that ask for a pause or
its end.

## D-0255 Conditional recipients

A step with `recipientRouting` chooses its signer by what earlier signers
answered. `how-to/use-conditional-recipients` shows one rule with two people and
two conditions on a checkbox. We support one such signer per envelope: by email,
without `clientUserId`, access code or signing group. Until somebody is chosen,
the recipient is a placeholder. Its address may be a dummy or missing, and nobody
writes to it. The step adds no pause of its own.

Limits: eight people, 32 conditions and eight filters per condition. A filter
names a field of a signer with a lower routing order, by `tabId` or by a
`tabLabel` that only one of that signer's fields has. It is tied to the field
when the envelope is sent. Checkboxes know `equals` and `selected`. Text and
amounts also know `filled` and the four comparisons of numbers. An unchecked box
is an answer, `false`.

The guide says that every test of a rule has to hold, and its example has
opposite conditions for two people. So a person is chosen if all conditions
with their `recipientLabel` hold. If several people qualify, the rule with the
lowest `order` wins, and in it the person with the lowest condition order. The
guide doesn't cover this case.

The choice is made once, when the routing order is reached and before a delay
starts. The audit trail has the result without the address. The people who were
not chosen show up only in the workflow that senders, admins and
authorized agents can read. Connect
messages and certificates leave the placeholder out until somebody is chosen.

If nobody qualifies, the signer is skipped for good and the sender gets a mail.
Others at the same order still wait for its delay. The documentation we read
doesn't cover this. As a filter always needs an earlier signer, an envelope can't
be completed without any signature.

Before the send we try the completion with each person and without any. If one
of these can't be printed, the send fails. While the choice is open, the
placeholder, the rules and the fields they use can't be changed.

After first dispatch the choice proceeds even if the sender has left (D-0323).

## D-0256 In-person signing

`inPersonSigners` holds guests who sign on the device of a host.
`how-to/send-envelope-to-in-person-signer` gives `hostName`, `hostEmail` and
`signerName`. We require these three. `signerEmail` is optional. Names and
addresses have at most 100 characters. `inPersonSigningType` is `inPersonSigner`
or absent: `notary` isn't built. A guest has no `clientUserId`, and no condition
can choose one.

The host has to be an active member of the account with exactly this name and
address. Anything else gets the same `INVALID_REQUEST_PARAMETER`, so a caller
can't find out who the members are. If the host leaves, or their name or address
changes, nobody gets in any more until the sender names a host who fits. A `GET`
lists the guest under `inPersonSigners` only, without `name` and `email`.

Only the guest signs. The host gets a session that shows who is expected and
nothing of the envelope. When they hand over the device, it becomes the guest's
session with a new secret, and all other sessions and views of this recipient
end. The guest gives the access code, if there is one, and says that they are the
one named. Everything else is as for any signer. No copy stays on the device. A
visit that was broken off starts again from the host's link, which works until
the guest has signed. Nothing that an earlier visitor entered or drew is there
then, and the guest opens the documents again: the recipient is `sent` until
they do. From the handover on, name, address and host are settled.
A new access code ends the visit, and then they can be changed again.

The invitation, reminders, warnings and the notice of a void or a decline go to
the host, as long as they are a member. The completed documents go to the guest, if they gave an address. The
invitation waits for one minute. A recipient view made in that minute takes its
place. The view is asked for with the host's `userName` and `email`, without
`clientUserId`. If the same host has two guests at once, it needs `recipientId`,
or the call is `INVALID_REQUEST_PARAMETER`.

The audit trail names the host for the handover and the guest for what follows.
The certificate shows the host, both times and that the host pointed the guest
out. Nobody else has checked who the guest is, and it doesn't claim so.

## D-0257 Document visibility

All local accounts can enable signer visibility when creating an envelope.
Following the document visibility guide, signers see their assigned documents
and documents without recipient tabs. Placement includes converted fields and
expanded anchors. A true override cannot grant another signer's document.

The visibility PUT operations protect assigned documents and keep copies and
certified deliveries visible. We honour explicit creation exclusions for those
roles because their recipient definitions allow them. Draft patches are atomic.
GET reports effective access. Send freezes the matrix and missing pairs deny
access. Restricted recipients receive individual sealed files only. Managers
retain the full evidence. Senders must keep shared text free of private details.

## D-0258 Bulk send

A list and its batches belong to one sender. Test checks the list against
that sender's draft and reserves nothing. Send accepts up to 1,000 copies
per list and 2,000 queued copies per account. Each copy names every
recipient once by role or by ID. A role can stand in for a missing name or
address on a draft. Ordinary send refuses incomplete roles and drafts with
a mailingListId. A role does not make an email address mandatory for an
in-person guest or a conditional signer awaiting selection.

We keep each copy's inputs and freeze the draft until the last copy settles.
A queued child is frozen too, including for preparation. The sender can
still read the draft and can change or delete the list. Each child
gets its own files, recipients and tabs, with the copy's text and field
values. A copy's subject and blurb each override the corresponding
recipient message. Otherwise we keep what the sender wrote for the role.
We always keep its note. A text value fills every text field with that
label for that recipient, including locked fields, since the sender is
filling in their own draft. Certified deliveries can go out too.

We keep visibility, pauses, delays, reminders, expiry and event
notifications. We drop mailingListId. Access codes, embedded recipients,
in-person signing, conditional signers and scheduled sending are refused.

Each child goes through ordinary send. The send and the copy's sent count
commit together. A retry uses the same envelope ID. After an uncertain
insert we leave file cleanup to the sweep. The last copy to settle puts
any outstanding draft preparation back on the queue.
A failed send leaves its draft with the sender and does not stop the other
copies. The batch reports dispatch counts and failure codes. A later void
or decline does not change a sent count.

## D-0259 Features that meet

Every wait before a send has to end before anything goes out, whichever ends
first. The deadline of an envelope runs on through pauses, delays and visits. If
it falls together with anything else, the void wins.

Whoever is chosen for a conditional signer, and a guest who signs in person, sees
the documents meant for that signer. A host sees none, and has no way in before
the guest's turn. Reminders go to the host until the guest has signed.

The sender, admins and authorized agents can manage workflow within their
rights (D-0326). Only the sender sends in bulk. The first dispatch checks the sender again (D-0323).

## D-0260: DocuSign's template examples

- **Basis:** The composite templates page, the how-to pages on templates and
  tab values, and the example programs at the commits of
  `tests/conformance/pins.toml`.
- **Status:** Built in Plan 2.6.
- **Decision:** Examples 8, 9, 13, 17 and 38 are scenarios 29 to 33 in Node,
  Python, Java and C#. 30 to 32 use the template that 29 made. The harness
  reads the stored template and envelope with plain requests, and its browser
  signs. One seal level is enough for them, since templates change nothing
  about sealing.
- **Differences found:** Two, both settled in the server and not for an
  example alone. A role's value for a list tab selects the stored option
  (D-0214). Within a composite item signers get their recipient IDs before
  carbon copies (D-0215): Python asks for the view of recipient 1.

## D-0261: "Not offered"

- **Basis:** signxline's own rule for its harness.
- **Status:** Built in Plan 2.6.
- **Decision:** A scenario can be named as not offered, with the exact refusal
  that is expected. The example still runs. Only
  `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming that field gives the result; any
  other answer fails, success too. So the entry can't outlive the gap. It
  isn't a pass, and the table says why. Example 38 has it: it needs
  `formulaTabs` (#127) and merged table cells (#116).

## D-0262: The PHP and Ruby SDKs

- **Basis:** The roadmap asks for smoke tests of these two SDKs.
- **Status:** Built in Plan 2.6.
- **Decision:** A small client of our own per SDK takes eight steps: a token,
  a draft that is sent, reading back, the PDF, a template, an HTML document
  signed in the browser, an error and the recycle bin. The harness checks each
  with a plain request. DocuSign's PHP and Ruby example programs don't run.

## D-0310: One login provider for a server

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 3.1).
- **Decision:** The operator configures one OpenID Connect provider in `oidc`. It serves
  every account. It works with the authorization code flow, PKCE and a client secret.
- **Rationale:** A provider for each account needs a way to find the account before the
  sign-in. That belongs to hosted operations (Plan 3.6).
- **Since then:** An account can have a provider of its own beside it, see D-0318.

## D-0311: What names a person at a provider

- **Basis:** signxline's own choice, from OpenID Connect Core §5.7.
- **Status:** Decided (Plan 3.1).
- **Decision:** The issuer and `sub` name a person. The email address counts only at the
  first sign-in. A later change of it at the provider changes nothing here.
- **Rationale:** An address can pass to another person. `sub` can't.

## D-0312: The first sign-in with a provider

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 3.1).
- **Decision:** A new person needs an open invitation for the address and
  `email_verified: true`. A person who has a user also needs the operator's permission,
  which works once and lasts 14 days unless set otherwise. Otherwise the operator links
  them. Everybody else gets the same `403` page, whatever the reason.
- **Rationale:** With some providers a tenant's admin can set any address, and an address
  may have a new owner since the user was made. The one page doesn't tell who has a user.

## D-0313: The second factor beside a provider

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 3.1).
- **Decision:** A user with TOTP on in signxline is asked for it after the provider too.
- **Rationale:** Leaving it out would weaken a user without the operator's knowledge. The
  operator can turn it off for a user.

## D-0314: Passwords beside a provider

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 3.1).
- **Decision:** Passwords stay on unless `password_login` is `false`. Then no password
  opens a session or is set by an invitation. Stored ones stay, and work again when the
  setting is turned back.
- **Rationale:** That is the way in when the provider is lost.

## D-0315: Ending access

- **Basis:** signxline's own choice.
- **Status:** Decided (Plan 3.1).
- **Decision:** Closing a person at the provider doesn't end sessions or refresh tokens
  here, and signing out here doesn't sign out there. `user identity unlink` ends the
  sessions and stops the same login from linking itself again.
- **Rationale:** Not every provider reports a closed person. The
  [guide](../sign-in.md#take-access-away) says what to do.

## D-0316: A fresh sign-in with a provider

- **Basis:** signxline's own choice, from OpenID Connect Core §3.1.2.1.
- **Status:** Decided (Plan 3.1).
- **Decision:** An authorization request with `prompt=login` passes `prompt=login` and
  `max_age=0` to the provider. The ID token must then have an `auth_time` no older than
  the request, with 60 seconds of difference between the clocks.
- **Rationale:** Otherwise an application that asks for a fresh sign-in gets an old one
  and can't tell.

## D-0317: The code exchange without a redirect URI

- **Basis:** DocuSign's documentation.
- **Status:** Decided (Plan 3.1).
- **Context:** RFC 6749 §4.1.3 wants `redirect_uri` again when a code is exchanged.
  signxline refused an exchange without it, so no program that uses the sign-in of
  DocuSign's SDKs could get a token.
- **Sources:** developers.docusign.com, read 2026-12-29:
  `/platform/auth/confidential-authcode-get-token` and
  `/platform/auth/public-authcode-get-token` describe the exchange without
  `redirect_uri`. The MIT-licensed SDKs send none (branch `master`, same date): node
  `src/ApiClient.js`, python `docusign_esign/client/api_client.py`, java `ApiClient.java`,
  C# `DocuSignClient.cs`.
- **Decision:** `redirect_uri` is optional in the exchange. One that is sent must equal
  the one of the authorization request exactly; sent twice, the request is refused. An
  empty one counts as not sent, as everywhere (RFC 6749 §3.1).
- **Rationale:** A code still works only for the application it was made for, which proves
  itself with its secret or, without one, by PKCE. An authorization request still needs a
  registered address. This departs from RFC 6749 and costs something: if an application
  with a secret uses no PKCE, and a code leaks at another of its registered addresses,
  whoever has it can slip it into a sign-in at the application (RFC 9700 §4.5). PKCE
  prevents that and works with every key. Requiring either would shut out the SDKs.

## D-0318: A login provider for an account

- **Basis:** signxline's own choice, with OpenID Connect Core and RFC 9700 §4.4.
- **Status:** Decided (#148).
- **Decision:** The operator can give an account its own provider on the command line,
  with the email domains it vouches for. A sign-in through it counts only for a user whose
  address is in one of them, even if the user is linked. A domain has one provider, and
  subdomains don't count by themselves. D-0311, D-0312 and D-0313 apply as well. Each
  provider has its own callback address, and a sign-in ends when the provider's settings
  change before it is done. The operator can make it the only way in for its
  domains. People name their address to find it, and the answer depends on the domain
  alone. Nobody in its domains can open the operator's page.
- **Rationale:** The customer runs the provider, so it could claim any address. Only
  the operator can check who owns a domain. The callback address of its own keeps a code of
  one provider from reaching another. The answer doesn't tell who has a user.

## D-0350 Classes of account settings

- **Basis:** signxline's own choice.
- **Decision:** Each property of the contract's settings, tab settings and password
  rules is enforced, fixed or not offered. An enforced one works from the moment it is
  stored. A fixed one shows what the server does anyway. GET leaves out the rest.
  A PUT may send back every value that GET shows. Any other value of a fixed property,
  and any value of one that isn't offered, is `NOT_IMPLEMENTED_IN_THIS_RELEASE` with its
  name, and nothing of the call is stored. `null` and `…Metadata` count as not sent.
- **Rationale:** An admin relies on what the server confirms, so nothing without an
  effect is stored. This is stricter than D-0005, which still covers names that the
  contract doesn't have.

## D-0351 Enforced account settings

- **Basis:** the published API description, for the names, the bounds and
  `expirations.expireEnabled`; the page on common errors, for
  `ACCOUNT_LACKS_PERMISSIONS`; else signxline's own choice.
- **Decision:** An account has a date format for signing, defaults for expiry and
  reminders, a default for `envelopeIdStamping`, a format for access codes, and switches
  for bulk sending and embedded signing. Without a change by an admin all of them are
  what the server did before.
  - Six date formats are taken, those that fit a date in ten characters. An operator's
    other format stays valid. A change counts for everyone who signs after it.
  - An envelope whose own `expireEnabled` isn't `true` gets the account's expiry and
    warning. Without a `notification`, or with `useAccountDefaults`, it gets the
    reminders too. A draft follows the account until it is sent. After the send an
    envelope keeps what it was sent with, unless a PUT asks for `useAccountDefaults`.
    This extends D-0252. An account that sets no expiry follows
    `api.default_expiry_days`.
  - The format of access codes counts for codes that are set after it, of at most 50
    characters. The error names the field, never the code or what it lacks.
  - A feature that is off answers `ACCOUNT_LACKS_PERMISSIONS`. What is out keeps
    working: accepted bulk copies go out and embedded signers can still sign.
- **Rationale:** Signers must not be stranded by a change they can't see.

## D-0352 Password rules

- **Basis:** the published API description and the page of the update operation, for the
  types, the bounds and the defaults; else signxline's own choice.
- **Decision:** `basic` asks for 6 characters. `medium` asks for 7, with an upper and a
  lower case letter and a digit or special character. `strong` asks for 9, with all
  four. `custom` has values of its own. A value that contradicts a named type is
  `INVALID_REQUEST_PARAMETER`, so whoever changes the type leaves the others out. While
  a rule on special characters is on, a password can't hold `<`, `>` or a space. This
  goes for `medium` and `strong` too.

  A new password has to pass the rules of every account that its user is in. Passwords
  that are set stay valid, and sign-in checks no rules. The operator can't set one of
  less than six characters any more. Expiry is refused, as users can't change their
  password yet. Lockout isn't offered (D-0128).
- **Rationale:** Only hashes are kept, so existing passwords can't be checked.

## D-0353 Account custom fields

- **Basis:** the published API description, for the lengths and for required fields; else
  signxline's own choice.
- **Decision:** An account has at most 100 fields, with IDs from 1,000,000,000 that are
  never used again. Every new envelope gets a copy of each. The sender sets a copy by its
  `fieldId`, or by its name and kind, and then it has the sender's `fieldId` if there is
  one. The account decides `show`, `required` and the items. Without a value the
  account's stays. Another name or kind, or the same field twice, is
  `INVALID_REQUEST_PARAMETER`.

  What the account requires at the time of a send must have a value in the envelope, in
  each copy of a bulk send too. Else the send is `ENVELOPE_IS_INCOMPLETE` and names the
  account's `fieldId`. A list needs one of the account's items, also when the sender has
  changed those of the envelope. After the send a field that the account requires at that
  moment can't be emptied, renamed or deleted. What was required at the send isn't kept.
  `required` on a field that only the envelope has is without effect, as before.
  Deleting a field of the account leaves the copies. POST and PUT answer with the one
  field. This extends D-0135.
- **Rationale:** Required fields of the envelope's own aren't enforced, as clients send
  them today without a value.

## D-0354 Tab settings

- **Basis:** the published API description, for the names; else signxline's own choice.
- **Decision:** Text, checkbox, radio, list, note and numerical fields can each be turned
  off. A field of such a type can't be added: a create fails with
  `ACCOUNT_LACKS_PERMISSIONS`, other calls answer it on the item. A form field that
  `transformPdfFields` would make into one fails its document. Fields that are there can
  be changed, sent and filled. This extends D-0145 and D-0147.
- **Rationale:** Leaving out a form field would change what the signer is asked.

  A document's form fields are read when it is prepared. If that happens only at the
  send, as in a bulk copy, the switch of that moment counts.

## D-0355 Changing account settings

- **Basis:** the page on password rules, which asks for an admin; the settings page, which
  documents partial updates; else signxline's own choice.
- **Decision:** Admins write, every member reads. A write changes what it names and keeps
  the rest, all or nothing. Two admins who change different properties both succeed, and
  for the same one the last wins. Each write that changes something leaves a record
  with who, when, from where, and the old and new values. The API has no operation to
  read it, so the operator reads it in the table `account_change`.
- **Rationale:** The contract has no version of the settings to compare.

## D-0356 Audit events and `locale`

- **Basis:** signxline's own choice.
- **Decision:** `AuditEvents_GetAuditEvents` is complete since Plan 1.3 (D-0137). Its
  `locale` is ignored: the messages are signxline's own and in English.

## D-0320 Rights from profiles

- **Basis** The published permissions guide and `accountRoleSettings` describe
  personal and group profiles. They do not settle conflicts. See the
  [sources and operation names](../superpowers/specs/2026-12-29-signxline-plan-3.2-users-permissions-design.md#2-contract-and-evidence)
  for D-0320 through D-0328.
- **Decision** We compute rights for each profile first, then take their
  union. Adding a group cannot take a right away. Bulk needs both bulk
  and sending enabled in one profile. API access needs both API flags in
  one profile. An admin profile grants all rights. We reject conflicting
  settings except for `allowApiSendingOnBehalfOfOthers`. We accept false
  there for example 24 and return true.

## D-0321 Profile settings

- **Basis** The published schema names the fields. The published profile
  example sends settings for features we do not have.
- **Decision** We enforce seven settings. We check, store and return the
  [kept settings](profiles.md) so that clients can send that example.
  They have no effect. We omit unavailable settings and refuse requests
  to enable them. New profiles start with DS Sender settings. Updates
  keep omitted fields. Turning on account management supplies admin rights.

## D-0322 Built-in profiles and IDs

- **Basis** The permissions guide describes DS Admin, DS Sender and DS
  Viewer as fixed profiles. Examples use numeric profile and group IDs.
- **Decision** We allocate profile and group IDs in separate server-wide
  sequences. Use them only in their account. We limit each kind of name
  to 100 characters and require it to be unique within its kind and account,
  ignoring case. We keep bulk sending for DS Sender so existing senders
  retain it. DS Viewer has API access alone. To delete a custom profile
  in use, supply `move_users_to` to move its users and groups together.
  `modifiedByUsername` is the editor's name at the time of the change. A
  later name may belong to another account.

## D-0323 Invitations and closure

- **Basis** The Users operations define the status names and batch results.
  The published contract does not let PUT change the email address.
- **Decision** We start every invitation at `ActivationSent`, with DS Sender
  unless a profile is given. We refuse passwords. In `userSettings` we
  accept only `locale` set to `en` and `canSendEnvelope` matching the
  personal profile. Neither changes rights. A link works once for
  seven days. Five wrong access codes invalidate it. Resending replaces it.
  DELETE closes the membership and removes grants in both directions.
  The delete options `Groups` and `PermissionSet` also clear custom group
  membership and select DS Viewer respectively. PUT of `Active` restores
  a former member but sends a new invitation
  to someone who never accepted. Closing ends console visits. A still-valid
  OAuth token can be used again if membership reopens. We protect the last active admin.
- **Limits** We allow 1,000 invitation mails per account in a rolling hour,
  including resends. We count mail when queued. User names may have
  100 characters. An optional
  `activationAccessCode` takes 1 to 100 bytes. User, group, group member
  and authorization batches take 1 to 500 entries. We limit user answers
  and paged lists to 1 MiB of JSON. Pages have at most 100 entries.
  A page can end early. A single row
  too large for a page fails the request.
- **Queries** We ignore `login_status`, `additional_info`, `include_license`,
  `include_usersettings_for_csv`, `allow_all_languages` and the single-user
  GET's `email`. List `email` filters by address. Either `alternate_admins_only`
  or `domain_users_only` set to true gives an empty list. The delete option
  `SigningGroupsEmail` does nothing.
- **Console** Admins manage people, groups and shared access on a page of our
  own. It runs the same code as the API. A console visit never shows it, and
  senders and viewers see no change.
- **Dispatch** We check the sender at first dispatch. A scheduled send
  goes back to draft if the sender is inactive or lacks Send. Closing
  the membership does not stop routing after first dispatch.

## D-0324 Addresses already known

- **Basis** The published create example uses the returned `userId` again.
- **Decision** We refuse a duplicate in this account, even if closed.
  Otherwise the invitation shows a fresh ID and the supplied contact
  details. It does not reveal accounts elsewhere. A disabled user cannot
  accept while disabled. Someone with a password
  signs in to accept. Someone without one sets it. After acceptance we
  return the user's ID and accept the invitation ID as an alias here.
  The same goes for a member whom the operator adds with `user create` or
  the seed: an open invitation to that address ends. Its groups are dropped,
  as the operator's choice of profile counts. A new address that the seed
  gives a member ends its invitations too. The audit log tells it.

## D-0325 Groups

- **Basis** The Groups and GroupUsers operations describe system groups,
  custom groups and membership changes.
- **Decision** We derive Everyone from active members and Administrators
  from active admins. Neither list can be edited directly. Everyone can
  have a profile. No group can confer admin rights. We allow 1,000 custom
  groups per account. Removing a group removes its contribution to rights.

## D-0326 Acting for another member

- **Basis** The cached eSignature specification for the user authorization
  operations, the published shared access guide and example 43. They
  describe Manage, Edit, Send and the `X-DocuSign-Act-On-Behalf` header.
- **Decision** A grant is direct, in one account, from its start up to
  but excluding its end. A missing start means now. A missing end leaves
  the grant open. Batch POST and DELETE report success or an error for each entry. A request for Sign fails only that entry with NOT_IMPLEMENTED_IN_THIS_RELEASE. Task source and type are
  labels for filtering and confer no rights.
- **Unavailable users** We answer `400 USER_NOT_FOUND` when a user ID
  in an authorization path or an agent ID in a create request has no active
  member here. This covers unknown and other-account IDs, closed memberships
  and invitations awaiting acceptance. Batch entries keep their own errors.
  A missing grant still gets `404`. Acting without a grant still gets `403`.
  The invitation ID resolves to the member after acceptance.
- **Client evidence** The pinned MIT examples below informed these choices.
  Node and Python's authorization pages handle `USER_NOT_FOUND` before
  activation. Their initial agent lookups also handle `USER_LACKS_MEMBERSHIP`.
  Java and C# catch the SDK exception. We accept the examples' envelope
  list dates as UTC when there is no offset, including Python's timestamps
  without a suffix, Java's `yyyy/MM/dd` and C#'s minute precision with `Z`.
  For the kept profile field `useNewDocuSignExperienceInterface` we also
  accept the string digits for false and true and preserve `optional`.
  These are signxline choices, without observation of a DocuSign account.
  - `code-examples-node` at `079c5eb22f931932bc4480d14843071d3a3f2d01`,
    `lib/eSignature/controllers/eg043SharedAccess.js` and
    `lib/eSignature/examples/{createPermission,sharedAccess}.js`.
  - `code-examples-python` at `1795aa630c9159c6138f67cdf9a4405a5547aea1`,
    `app/consts.py` and `app/eSignature/{examples,views}/eg043_shared_access.py`.
  - `code-examples-java` at `e9aa39ed167cc743486cf0138a1270b884a0cbc5`,
    under `src/main/java/com/docusign/`, `core/utils/DateUtils.java` and
    `controller/eSignature/{examples/DsModelUtils,examples/EG043ControllerSharedAccess,services/SharedAccessService}.java`.
  - `code-examples-csharp` at `523695c846123b74ba4deefbef1715c5022414ff`,
    `launcher-csharp/eSignature/Controllers/{CreatePermissionProfile,Eg043SharedAccess}.cs`
    and `launcher-csharp/eSignature/Examples/SharedAccess.cs`.
- **Lists** The principal and admins read the principal list. For an
  agent's list the published operation gives admins all rows and other
  members only the grants they issued. This filter precedes paging.
- **Jobs** Once accepted, a scheduled send checks its sender's current
  right to send. Preparation continues as system work. Neither depends
  on the agent retaining access.
  A grant can expire or be revoked before the scheduled time.
- **Scope** We allow up to 100 agents per principal. Send the principal's
  user ID in the header. Even an admin then sees only that sender's
  envelopes. Creating a grant queues mail for the agent.
  Manage permits reading and ordinary moves. Edit adds changes
  to sent envelopes. Send adds draft changes and sending. A move that
  voids an envelope needs Edit. One that deletes a draft needs Send.
  Both parties need the operation's rights.
  We also require the agent's own Send right for Edit and Send, and
  ActForOthers for Send. Bulk, views and account administration refuse
  the header. We validate `include_closed_users`. Closing either
  membership deletes the grant, so this option adds no rows. Lists default
  to active grants. Use `active_only=false` to include other dates.

## D-0327 Other forms of sharing

- **Basis** The contract names `Sign`, individual envelope shares and
  `SharedAccess_*`. The reference marks the older operations as reserved.
- **Decision** We refuse `Sign` with `NOT_IMPLEMENTED_IN_THIS_RELEASE`.
  Authority to manage envelopes does not confer authority to sign.
  We omit individual shares and the older operations.

## D-0328 Upgrading memberships

- **Basis** The published API describes membership states. It does not
  specify how to upgrade a signxline database.
- **Decision** We migrate existing memberships to Active and map admin
  and sender to DS Admin and DS Sender. We leave unknown join dates
  empty. Stop all servers and workers before migration. Old processes
  cannot enforce closed memberships or viewer restrictions.

## D-0329 Template access

- **Basis** signxline's choice for Plans 2.1 and 3.2.
- **Decision** Active API members read their own templates and admins read all.
  Writes require Send, including folder moves. Document uploads also require
  Upload. Check creation rights before reading stored templates. Copying their
  documents needs no Upload right. Recheck writes under the account lock.
  Shared access and the console exclude templates: to a delegate a template is
  an unknown ID, and an envelope's audit events leave out which template and
  empty roles it came from. `allowedTemplateAccess`
  is stored and returned without effect.

## D-0330: Brands

- **Basis:** The `accountbrands` reference, the published API description and
  the public blog posts on brand colours and brand mails.
- **Status:** Built in Plan 3.3, like D-0331 to D-0339.
- **Decision:** Brands and their logos can be listed, created, changed and
  deleted. Any member reads them, since a sender picks one. Admins write, and
  only while `canSelfBrandSign` or `canSelfBrandSend` is on. An account has at
  most 100 brands, and names differ by more than case.
- The sending console offers the draft's brand wherever the sender can edit
  the subject. An empty ID leaves the draft unchanged, so a sender can switch
  brands but cannot clear one. Admins can manage names, colours, logos and
  defaults outside visits. A change to the brand or either default makes an
  earlier copy stale. Landing pages, links and languages stay with the API.
- **Brands of a group (#130):** A brand can be given to user groups, also to
  the built-in ones. Then only their active members can choose it, as the
  reference says, except that an account's default brands are for everybody.
  It doesn't say who may use a brand without a group; here everybody may, so
  nothing changes for an account that doesn't use this. An admin needs a group
  with the brand too. For anybody else a `brandId` is answered like an unknown
  one. The list of brands still shows them all. Who leaves the group keeps the
  brand on their envelopes, and a template brings its brand for whoever may use
  it. `PUT` and `DELETE` answer with all brands that the group then has. A group
  has no default of its own: the reference gives no way to set one, so the two
  defaults in the answer are the account's.
- **Not offered:** Resource files and brand export are
  `NOT_IMPLEMENTED_IN_THIS_RELEASE`. Resource files replace DocuSign's own
  texts, which signxline doesn't have. `emailContent` is refused unless empty.
  Brand languages are stored without effect, since our texts are in English
  only.

## D-0331: Which brand an envelope has

- **Basis:** The reference says that a brand's settings apply to every envelope
  that uses it, and advises sending `brandId` along with a branded template.
  The order below is our own.
- **Decision:** The request's `brandId` comes first, then the template's, then
  the account's signing default. With several templates the first in their order
  that has a brand counts. This is settled when the envelope is created; a draft
  can change it. A deleted brand leaves its envelopes with signxline's own look.
- An unknown `brandId` is `400` `INVALID_REQUEST_PARAMETER`. Before Plan 3.3 it
  was ignored.
- `brandLock` on a template or draft refuses another brand. Two templates locked
  to different brands can't be combined. A lock without a brand locks nothing.

## D-0332: Colours of a brand

- **Basis:** signxline's choice, so that no brand makes the page fail WCAG AA.
- **Decision:** Four colours are taken: `headerBackground`, `headerText`,
  `buttonPrimaryBackground` and `buttonPrimaryText`. If a pair has a contrast
  below 4.5, its text is shown in black or white, whichever is easier to read.
  The stored value doesn't change.

## D-0333: Logos of a brand

- **Basis:** The three logo types are documented. The limits are our own.
- **Decision:** PNG, JPEG or GIF of at most 300 KB and 4,000 pixels a side. The
  content decides, not the `Content-Type`. SVG is refused, because it can hold
  scripts. Mails carry the logo inside them, so opening one tells the server
  nothing.

## D-0334: Landing pages and links of a brand

- **Basis:** The reference names the pages and links.
- **Decision:** Landing pages are `https` addresses and count only for somebody
  who came by a mailed link. A recipient view's `returnUrl` always wins, and
  signing in person never uses them. After a session times out the page is
  offered as a link and not opened by itself. *Authentication Failure* means a
  locked access code, not one wrong code. Links may also be `mailto`.

## D-0335: A signing group as recipient

- **Basis:** The `signinggroups` reference and the blog post on requesting a
  signature from a group.
- **Decision:** A signer, a carbon copy or a certified delivery can be a group,
  also in a template and in `templateRoles`. `name` defaults to the group's and
  `email` must be empty. Any one member signs for all.
- **Refused with a group:** `clientUserId`, signing in person, conditional
  recipients, and the same group twice in one routing order.
- **In bulk:** a copy of a bulk list names either a person or a group for a role
  (`signingGroupId`, which the contract has there), whichever of them the draft has.
  For a group, `email` must be empty and `name` defaults to the group's. Test and send
  refuse a group that is unknown or has no members. If that happens after the send,
  only the copies with that group fail.
- An account has at most 50 groups of 50 members. Admins change them, and every
  member can use them. Members need no signxline account. While
  `allowSigningGroups` is off, new uses are refused and envelopes that are out
  go on.
  `signingGroupName` and `signingGroupUsers` are ignored in a request.

## D-0336: One member of a group at a time

- **Basis:** Our own design. The pages that we may read don't say what happens
  when two members open the envelope.
- **Decision:** While one member has it open, another sees that someone in the
  group is working on it, and not who. *Finish Later*, an idle session's
  end and leaving the group free it. A member whose name changes keeps their
  work, and signs under the new name. If somebody else then takes over, the former
  member's values, signature and accepted disclosure are deleted. If the same
  member returns, their work is still there.
- **Rationale:** One recipient has one signature and one acceptance of the
  disclosure. Two people filling them at once would mix what each agreed to.

## D-0337: Membership counts when it is used

- **Basis:** Our own choice; the pages that we may read don't say.
- **Decision:** A removed member's links, sessions and downloads stop at once.
  A new member is reached with `resend`. A new address is a new member. A group
  that an open envelope waits for can't be deleted or emptied.
- **Rationale:** Copying the members when sending would let somebody sign who
  has left the organisation since.

## D-0338: Mails to a signing group

- **Basis:** The reference says that all members are notified.
- **Decision:** Every member gets each mail with a link of their own. Void and
  decline mails go to those who were invited. Completed documents go to the
  members at that moment. `groupEmail` is stored but gets no mail: a link in a
  shared mailbox can't tell who signs.

## D-0339: The name of a group recipient

- **Basis:** The reference says that history and certificate name the group and
  the members who viewed and signed.
- **Decision:** Answers and Connect messages show the member who has the
  envelope open or has signed it, and otherwise the sender's name for the
  recipient or the group's. The certificate adds the group's name. The trail names the
  member whose link was used, and records each taking, giving back and lapse.
  When the envelope ends, `signingGroupUsers` is kept as it was.

## D-0340: Text and call providers

- **Basis:** The published API description and the public guides to SMS delivery
  and phone authentication. The choice of provider is ours.
- **Status:** Plan 3.4, like D-0341 and D-0342.
- **Decision:** The operator can use Twilio, an HTTP adapter or files for tests.
  A provider may offer calls too. Without one, both account switches read false,
  the list of checks is empty and requests for texts or checks fail by field name.
  The account keeps its choices for when the provider returns.

## D-0341: Phone numbers

- **Basis:** The published recipient phone number fields and the guide to phone
  authentication.
- **Decision:** Keep the country code and number as given. Accept spaces, dots,
  dashes and brackets, and a leading plus on the country code. Check with
  `phonenumber` and compare and dial in international form. An older request
  gives a single string per number. Without a plus we use country code 1.
  An impossible number gives `INVALID_REQUEST_PARAMETER` with the field name.

## D-0342: Delivery by text

- **Basis:** The public SMS delivery guide, the developer blog on SMS delivery
  and the published API description.
- **Decision:** Signers, carbon copies and certified deliveries can use SMS alone
  or as the one additional notification beside email. At most ten recipients
  get texts. Count embedded recipients too, though they get no invitations.
  We also accept these fields on templates and roles. A role replaces delivery
  and authentication separately. A new primary address ends links and sessions.
  Removing or replacing the additional number ends signing and download
  links sent to it and sessions opened from them. Email links and their
  sessions stay valid. Restoring the number does not restore old links.
- **Not offered:** fax, offline delivery, and texts for groups, bulk
  copies, in-person signing or conditional recipients. The public page on the
  limits of SMS delivery excludes groups and bulk sending too, and the contract
  has no number for a copy's recipient. WhatsApp: see D-0380.

## D-0343: Which messages go by text, and their words

- **Basis:** The public SMS delivery guide and the developer blog on SMS delivery.
- **Decision:** Send invitations, the first reminder, deadline warnings and a
  link to the completed documents. We also tell people by text of a void or
  decline so that people without email hear too. Only later reminders use
  an SMS recipient's optional email. An additional number gets texts alongside
  email. The sender and signing groups get mail only.
- A reminder counts when handed over for that recipient and number. Changing
  the plan or resending keeps that history. Each envelope has 50 texts, apart
  from codes. Only a busy provider gives an attempt back.
- Our English texts use the brand or account name, on one line and at most
  40 characters, and a separate link where one is needed. They leave out the
  sender's subject and message.

## D-0344: Undeliverable and opted out

- **Basis:** The published secondary delivery status values. How to handle an
  uncertain result and how long to remember an opt-out are our choices.
- **Decision:** A refusal goes in the trail with the provider's code and causes
  one mail to the sender. A missing provider also ends the text and causes
  that mail. An uncertain handoff counts as sent and is never tried again.
- Ask the provider each time. Report `optedout` for the additional number
  until the provider takes a text for it on this envelope. Report
  `limitreached` when the envelope runs out of texts.

## D-0349: Texts that do not arrive

- **Basis:** Our choice (#137). The published API has no value for it beside
  `optedout`. Twilio's public guides describe its status callbacks.
- **Decision:** Give the provider an address for each text, `POST
  /signing/texts/{id}` on the host of `signing.url`. Believe only a report that
  the provider has signed: Twilio's signature with the account's token, or the
  adapter's own bearer secret.
- If a text did not arrive, put that in the trail with the provider's code and
  send the sender the same mail as for a refusal, once for each text. Ignore
  reports of progress and repeats. Take a report that comes before the answer
  to our own request. Report `optedout` if that was the reason, also if
  another text was taken meanwhile: the report is the newer news.
- The text still counts as sent, for the limit and for reminders, since the
  provider charged for it. Nothing is sent again by itself.
- Texts with codes have no report: the person waits for it and can ask again.

## D-0345: Phone Authentication

- **Basis:** The published identity verification workflow and the older
  SMS and phone authentication fields. The number limit is ours.
- **Decision:** A signer or certified delivery recipient can choose among
  one to five numbers supplied by the sender. Show only the last two
  digits. SMS Auth $ allows texts only. Phone Auth $ and the workflow
  also allow calls when the provider supports them.
- Ask after the access code, including for embedded signing. Ask again
  for downloads except for the signer's own copy for 20 minutes.
  A sender needs neither check. Changing the check ends existing sessions.
- **In bulk:** a copy gives the check of its recipient with its own numbers, in any
  of the three forms. It replaces the draft's check, or adds one. The contract has
  no `requireIdLookup` there, so naming a check asks for it. If the draft has a check
  and a copy gives none, test and send refuse the copy: it would go out without
  the check, or with another person's number. The errors are the published
  `BULK_SEND_…_SMS_AUTH` and `BULK_SEND_INVALID_ID_CHECK_CONFIGURATION`, for all forms.
- **Not for groups:** the sender can't know which member opens the link, and members
  have no numbers in the contract. DocuSign's public pages don't agree on whether it is
  possible there. An access code works for groups.

## D-0346: Codes and their limits

- **Basis:** The documented ten-minute lifetime. We chose the limits to
  bound guessing and the cost of repeated requests.
- **Decision:** Keep one encrypted six-digit code per session. A new
  request replaces it. Count requests across sessions for the recipient,
  at least 30 seconds apart, up to five in any 15 minutes and 20 in any
  24 hours. Count even if delivery fails. An uncertain send stays final.
- Five consecutive wrong answers clear all outstanding codes and lock
  the recipient for 15 minutes. A correct answer clears the failure count
  and proves only that session. Asking again keeps the count.

## D-0347: Authentication records

- **Basis:** The published `authenticationStatus` and `eventResult` schemas.
  We chose when to show results and how to record proof.
- **Decision:** Omit `recipientAuthenticationStatus` until the first attempt.
  Return the latest `Pass` or `Fail` and `eventTimestamp` for each check in
  recipient answers and Connect. Use `accessCodeResult` for access codes,
  `identityVerificationResult` for the workflow and `smsAuthResult` or
  `phoneAuthResult` for older requests.
- The trail names attempts, locks and delivery outcomes. Only the last two
  digits of the number appear. Keep the acting session’s proof at completion
  or decline. The certificate gives the invitation method and any recorded
  proof, including how and when the phone was checked. A later download
  cannot change that proof. Leave earlier envelopes without invented results.

## D-0348: Phone settings and the console

- **Basis:** The published account settings. Console behaviour is our choice.
- **Decision:** `allowSMSDelivery` and `allowPhoneAuthentication` default to
  on with a provider. Keep the admin’s choices when the provider goes away,
  but report both off and refuse to enable them until it returns.
  Check again at send time. Disabling either leaves sent envelopes alone.
- Show delivery, numbers and checks in the console and mark texts in the
  review. Senders can set or remove them in a draft. Edits that leave them
  out keep the stored values.

## D-0380: Delivery by WhatsApp

- **Basis:** The public guide to SMS and WhatsApp delivery and its page of limits,
  which treat both the same, the published API description, and Twilio's public
  pages on WhatsApp templates. The templates and what follows from them are ours.
- **Decision:** Take `WhatsApp` wherever `SMS` is taken (D-0342), if the operator
  has set it up, with the same limits, counted together. A recipient has one way
  to their phone, so WhatsApp and a text can't be combined for one person.
- WhatsApp asks for templates approved beforehand. The operator names one for each of
  our six messages, and a missing one stops the start. Their values are the name of
  the brand or account and the part of the link after the host. `docs/whatsapp.md`
  has words for them.
- The same number by the other way is another contact. Changing the way ends the
  links sent before and sends a new invitation. An opt-out counts for one way.
- Nothing falls back to a text. The sender gets the mail of D-0344 or D-0349.
- `allowWhatsAppDelivery` is on where it is set up, and false and fixed elsewhere.
  Codes of the phone check stay texts and calls.
- The history, the certificate and the console name WhatsApp.

## D-0360: Sign-up

- **Basis:** Our choice. The published API has no sign-up of a stranger.
- **Decision:** Off unless the operator turns it on, which needs mail, a public
  address and limits for new accounts. The person proves the address with a link
  that works once and for one day, then names the account and gets the profile
  DS Admin. A login provider can take the place of the password if it has verified
  the same address.
- The page answers the same for every address. Only the mail tells its owner
  whether there is a user already. A worker looks that up after the answer.
- Five requests at once from one client in each process, then one every twelve minutes, three mails a day to one
  address, and 100 accounts a day for the server. The last number can be changed.

## D-0361: Limits of an account

- **Basis:** The published code `ENVELOPE_ALLOWANCE_EXCEEDED` and the billing
  fields of `accountInformation`. What counts, and when, is our choice.
- **Decision:** An envelope counts once, when its first recipient is sent to, in the
  calendar month (UTC). Its recipients count for that day. A schedule or a hold doesn't
  count yet; a voided or deleted envelope stays counted. Recipients added later
  count but are never refused.
- What was sent goes on. No signer ever meets a limit. A timed send that is over
  the limit becomes a draft again, and the sender gets a mail.
- Active and invited members count as users, all stored files as storage. A missing
  value is no limit and `0` allows nothing. An account's own value goes before the server's.
- The billing fields appear only for an account with a limit or a suspension.

## D-0362: Limits of API calls

- **Basis:** The published headers `X-RateLimit-*` and `X-BurstLimit-*` and the two
  `APIINVOCATION_LIMIT_EXCEEDED` codes. The status `429` follows RFC 6585.
- **Decision:** Count the calls of members in fixed windows of a clock hour and of 30 seconds,
  for all processes together (D-0367; until then in each process, as D-0128). Send the headers only to accounts with such a limit, on
  every answer. A refusal adds `Retry-After`. Calls of other people don't count.

## D-0363: Suspended accounts

- **Basis:** The published fields `suspensionStatus` and `envelopeSendingBlocked`.
  The values and the effects are our choice.
- **Decision:** `sending` refuses first sends and new members. `all` also refuses every
  change by members, stops the signing pages and links, and ends mails, texts,
  calls and webhooks as not sent, with the reason in the history. Members can still
  read and download. Expiry and sealing go on.
- Each request, action and delivery asks again, so open pages stop too. Links
  work again after `resume`. Nothing is sent again by itself.
- Members and signers aren't told the operator's reason.

## D-0364: Master key in a KMS

- **Basis:** The public documentation of Vault's Transit engine and of AWS KMS.
- **Decision:** The KMS wraps the master key and binds it to its purpose and ID.
  The server asks it only at the start. Stored documents and account keys don't
  change, neither when wrapping nor after a rotation at the KMS.
- Taking away the access works from the next start on. Without the KMS key and without a
  plain backup, all documents are lost; the guide says so first.

## D-0365: Use of each account

- **Basis:** Our choice.
- **Decision:** `/metrics/accounts` has a path of its own, since not every operator
  wants a series for each account. It names accounts by ID only. The numbers of the database
  are read at most once a minute, and a failed read is an error, not an old number. The next request then reads again.

## D-0366: Codes of our own

- **Basis:** The published lists name no code for these cases.
- **Decision:** `USER_LIMIT_EXCEEDED` and `STORAGE_LIMIT_EXCEEDED` with `400`, and
  `ACCOUNT_SUSPENDED` with `403`. In a list of users, each refused one gets its code
  in `errorDetails`, and the answer as a whole is a success.

## D-0367: API calls counted for all processes

- **Basis:** Issue #153, a follow-up to Plan 3.6 (§11 of its design): the limit
  must hold for the account, not for each process, without a write to the database
  for each call. The published pages say nothing about how servers share a count.
- **Decision:** The table `account_calls` keeps, per account and window, the end of
  the window and the calls taken in it. A process takes a block of calls in one
  short transaction and serves calls from it in memory: an eighth of the room left
  in the fullest window, at least 1 and at most 50. A process takes for an account
  one block at a time: requests that arrive together wait for that take and are
  served from its block. A take that ends after the block moved on to later windows
  leaves it as it is; its calls are left unused. The database never grants more than
  the limit in a window. Calls left in a block when a 30-second window ends go back
  to the hour at the next take; those of a process that stops or goes idle are lost
  until the window ends, so another process can be refused early by at most one
  block per process. A take that gets nothing still counts the call in the windows
  with room, as before (a refused call is a call); the refusal then holds in that
  process for the rest of that second without asking the database again. Windows end
  by the clock of the process that opens them; a process whose clock is behind
  counts in the window already open. With clocks that differ, a process can still
  serve the rest of its block after another one has opened the next window, so a
  window can see up to one block per process more than its limit.
  `x-ratelimit-reset` and `Retry-After` both use the end the database holds.
  `x-ratelimit-remaining` and `x-burstlimit-remaining` are the room the database had
  at the process's last take plus the process's own unused calls: exact with one
  process, an estimate with several. The counts of `/metrics/accounts` stay those of
  each process.

## D-0368: Keys made by an account's admin

- **Basis:** Our choice. With open sign-up anybody can be the admin of an account.
- **Decision:** Admins make, list and delete keys of their account in the console. Such a
  key works only for members of that account, and a token from it opens only that
  account, also for somebody who belongs to several. `/oauth/userinfo` then names only
  that one, as the default. Keys that the operator makes work for every user, as before.
- To the JWT grant a user who isn't a member is unknown: `invalid_grant`, as for an ID
  that doesn't exist. Otherwise a key's owner could ask who has a user here.
- Until the server knows that the browser belongs to a member, it doesn't send it to an
  address of such a key: a wrong authorization request and a logout without a member's session
  end on a page of the server. RFC 6749 would redirect the first. RFC 9700 (4.11.2) warns of
  such redirects.
- Deleting a key also ends the access tokens given out, on the next request, and so does
  leaving the account for that person. Those of a
  key that the operator disables still run out by themselves.
- Admins can't change or delete the operator's keys: other accounts may depend on them.

## D-0369: The operator's page

signxline's own choice (#150). An operator is a user that the command line
names. No API and no admin can make one. Someone with a password needs a second factor, asked again
on each request; someone who only signs in at a provider has the provider's. The role gives no rights in an
account and shows no envelopes. The page can do what `signxline account quota`, `suspend`, `resume` and
`usage` do. Reading is recorded too, as is what was denied, and each change names the person
in the account's audit log.

## D-0440: Original agreements and the sender's notice

- **Basis:** [Plan 4.4](../superpowers/specs/2026-12-30-signxline-plan-4.4-starter-library-design.md)
  and D-0224.
- **Decision:** We wrote the library texts for signxline under Apache-2.0.
  None adapts another form. Each file warns the sender that the template
  is not legal advice and says what to check. The index repeats the warning.
  The notice stays out of the signed pages. The maintainer will arrange
  legal review before 1.0.

## D-0441: Scope of the starter library

- **Basis:** Plan 4.4, sections 3 and 4.
- **Decision:** The [library](../../templates/README.md) covers mutual and
  one-way confidentiality, independent work, a job under an existing
  agreement, a job offer, adult media permission, a used item sale and
  a change to a signed agreement. The files use US English and Letter
  paper and also fit A4. They leave local rules to the people reviewing
  the agreement. They exclude media permission for children, land sales
  and vehicles that need an official form. The editor will handle selection.

## D-0460: Loopback redirect addresses on any port

- **Basis:** signxline's own choice, after RFC 8252 §7.3 (#166).
- **Status:** Decided (issue #166, follow-up to Plan 4.6).
- **Context:** A native app, such as the desktop app of Plan 4.6, receives the
  code on a loopback address and has to take a port that is free. DocuSign's
  pages say the redirect address must match a registered one
  (developers.docusign.com `/platform/auth/public-authcode-get-token`, read
  2027-01-01). signxline compared addresses byte for byte, so the desktop app
  tried three fixed ports, and a key needed all three registered.
- **Decision:** A registered `http://127.0.0.1` or `http://[::1]` address, with
  or without a port, also matches the same address with any port from 1 to
  65535 (digits, no leading zero) or with none. Scheme, host, path and query
  still match byte for byte. `localhost` stays exact (RFC 8252 §8.3), as do
  `https` and every other host. The rule is the same at the sign-in, the
  consent, the code and the logout redirect. A code keeps the address the app
  sent, port included, and an exchange that sends `redirect_uri` must send that
  one (D-0317).
- **Rationale:** Every address that matched before still matches, so keys
  registered with fixed ports go on working. Only a program on the user's own
  computer can listen on a loopback port, and PKCE, which public keys need,
  keeps a code caught by another local program from being used.

## D-0461: Revoking a refresh token

- **Basis:** signxline's own choice, after RFC 7009 (#167).
- **Status:** Decided (issue #167, follow-up to Plan 4.6).
- **Context:** "Disconnect" in the desktop app forgets its refresh token but
  couldn't tell the server, so a copy stayed valid for up to 30 days.
  DocuSign's current pages name no revocation address: a person revokes an
  app's consent from a profile page, which ends its refresh tokens
  (developers.docusign.com `/platform/auth/consent`, read 2027-01-01). The
  eSignature reference lists `POST /v2/oauth2/revoke` only as a deprecated
  legacy method of API version 2, which signxline doesn't offer.
- **Decision:** `POST /oauth/revoke` on the OAuth hosts (D-0120), form
  encoded. The client authenticates exactly as at `/oauth/token`: HTTP Basic
  for a key with a secret, `client_id` in the body for a public key, and the
  token address's limit per client address applies. `token` is required once;
  `token_type_hint` may be sent once and is ignored.
  - A refresh token of the client, whether live, used, revoked or expired:
    every token of its family, the one sign-in it came from, is revoked.
    `200` with an empty body.
  - A refresh token of another key: nothing changes, and the answer is the
    same `200`.
  - An unknown value: `200` (RFC 7009 §2.2), except a value shaped like an
    access token (three parts joined by dots): `400 unsupported_token_type`.
  - Access tokens are signed, not stored, so none is revoked: one handed out
    before the revocation works until it expires, at most eight hours later.
  - A request by a public key takes from that key's limit only when it revoked
    something, as only a grant that succeeded does. Its ID is no secret, so
    anybody could use up the limit with tokens that don't exist.
- **Rationale:** RFC 7009 is what OAuth clients and libraries already call.
  Revoking the family, not one token, matches the reuse rule of D-0123 and
  ends what the client meant to end. Answering `200` for another key's token
  tells a client nothing about tokens that aren't its own. Saying so when an
  access token is sent is more honest than a `200` that would let the client
  think it had been revoked.
