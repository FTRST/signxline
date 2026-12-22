# Plan 1.3 — Contract and envelopes: design

- **Item:** [#4](https://github.com/occupysaas/signxline/issues/4), brief
  [`docs/paths/plan-1.3-contract-envelopes.md`](../../paths/plan-1.3-contract-envelopes.md)
- **Sources:** [sub-project 1 design](2026-11-06-signxline-sp1-core-api-design.md)
  §2.2, §2.3, §4, §6, §7, §13, §14, §16 and §17; [breakdown §2](2026-11-06-signxline-breakdown-estimates.md);
  the [Plan 1.2 design](2026-12-15-signxline-plan-1.2-oauth-accounts-design.md) §9
  and the code merged up to upstream `main` at `a2dbb4f`; DocuSign's
  MIT-licensed `esignature.rest.swagger-v2.1.json` at
  `docusign/OpenAPI-Specifications` commit
  `858a3ae59b0edbc8beea4fa3a6d7fe803833dd68`; the public error-code pages
  of the eSignature REST documentation
  (`developers.docusign.com/docs/esign-rest-api/esign101/error-codes/` and
  its "troubleshooting common errors" page).
- **Decision IDs:** D-0004, D-0005, D-0006 (reserved by design §16) and
  D-0130 to D-0139.
- **How this was written:** without the Superpowers plugin. The spec was
  written and reviewed by hand on Claude Opus 5.5, as CONTRIBUTING §3 asks
  for the model and effort; the pull request says so.

## 1. Goal

After this plan an SDK holding a Plan 1.2 token can create, send, read,
list, void, delete and restore envelopes, manage their recipients,
documents and custom fields, read their audit events and manage the
account's consumer disclosure, through the operations of §6, with
responses that match a committed contract.

**Done when:**

1. `api/esignature.yaml` holds exactly the operations of §6, extracted from
   the pinned MIT spec by a committed tool, each with `x-source`; a test
   fails when a route has no operation in it or an operation no route.
2. Every handler response in the HTTP tests is checked against that
   contract (design §15.1, "Contract").
3. The isolation suite of Plan 1.2 covers every operation of §6, each
   refusal paired with the same call that succeeds with the right token:
   another account's path (`401` `USER_AUTHENTICATION_FAILED`); the
   caller's own path with another account's envelope, and a non-admin
   who is not the sender (`ENVELOPE_DOES_NOT_EXIST`); a non-admin writing
   the disclosure (`USER_LACKS_PERMISSIONS`); a token without `signature`
   (`401`). Account-level reads (`GET /`, `GET /folders`, disclosure
   reads) succeed for any member.
4. The four SDKs (Node, Python, Java, C#) run, by hand as §10 "SDK smoke"
   says, the calls of conformance scenarios 3 to 7, 12 and 13 (design
   §1.1) that need no tab, signing, conversion or download of later
   plans, with PDF documents only; the pull request records the run.
5. `make lint`, `make deny`, `make test`, `make test-pg` and
   `scripts/check-migrations.sh upstream/main HEAD` pass, and `storetest`
   covers every new store method on both drivers.

## 2. Non-goals

- Everything the brief lists as out of scope: tabs, anchors, pages and
  page images (1.4a, 1.4b); signing pages and email (1.5); completion,
  sealing and the `combined`, `archive` and `certificate` downloads (1.6);
  Connect and document conversion (1.7).
- **Operations of design §2.2 that belong to those plans:** recipient and
  document tabs, pages and page images, `form_data`, `views/recipient` and
  the `connect` operations. The extraction tool (§5) takes them in when
  their plan adds them.
- **Preparation beyond a format check.** Design §6.2's preparation
  (conversion, page sizes, anchors) needs the render worker (1.4b) and the
  sidecar (1.7). This plan gives it one hook (§8.4) and a first
  implementation that only checks the PDF header.
- **Transitions caused by recipients:** `delivered`, `completed` and
  `declined` are in the state machine (§8.1) and its unit tests, but no
  operation of this plan reaches them; 1.5 and 1.6 do.
- **Purge of anything but drafts,** and the purge operations of the
  documents API.

**Anti-goals** (a failure even if every test passes):

- An envelope, document, recipient, custom field, audit event or disclosure
  of one account readable or changeable with another account's token.
- An audit event that can be changed or deleted.
- A document's bytes, `documentBase64` or an access code in a log line, an
  error message or `Debug` output.
- An envelope committed half-made: documents without their envelope,
  a `sent` envelope whose first recipients are not active.

## 3. Approaches considered

1. **Hand-written handlers and types, checked against an extracted
   contract (chosen).** The SDKs depend on exact field names and on the
   way DocuSign sends numbers as strings; hand-written `serde` types for
   the operations in scope stay small and readable, and the contract test
   (§10) catches every field the types emit that the spec does not have.
2. **Generating Rust types from the spec.** The swagger file has about
   700 definitions with no `required` lists, so generated types would be
   all `Option`, far larger than what is implemented, and would still need
   hand-written validation. Design §20 leaves this to the builder; this
   plan takes option 1.
3. **Serving the full spec and answering unimplemented operations
   generically.** Rejected: the contract file must say what signxline
   implements (roadmap §5.4, `x-source`).

## 4. Crates and layout

- **`api/` (new).**
  - `api/operations.yaml`: the list the tool reads, one entry per
    operation of §6 with its `operationId` and the public reference page it
    was checked against.
  - `api/esignature.yaml`: the generated contract.
  - `api/README.md`: how to regenerate it.
- **`crates/signxline-apitool` (new, not shipped).** A small binary:
  `extract` reads the pinned spec file and `api/operations.yaml` and
  writes `api/esignature.yaml` (§5); `check` compares the two and is run
  by a test. It is a workspace member so that `make lint` covers it.
  Nothing goes under `scripts/`.
- **`crates/signxline-api` (new).** The `/restapi/v2.1` router, the
  handlers, the request and response types, the error model (§7) and the
  document intake (§8.3). It depends on `signxline-core`,
  `signxline-store` and `signxline-oauth` (for `AccountGuard`), never on
  `apps/signxline`.
- **`crates/signxline-core`.** New ID types (`EnvelopeId`, `RecipientIdGuid`), the caller-supplied ID checks of design §4, the
  envelope and recipient state machine and routing (§8.1), the folder
  rules (§8.5) and the audit hash chain (§8.6). No I/O.
- **`crates/signxline-store`.** The tables of §9, their `Tx` methods,
  `storetest` cases, and the purge job's store side.
- **`apps/signxline`.** Configuration (§9.3), merging the API router into
  `serve` behind the REST host check, and registering the purge job
  handler with the worker pool.

## 5. The contract and its tool

- **Input:** the pinned spec file is fetched by `make api` (a new Makefile
  target) into a git-ignored cache at the pinned commit (see Sources) and checked
  against a SHA-256 recorded in `api/README.md`; it is never committed
  whole. The commit is also recorded in `NOTICE` beside entry 1.
- **Output:** for each operation in `api/operations.yaml`, its path and
  method object copied from the spec, plus every definition it references,
  transitively, and nothing else. Descriptions are dropped (our files
  carry no DocuSign prose beyond names and schemas, which the MIT licence
  covers). Kept: paths, methods, `operationId`, parameters (name, `in`,
  type, `format`, `required`, `enum`, `schema`, `items`,
  `collectionFormat`), responses' status codes and schemas, and in
  schemas only `type`, `format`, `items`, `properties`, `$ref`,
  `additionalProperties` and `enum`. Everything else (`description`,
  `summary`, `title`, examples, `x-ds-*` and other extensions) is
  dropped, and `check` fails on any other key. The file starts with the
  MIT copyright and licence notice of the source repository, as
  CLEAN_ROOM "Write our own code" asks for adapted material. Each
  operation gains
  `x-source: {docs: <reference URL>, spec: {repository, file, commit}}`;
  an operation that also needed SDK code to understand names that code
  too (CLEAN_ROOM "Record provenance").
- **Format:** YAML, written with an existing YAML crate if `Cargo.lock`
  holds one that passes `make deny` (`serde_norway` and `serde_yaml` are
  there today through other crates); otherwise the plan names the crate
  under the standing yes for crates.
- **Checks without the network:** a test builds the API router, lists its
  routes, and fails unless they and the operations in
  `api/esignature.yaml` are the same set. `signxline-apitool check`
  confirms that the committed file is what `extract` writes; it needs the
  cache, so it runs in `make api-check` and by hand before a commit that
  changes `api/`, not in `make test`.

## 6. Operations

All under `/restapi/v2.1/accounts/{accountId}`, behind the bearer check
and `AccountGuard` of Plan 1.2 §9.

| Area | Operations (their `operationId`s are in `api/operations.yaml`) |
|---|---|
| Account | `GET /` (`Accounts_GetAccount`, minimal fields: `accountIdGuid`, `accountName`, `createdDate`) |
| Envelopes | `POST /envelopes`, `GET /envelopes` (`listStatusChanges`), `GET /envelopes/{envelopeId}`, `PUT /envelopes/{envelopeId}`, `PUT /envelopes/status` |
| Recipients | `GET`, `POST`, `PUT`, `DELETE /envelopes/{envelopeId}/recipients`; `DELETE …/recipients/{recipientId}` |
| Documents | `GET /envelopes/{envelopeId}/documents`; `GET …/documents/{documentId}`; `PUT …/documents`; `PUT …/documents/{documentId}`; `DELETE …/documents` |
| Custom fields | `GET`, `POST`, `PUT`, `DELETE /envelopes/{envelopeId}/custom_fields` |
| Folders | `GET /folders`, `GET /folders/{folderId}`, `PUT /folders/{folderId}` |
| Audit | `GET /envelopes/{envelopeId}/audit_events` |
| Consumer disclosure | `GET /consumer_disclosure`, `GET` and `PUT /consumer_disclosure/{langCode}`, `GET …/recipients/{recipientId}/consumer_disclosure` and `…/consumer_disclosure/{langCode}` |

Twenty-nine operations. `GET …/documents/{documentId}` with `combined`,
`archive`, `certificate` or `certificate=true` answers the error of §7.2
row "not in this release" until Plan 1.6 replaces it.

## 7. Error model

### 7.1 Shape

Every error that carries a code has the body
`{"errorCode": "<CODE>", "message": "<text>"}`, the `errorDetails` shape
of the spec, with `Content-Type: application/json`. The `message` is
signxline's own wording and never contains a request value other than
an ID the caller sent. Statuses, as the public error-code page lists
them:

- `400` for every other request and state error with a code (the
  page's general case);
- `403` `USER_LACKS_PERMISSIONS` for a member without the role an
  operation needs, as the public page lists 403 for forbidden;
- `415` `INVALID_REQUEST_BODY` for a body that is neither JSON nor
  `multipart/form-data` where one is expected (and `application/pdf`
  or `application/octet-stream` for the binary document `PUT`);
- `401` `USER_AUTHENTICATION_FAILED` for the bearer and account failures
  of Plan 1.2 §9 (`AuthError::UserAuthenticationFailed`); a missing or
  invalid token keeps Plan 1.2's empty `401` with its challenge;
- `404` with `RESOURCE_NOT_FOUND` for a path under `/restapi` that no
  operation matches, and `405` for a known path with another method;
- `413` for a body over the limits of §9.3 (code of §7.2);
- `500` with no detail for a server fault (the log has the request ID).

Multi-item operations (recipients, documents, custom fields) answer
`200`/`201` with an `errorDetails` on each failed item where the spec's
response type carries one, as the error-code page describes, and fail the
whole call only for errors that are not about one item (D-0006).

### 7.2 Codes

Codes the public pages list, used with the meaning those pages give:
`ENVELOPE_DOES_NOT_EXIST`, `ENVELOPE_INVALID_STATUS`,
`ENVELOPE_CANNOT_VOID_INVALID_STATE`, `INVALID_REQUEST_PARAMETER`,
`INVALID_RECIPIENT_ID`, `INVALID_EMAIL_ADDRESS_FOR_RECIPIENT`,
`ENVELOPE_HAS_DUPLICATE_RECIPIENTS`, `DOCUMENT_DOES_NOT_EXIST`,
`DOCUMENT_UPLOAD_NOT_ALLOWED`, `UNKNOWN_ENVELOPE_RECIPIENT`,
`NO_DOCUMENT_RECEIVED`, `UNABLE_TO_LOAD_DOCUMENT`,
`PDF_VALIDATION_FAILED`, `USER_AUTHENTICATION_FAILED`,
`USER_LACKS_PERMISSIONS`, `RESOURCE_NOT_FOUND`.

Codes the pages do not list, signxline's own and logged in D-0006, each
in the matrix:

| Code | When |
|---|---|
| `INVALID_REQUEST_BODY` | the body is not valid JSON or multipart, or a field has the wrong type; `415` for a wrong `Content-Type` |
| `VOIDED_REASON_REQUIRED` | a void without a non-empty `voidedReason` |
| `DUPLICATE_DOCUMENT_ID` | a `documentId` used twice in one envelope (a repeated `recipientId` is `ENVELOPE_HAS_DUPLICATE_RECIPIENTS`) |
| `ENVELOPE_IS_INCOMPLETE` | a send with no document or no recipient that can act |
| `FOLDER_DOES_NOT_EXIST` | an unknown `folderId` |
| `CUSTOM_FIELD_DOES_NOT_EXIST` | an update or delete of an unknown `fieldId` |
| `UNSUPPORTED_FILE_TYPE` | a non-PDF document while no converter exists (design §7) |
| `REQUEST_TOO_LARGE` | a document or envelope over the limits (`413`) |
| `NOT_IMPLEMENTED_IN_THIS_RELEASE` | `combined`, `archive`, `certificate` until 1.6; a documented field whose omission would change what is signed (D-0005) |

Every code is one variant of one Rust enum in `signxline-api`, with its
status; a unit test lists them, and the matrix row lists ours.

### 7.3 Who sees what

- The account comes from the path, checked by `AccountGuard`.
- An envelope is visible to its sender and to the account's admins
  (membership role `admin`). To anyone else in the account, and to every
  other account, it does not exist: `ENVELOPE_DOES_NOT_EXIST` (as the
  error page says for a caller who is neither sender nor recipient).
  D-0130.
- Every list and every read by ID filters the same way: `listStatusChanges`,
  `PUT /envelopes/status`, `GET /folders/{id}`, audit events and the
  recipient disclosure forms. An ID the caller may not see is left out of
  a list silently. The store's list queries take the caller's user ID and
  role, so the filter is in the SQL, not after it.
- Writing the consumer disclosure needs `admin`; others get
  `USER_LACKS_PERMISSIONS`.
- A token without the `signature` scope gets `401`
  `USER_AUTHENTICATION_FAILED` on every operation (D-0131).
- `/restapi/*` answers only on a host in `hosts.rest`; elsewhere `404`
  with an empty body, like D-0120 for OAuth (D-0132). `hosts.rest` may
  not be empty for `serve` (the check Plan 1.2 put in `config.rs` stays).

## 8. Behaviour

### 8.1 States and routing (core)

A pure state machine in `signxline-core` takes the envelope, its
recipients, an action and the time, and returns the new state plus a list
of effects (audit events; later plans add email and Connect effects that
the store turns into jobs in the same transaction, design §3.3).

- Envelope: `created → sent → delivered → completed`, `sent|delivered →
  voided`, `sent|delivered → declined`, exactly design §6.1.
- Recipient: `created → sent → delivered → completed | declined`; a
  certified-delivery recipient completes on view; a carbon copy is
  `completed` when the envelope completes.
- Routing: the lowest `routingOrder` with a recipient who can act (a
  signer or certified delivery) and has not completed is current; all
  recipients of that order are activated together. A carbon copy cannot
  act, so it never holds an order open: it is activated (`sent`) once its
  order is reached and completes with the envelope (D-0133). A recipient
  with no `routingOrder` gets 1. `currentRoutingOrder` is reported.
  Only recipients of the current order or below are `sent`: when an
  added or changed recipient lowers the current order, every `sent`
  recipient above it that has not acted goes back to `created` (its sent
  time cleared) until routing reaches it again; such an add or change is
  refused (`ENVELOPE_INVALID_STATUS`) while a `delivered` recipient who
  can act is above the new order. The refusal covers any recipient added
  or changed to such an order, a carbon copy included, and a change that
  keeps a recipient's order there (D-0133).
- Actions of this plan: send, void, resend, add, change and remove a
  recipient. Each is checked against design §6.1 "Correction": after the
  send, only recipients still `created` or `sent` may change or go;
  others answer `ENVELOPE_INVALID_STATUS`. Design §6.1 names adding and
  updating unacted recipients; this plan also allows removing them,
  because the documented `DELETE …/recipients` exists for that, and logs
  the widening in D-0133. Adding a recipient at or below
  the current order on a sent envelope activates it at once. Removing the
  last recipient who can act is refused with `ENVELOPE_IS_INCOMPLETE`
  (D-0133).
- Every write to an envelope or its children (state change, recipient,
  document or custom-field edit, folder move) is a compare-and-set on the
  envelope's `version` in the same transaction as its audit event, so two
  concurrent writes cannot both win and the audit chain cannot fork. The
  loser is rolled back and retried from a fresh read, up to ten runs in all
  (two for a send, which prepares again); then it answers
  `ENVELOPE_INVALID_STATUS` (D-0137). `(envelope, seq)`
  is unique.

### 8.2 Envelopes

- **Create** (`POST /envelopes`): JSON, or `multipart/form-data` whose
  first part is the JSON definition and whose other parts are documents
  named by `documentId` in their `Content-Disposition` (design §2.3).
  `status` is `created` (default) or `sent`; anything else is
  `INVALID_REQUEST_PARAMETER`. Recognised fields: design §2.3 "Envelope
  fields" minus `eventNotification` and `envelopeIdStamping`, which are
  accepted and ignored until 1.7 and 1.4b (matrix). The response is
  `envelopeSummary` (`envelopeId`, `status`, `statusDateTime`, `uri`).
- **With `status=sent`** the send of §8.1 and the preparation of §8.4 run
  before the one commit; a failure commits nothing.
- **Get:** `envelope` with the summary fields, the status timestamps,
  `currentRoutingOrder`, `purgeState`, `voidedReason`, and the URIs of
  its sub-resources. `include=recipients,documents,custom_fields` embeds
  those; other `include` values are ignored (D-0005).
- **List** (`listStatusChanges`): needs `from_date`, `envelope_ids` or
  `folder_ids`, else `INVALID_REQUEST_PARAMETER`. Filters: `from_date`
  and `to_date` on the last status change, `status` (comma list, with
  `any`), `envelope_ids`, `folder_ids`, `count` (default 100, at most
  1000) and `start_position`; `include` as for get. Ordered by last status
  change, then ID. Envelopes in `recyclebin` are listed only when
  `folder_ids` names it (D-0004).
- **Update** (`PUT /envelopes/{id}`): `status=sent` sends a draft;
  `status=voided` with a non-empty `voidedReason` voids a `sent` or
  `delivered` envelope (an empty reason is `VOIDED_REASON_REQUIRED`,
  another state `ENVELOPE_CANNOT_VOID_INVALID_STATE`);
  `resend_envelope=true` re-activates the current recipients (an audit
  event only until 1.5 sends mail); on a draft, `emailSubject` and
  `emailBlurb` change. The response is `envelopeUpdateSummary`.
- **Status of many** (`PUT /envelopes/status`): the list of §8.2 for the
  IDs in the body's `envelopeIds` when `envelope_ids=request_body`.

### 8.3 Recipients, documents, custom fields

- **Recipients:** `signers`, `carbonCopies`, `certifiedDeliveries` with
  the fields of design §2.3. `recipientId` is the caller's (design §4:
  a positive integer as a string, checked) and unique in the envelope;
  `recipientIdGuid` is ours. Email is required and checked for shape
  (`INVALID_EMAIL_ADDRESS_FOR_RECIPIENT`); `name` is required.
  `accessCode` is stored as an argon2id hash and never returned; the
  response says `accessCode: "[omitted]"` when one is set (D-0134).
  `requireIdLookup=true` and `allowReassign=true` are refused with
  `INVALID_REQUEST_PARAMETER` (design §2.3 allows only `false`). Tabs sent
  with a recipient are accepted and ignored until 1.4b (matrix row).
- **Documents:** `documentBase64` or a multipart part; `documentId`
  checked as for recipients and unique in the envelope; `name`, `order`
  (default: position), `fileExtension` (default from `name`
  when that ends in a known extension, else `pdf`). A PDF (by
  extension and by its `%PDF-` header) is stored as a blob of its
  account (Plan 1.1 `Blobs`), with its SHA-256; any other type is
  `UNSUPPORTED_FILE_TYPE` until 1.7. Adding, replacing and deleting
  documents is allowed on drafts only (`DOCUMENT_UPLOAD_NOT_ALLOWED`
  otherwise). `GET …/documents/{id}` returns the stored bytes as
  `application/pdf` with `Content-Disposition: attachment`,
  `X-Content-Type-Options: nosniff` and `Content-Security-Policy:
  sandbox; default-src 'none'`: the bytes are the caller's and had only
  a header check. `transformPdfFields` is stored for 1.4b.
- **Custom fields:** `textCustomFields` and `listCustomFields` with
  `fieldId` (ours when absent), `name` (unique per envelope), `value`,
  `show`, `required`, `listItems`. They may change until the envelope is
  `completed`, `declined` or `voided` (D-0135).
- **Limits:** 25 MB per document and 100 MB per envelope after base64
  decoding (design §13), configurable; the request body limit is derived
  from them, and every limit is checked before any blob is written. Over
  a limit: `413` `REQUEST_TOO_LARGE`, nothing stored.
- **Blobs and rollback:** `Blobs::put` writes the object before the
  transaction commits (Plan 1.1). When the transaction does not commit,
  the handler deletes the objects it put, as a best effort; a sweep job
  deletes objects older than a day whose key has the form
  `<accountId>/<blobId>` (two valid GUIDs) and that have no `blob` row,
  and nothing else (a list method is added to `Blobs` for it), so a crash
  between the two leaves nothing for long. The sweep is off unless
  `sweep_orphans` is set, and skips accounts this database does not have: a
  shared store, or a database restored from an older backup, would otherwise
  lose live documents.

### 8.4 Preparation hook

A `Preparer` trait in `signxline-api` takes the stored documents of an
envelope and returns, per document, either a prepared record (page count
and sizes, later anchors) or an error code and `documentId`. This plan's
implementation checks the PDF header and returns no pages; 1.4b replaces
it with the render worker, 1.7 adds conversion. It runs inline on every
send, within the budget of design §6.2, and on a draft only when it is
sent, so the background `prepare_envelope` job and the sticky
`preparation_error` of design §6.2 come with 1.4b, when preparation can
fail for more than the header.

### 8.5 Folders and the recycle bin (D-0004, D-0136)

- Each account has the four system folders of design §6.1; their
  `folderId` is their name (`draft`, `inbox`, `sentitems`, `recyclebin`),
  and `GET /folders` lists them with `name`, `type` and `uri`. There are
  no user folders.
- An envelope's folder: `draft` while `created`, `sentitems` once sent,
  `recyclebin` once moved there. `inbox` holds only envelopes restored to
  it: account users do not receive envelopes in sub-project 1.
- `GET /folders/{id}` lists the visible envelopes (§7.3) of that folder as
  `folderItem_v2`, with `start_position` and `count` as for the list.
- `PUT /folders/{id}` with `envelopeIds` moves each visible envelope:
  - to `recyclebin`: a draft gets `deleted_at` set and is purged after the
    retention (30 days default, configurable); a `sent` or `delivered`
    envelope is voided first, with the reason "Deleted by sender"; any
    other is only hidden;
  - from `recyclebin` to `sentitems` or `inbox`: restored, unless purged
    (`ENVELOPE_DOES_NOT_EXIST`); a draft always returns to `draft`; a
    voided envelope stays voided;
  - to `draft`: refused (`INVALID_REQUEST_PARAMETER`).
- A draft in the bin is read-only: sending it, or changing its
  documents, recipients or custom fields, answers
  `ENVELOPE_INVALID_STATUS` until it is restored.
- The move to the bin sets `deleted_at`; a restore clears it. The purge
  is a job (`purge_envelope`, Plan 1.1 queue) enqueued in the move's
  transaction with `run_at` at `deleted_at` plus the retention and no
  `dedupe_key` (a delete, restore and delete again enqueues a second job
  rather than colliding with the first). It purges only if the envelope
  is still a draft in the bin and `deleted_at` plus the retention is not
  after now, so an earlier job of a later deletion is a no-op; that
  condition is part of the `DELETE` statement itself, so a restore that
  commits first wins, and `storetest` covers a restore racing a purge. It deletes
  the rows first, in one transaction, then the blob objects (deleting is
  idempotent; the sweep of §8.3 catches a crash between them).

### 8.6 Audit events (D-0137)

- Every state change and every change of recipients, documents or custom
  fields appends one event in the same transaction: envelope, `seq`, time,
  actor (user ID and name, or `system`), action, details (JSON without
  document bytes or access codes), the client address, `prev_hash` and
  `hash` = SHA-256 over `prev_hash` and the canonical JSON of the rest.
- `audit_event` rows are never updated or deleted, the purge included:
  they carry the account and envelope IDs but no foreign key to
  `envelope`, so a purged draft's events stay (they hold no document
  bytes, and nothing can read them through the API once the envelope is
  gone). Their details name recipients and documents by ID only, never
  by name or email, and never carry free text such as a void reason
  (which stays on the envelope); the actor's name and the client address are kept,
  a retention choice stated in D-0137 and the matrix. Triggers on both drivers refuse `UPDATE` and `DELETE`, and
  `storetest` proves it. Design §9.4 asks PostgreSQL to withhold the
  rights from the application role; signxline runs its migrations with
  the same role that owns the table, which a `REVOKE` cannot bind, so the
  trigger is used on PostgreSQL too (D-0137).
- `GET …/audit_events` returns `auditEvents`, each a list of
  `eventFields` name and value pairs: `logTime`, `Source`, `UserName`,
  `UserId`, `Action`, `Message`, `EnvelopeStatus`, `ClientIPAddress`.

### 8.7 Consumer disclosure (D-0138)

- One disclosure per account and language, stored as the
  `consumerDisclosure` fields signxline supports (company name and phone,
  the withdraw and copy-request fields, `esignAgreement`, `esignText`,
  `mustAgreeToEsign`, `enableEsign`); unknown fields are ignored.
- An account without one gets signxline's own placeholder text in
  English (design §16, original wording), with `languageCode` `en`.
- `GET /consumer_disclosure` and `GET /{langCode}` return the language
  asked for, or the account's `en` disclosure when that language has none.
  `PUT /{langCode}` (admin) stores it. `langCode` is a two-letter code or
  a two-letter code, a hyphen and a region (`zh_CN` style also accepted);
  else `INVALID_REQUEST_PARAMETER`.
- The recipient forms return the account's disclosure in the language
  asked for, after checking the envelope and recipient as §7.3 says.
- `esignText` and the other text fields are stored as given; the signing
  page (1.5) must render them as text, not markup. The matrix says so.

### 8.8 Ignored and refused fields (D-0005)

- Unrecognised fields are accepted and ignored (design §2.3).
- Documented fields outside sub-project 1 that only change presentation
  or notification (`brandId`, `notification`, `emailSettings`, …) are
  ignored and logged once per account and field name.
- Documented fields whose omission would change what is signed or who
  signs (`templateId`, `templateRoles`, `compositeTemplates`,
  `inPersonSigners`, `editors`, `agents`, `intermediaries`, `witnesses`,
  `notaries`, `signingGroupId` on a recipient) are refused with
  `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming the field, rather than
  silently sending a different envelope.

## 9. Data

### 9.1 Tables

One new migration, numbered at merge time (CONTRIBUTING "Migration
numbers"), the same in both folders:

- `envelope`: id, account, sender user, status, version, folder,
  `deleted_at`, the status timestamps, last status change, email subject and
  blurb, `current_routing_order`, void reason, purge state,
  `transform_pdf_fields`.
- `document`: envelope, caller `document_id`, order, name, file
  extension, source blob, size, SHA-256; the page columns of design §4
  come with 1.4b.
- `recipient`: envelope, caller `recipient_id`, GUID, type, routing
  order, name, email, `client_user_id`, access-code hash, note, email
  notification subject and body, status and its timestamps; the signing
  columns of design §4 come with 1.5.
- `custom_field`: envelope, `field_id`, kind, name, value, show,
  required, list items.
- `audit_event`: as §8.6, with its triggers, unique on envelope and
  `seq`, and no foreign key to `envelope`.
- `consumer_disclosure`: account, language, the fields of §8.7.
- Indexes for the list filters: account plus last status change, account
  plus folder.

### 9.2 Store methods

`Tx` methods for each table, account-scoped in their signatures (every
read takes the account ID and filters by it), and the compare-and-set
update of §8.1. Each has `storetest` cases on both drivers; the audit
triggers and the concurrent-send case run on both.

### 9.3 Configuration

A new `api` section (or fields under `limits`, the plan decides):
`document_max_bytes` (25 MB), `envelope_max_bytes` (100 MB),
`draft_retention_days` (30), `send_budget_secs` (30, plus 20 per
non-PDF document once 1.7 converts, capped at 120), `sweep_orphans` (false).

## 10. Testing

- **Unit (core):** every state transition, allowed and refused; routing
  with mixed orders and types; the correction rules; ID checks; folder
  moves; the audit hash chain.
- **Store:** `storetest` for every new method, the triggers, the
  compare-and-set under two connections (two sends, and two concurrent
  custom-field edits), the purge (including delete, restore, delete
  again), and the blob sweep.
- **HTTP:** the router in-process, each operation's success and each error
  code it can return; JSON and multipart create; limits; ignored and
  refused fields.
- **Contract:** each HTTP test's JSON response is checked against its
  operation's response schema in `api/esignature.yaml`: every property
  the response has must be declared there with a matching type. A small
  checker over the swagger 2.0 subset the file uses (`type`, `properties`,
  `items`, `$ref`); no schema library.
- **Isolation:** Plan 1.2's suite gains every operation of §6, with
  another account's token, a non-admin non-sender of the same account,
  and a token without `signature`, each paired with a success.
- **Logs:** a test captures the logs of a create with a document and an
  access code and fails if the document bytes, its base64 or the code
  appear.
- **SDK smoke:** `spikes/sdk-smoke` (Plan 1.2) gains, per SDK: create a
  draft with a PDF, send it, get it, list status changes from a date,
  list recipients, documents and custom fields, move it to the recycle
  bin and back. Run by hand as in Plan 1.2; pulling any image beyond
  those already allowed needs the maintainer's or Director's word first.

## 11. Delivery

One pull request, `Closes #4` (AGENTS.md "Other rules"), its work split
into commits that each build and pass the checks: the contract tool and
`api/`; core types and the state machine; the migration and store; the
error model and router; envelopes; recipients, documents and custom
fields; folders and purge; audit events; consumer disclosure; isolation,
logs and SDK smoke; docs (decisions, matrix, README).

## 12. Dependencies

- A YAML crate already in `Cargo.lock` (§5), if one passes `make deny`.
- `axum`'s `multipart` feature (it uses `multer`, MIT) for multipart
  create.
- `argon2` (already used by Plan 1.2) for access codes.
- Every crate that becomes a direct dependency is named in the pull
  request with its licence and reason; `deny.toml` is not changed.

## 13. Decisions to log

| ID | Decision |
|---|---|
| D-0004 | Recycle bin: drafts purged after the retention, in-process envelopes voided, others hidden; drafts in the bin read-only; restore rules and listing of §8.5 and §8.2. |
| D-0005 | Ignored and refused request fields (§8.8), and ignored `include` values. |
| D-0006 | Error statuses (including `403` and `415`) and the codes signxline adds (§7.1, §7.2), and per-item errors in multi-item calls. |
| D-0130 | An envelope is visible to its sender and the account's admins only, in lists as in reads by ID. |
| D-0131 | `/restapi` needs the `signature` scope. |
| D-0132 | `/restapi` answers only on `hosts.rest` hosts. |
| D-0133 | After the send, unacted recipients may also be removed (a widening of design §6.1), but not the last one who can act; a carbon copy, which cannot act, never holds a routing order open; an add or a change that lowers the current order returns unacted `sent` recipients above it to `created`, and any add or change to an order below a `delivered` recipient who can act is refused, a carbon copy included. |
| D-0134 | Access codes are hashed and returned as `[omitted]`. |
| D-0135 | Custom fields may change until the envelope is final. |
| D-0136 | System folder IDs are their names; no user folders; `inbox` holds only restored envelopes. |
| D-0137 | The audit event fields, the hash chain, the per-envelope compare-and-set that keeps it linear, and triggers instead of withheld rights; events outlive a purge. |
| D-0138 | Consumer disclosure storage, fallback language and placeholder. |

Each entry cites what the public documentation says, or that it is
silent, as CLEAN_ROOM "Provenance" asks. D-0139 stays free.

## 14. Calls made in this document (open to change)

- Hand-written types checked against the contract, not generated ones.
- `400` for every coded error except authentication (`401`),
  permissions (`403`), unknown paths (`404`), `Content-Type` (`415`) and
  size (`413`); signxline's own codes of §7.2.
- Visibility limited to sender and admins (D-0130).
- Refusing, not ignoring, documented fields that would change what is
  signed (D-0005).
- Preparation reduced to a header check until 1.4b; no background
  preparation of drafts in this plan.
- Folder IDs as names.

## 15. Left to the builder

Physical schema and names, the module layout of `signxline-api`, the
canonical JSON used for the audit hash, message wording, and the exact
minimal account fields.
