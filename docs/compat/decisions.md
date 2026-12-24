# Compatibility Decisions

Behaviors not specified by public documentation, and how signxline resolves
them. Each entry: context, sources consulted, decision, rationale.

D-0003 (tab default sizes) is reserved by design §16 for Plan 1.4b and is not
yet written.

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

- **Status:** Proposed: confirm against developers.docusign.com before Plan 1.4
  builds on it. Design §8 asks for a doc-confirmed D-0002, and no DocuSign
  doc page is cited yet.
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

## D-0004: Recycle bin: moves, restore and purge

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
  lacks a feature should answer.
- **Decision:** A documented field whose omission would change what is
  signed, who signs or how a signer is checked is refused with
  `NOT_IMPLEMENTED_IN_THIS_RELEASE`, which names the field. Every
  other field signxline does not build is accepted and ignored.
  - **Refused at the top level** of a create: `templateId`,
    `templateRoles`, `compositeTemplates`, `documentBase64`.
    `PUT …/documents` refuses these and `recipients`.
  - **Refused recipient types:** `inPersonSigners`, `editors`, `agents`,
    `intermediaries`, `witnesses`, `notaries`, `seals`,
    `authorizedSignatories`, `participants`, `notaryWitnesses`.
  - **Refused on a recipient:** `signingGroupId`, `identityVerification`,
    `phoneAuthentication`, `smsAuthentication`,
    `idCheckConfigurationName`, `idCheckInformationInput`; on a signer also
    `recipientSignatureProviders` and `requireSignerCertificate`.
    All of the above count as sent whatever their value, `null` included.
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
      `deliveryMethod` other than `email`, `documentVisibility`,
      `excludedDocuments`, `signingGroupName`, `signingGroupUsers`,
      `socialAuthentications`; on a signer also `isBulkRecipient`,
      `notaryId`, `requireSignOnPaper`, `requireUploadSignature` and
      `signInEachLocation`.
  - **Refused on `PUT /envelopes/{envelopeId}`:** `recipients`,
    `envelopeDocuments` and `documentBase64`, which this call does not
    change; they have operations of their own.
  - **Refused values:** `requireIdLookup` true, and `allowReassign` true on
    a create or an update of an envelope, are `INVALID_REQUEST_PARAMETER`.
  - **Ignored and logged:** `brandId`, `notification`, `emailSettings`,
    `eventNotification` in a `PUT` of an envelope or its documents (a
    create reads it, D-0171) and `envelopeIdStamping` (until Plan 1.4b). The log names the field, never its value, once per account
    and field in each process. A process remembers at most 10 000 such
    pairs; after that it logs no new ones.
  - **Looked at and ignored.** Leaving these out changes none of the three:
    `authoritativeCopy`, `allowMarkup`, `enableWetSign`, `canSignOffline`,
    `useDisclosure`, `display`, `htmlDefinition`, `includeInDownload`,
    `signatureInfo`, `embeddedRecipientStartURL`,
    `additionalNotifications`, `phoneNumber` and `suppressEmails`.
    `signerMustAcknowledgeUseAccountDefault` names an account setting
    signxline does not have. `password` belongs to the creation of a user,
    `expireAfter` and `expireEnabled` are documented as unused, and
    `recipientAttachments` and `bulkRecipientsUri` as reserved. `firstName`, `lastName` and
    `fullName` do not replace `name`, which the documentation requires. No
    description says that a request may set `delegatedBy`, `delegatedTo`,
    `isSignatureProviderEnvelope`, `documentTemplateId`
    or `bulkSendV2Recipient`.
  - **Ignored without a log:** tabs (until Plan 1.4b) and unknown fields;
    `include` values other than `recipients`, `documents` and
    `custom_fields`; `customFields` in a `PUT` of an envelope, and its
    `advanced_update` and `recycle_on_void`; `resend_envelope` and
    `combine_same_order_recipients` on recipients, and the other query
    parameters of the create, recipient and document operations, among them
    `change_routing_order`, `merge_roles_on_draft`, `offline_signing`,
    `encrypt`, `watermark` and `show_changes` (but `certificate=true` on a
    download is refused with `NOT_IMPLEMENTED_IN_THIS_RELEASE` until
    Plan 1.6); the filters of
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
    `REQUEST_TOO_LARGE` and `NOT_IMPLEMENTED_IN_THIS_RELEASE`. The matrix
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
    is `ENVELOPE_INVALID_STATUS`, not the documented
    `RECIPIENT_UPDATE_FAILED`. No operation of Plan 1.3 lets a recipient
    act, so no client can meet this yet; Plan 1.5, which does, has to
    settle it.
- **Rationale:** Documented codes are used with their documented meaning.
  An added code says what is wrong more exactly than a documented code
  bent to another meaning would.

## D-0007: JWT header alg alias for RS256

- **Status:** Proposed by Plan 1.2's brief ("Decisions needed"), not
  confirmed, and not built. The public documentation does not mention the
  alias, and CLEAN_ROOM ("Confirm before building") asks for behaviour
  learned only from SDK code to be confirmed before it is built. The
  maintainer was asked on #3 (2026-12-16); while that waits, the
  contributor's ruling of 2026-12-16 lets Plan 1.2 go ahead without the
  alias (Decision). The pull request says so and that #3 is open.
  **The maintainer decided on 2026-12-23 to accept the alias. Plan 1.8 builds
  it and rewrites this entry.**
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
- **Decision:** The JWT grant accepts only the header `alg` `RS256`. The
  C# URI is refused with `invalid_grant`, as are `none` and every other
  value. The alias can be added if the maintainer confirms it.
- **Rationale:** The alias was seen only in the C# SDK's traffic, so
  CLEAN_ROOM asks for confirmation before it is built. The cost is known:
  until then, the C# SDK's JWT grant is refused, as Spike D showed it
  sends the URI. The alias would be the same algorithm, so adding it later
  widens acceptance only slightly.

## D-0008: JWT grant: impersonation not required in the request; consent, assertion and token lifetimes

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
  registered URIs. In every other case it shows a plain "signed out" page.
  The variant that sends the browser on to the sign-in page is not
  offered in sub-project 1.
- **Rationale:** Documented clients that use `logout_redirect` work, and
  logout can never redirect to an address the client did not register.

## D-0128: Rate limits per process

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
- **Rationale:** No shared store is needed in sub-project 1. Several API
  processes multiply the limit by their number, which the operations guide
  says.

## D-0129: The bearer check reads the store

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
  admins. For every other caller it does not exist: a read or a write by ID
  is `ENVELOPE_DOES_NOT_EXIST`, and a list leaves the envelope out without
  a trace, also in its count. A caller who names an account they do not
  belong to gets `401` `USER_AUTHENTICATION_FAILED` before any envelope is
  looked up. The filter is
  part of the SQL query. A recipient has no access through the REST API.
- **Rationale:** The narrowest reading of the documentation that still lets
  an account manage its envelopes. Sharing can widen it later; narrowing it
  later would break clients.

## D-0131: The REST API needs the `signature` scope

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
    once, without `resend_envelope`. No email is sent before Plan 1.5,
    which has to settle when it goes out.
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

- **Status:** Decided (Plan 1.3).
- **Context:** A sender may protect a recipient with an `accessCode`.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/reference/envelopes/enveloperecipients/create/`
  and `…/update/`, read 2026-12-20: they describe `accessCode` as an input
  of at most 50 characters and do not say whether a response returns it.
- **Decision:** The code is stored as an argon2id hash. Where one is set, a
  response says `"accessCode": "[omitted]"`. In a `PUT` that text keeps the
  stored code, so a client may send back what it read; on a new recipient
  it is `INVALID_REQUEST_PARAMETER`. An empty `accessCode` in a `PUT`
  removes the stored code. The documented length is not checked. The code
  is in no log, error or audit event.
- **Rationale:** The code is a secret like a password: the server only needs
  to check it.

## D-0135: Custom fields: when they change, IDs and names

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

## D-0136: Four system folders, named by their type

- **Status:** Decided (Plan 1.3).
- **Context:** Folders are needed for the recycle bin only.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/reference/folders/folders/list/` and
  `…/moveenvelopes/`, read 2026-12-20: folder types include `draft`,
  `inbox`, `sentitems` and `recyclebin`, and `recyclebin` may stand in place
  of a folder ID. The page's example shows system folders without a
  `folderId`.
- **Decision:** Every account has the folders `draft`, `inbox`, `sentitems`
  and `recyclebin`, and no others. The `folderId`, `name` and `type` of each
  are that word, read in any case. Another ID is `FOLDER_DOES_NOT_EXIST`. A
  draft is in `draft` and a sent envelope in `sentitems`; `inbox` holds only
  envelopes restored to it.
- **Rationale:** A client that uses the documented `recyclebin` works, and
  the other folders follow the same form.

## D-0137: Audit events and their hash chain

- **Status:** Decided (Plan 1.3).
- **Context:** Design §9.4 asks for an audit trail that cannot be changed
  unnoticed.
- **Sources:** developers.docusign.com
  `/docs/esign-rest-api/reference/envelopes/envelopes/listauditevents/`,
  read 2026-12-20: an event is a list `eventFields` of names and values. The
  page gives no list of names and is silent on order and retention.
- **Decision:**
  - **Fields:** `logTime`, `Source` (`API`, or `System` for the server
    itself, which nothing writes yet), `UserName`,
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
    client address.
- **Rationale:** The trail is evidence, so nothing of it is deleted, and it
  therefore holds as little personal data as it can.

## D-0138: Consumer disclosure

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

## D-0140: Coordinates confirmed, and the top of an anchor

- **Status:** Proposed. Completes D-0002 for Plan 1.4.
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

- **Status:** Proposed.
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

- **Status:** Proposed.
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

- **Status:** Proposed.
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

- **Status:** Proposed.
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

## D-0170: Connect events are effects of the state machine

- **Status:** Proposed.
- **Context:** Webhook events must match what happened to the envelope, also
  for changes that only later plans can make.
- **Sources:** Sub-project 1 design §3.3 and §11; developers.docusign.com `/platform/webhooks/connect/`,
  "JSON SIM event model", read 2026-12-22.
- **Decision:** The core state machine says which events a change causes. They
  are stored in the transaction of the change, so an event exists if and only
  if its change does. The events are `envelope-sent`, `-delivered`,
  `-completed`, `-declined`, `-voided`, and `recipient-sent`, `-delivered`,
  `-completed`, `-declined`, `-authenticationfailed`. Other names are accepted
  in a list and never fire. Upper and lower case don't matter. Of one change,
  recipients' events come before the envelope's, as the public page "Webhook
  event triggers" says of `recipient-sent` and `envelope-sent`. Until Plans 1.5 and 1.6 only `envelope-sent`,
  `recipient-sent` and `envelope-voided` can be reached over HTTP.
- **Rationale:** One place decides, and later plans need no webhook code.

## D-0171: Connect fields that are read, refused or ignored

- **Status:** Proposed. Amends D-0005 for `eventNotification`.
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
    `tabs` adds the recipients, whose tabs come with Plan 1.4b. Any other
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

- **Status:** Proposed.
- **Context:** `includeCertificateOfCompletion` asks for a document that Plan
  1.6 builds.
- **Sources:** The published spec; sub-project 1 design §11.
- **Decision:** The field is stored and answered; the certificate is left out
  of messages until Plan 1.6.
- **Rationale:** The rest of the message is still useful, and no envelope can
  be completed before then.

## D-0173: HMAC keys

- **Status:** Proposed. The maintainer chose the response bodies on 2026-12-23.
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
  - `includeHMAC` without a key sends unsigned and logs a warning. A key that
    cannot be read fails the attempt instead.
  - Any sender can ask for signatures in an `eventNotification`, as the field
    is documented, so a valid signature proves that signxline made a message
    for this account, not for this receiver. A receiver should also check
    `configurationId`, which those messages lack.
- **Rationale:** Two keys are enough to change one without a gap.

## D-0174: `configurationId` of an envelope's own webhook

- **Status:** Proposed.
- **Context:** Messages name their configuration, and an `eventNotification`
  has none.
- **Sources:** The JSON SIM page, read 2026-12-22.
- **Decision:** `configurationId` is left out of those messages.
- **Rationale:** An invented ID could be taken for a real configuration.

## D-0175: Messages that are too large

- **Status:** Proposed.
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

- **Status:** Proposed.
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

- **Status:** Proposed.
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

- **Status:** Proposed.
- **Context:** The field decides whether a failed message is tried again.
- **Sources:** The published spec, `connectCustomConfiguration`; the JSON SIM
  page, read 2026-12-22.
- **Decision:** `false` means one attempt. `true`, or no value, means the
  retries of D-0176. A failing message holds back only the later events of its
  own envelope to that receiver.
- **Rationale:** Losing events silently is the worse default.
