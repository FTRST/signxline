# Compatibility Matrix

What signxline implements of the DocuSign eSignature REST API v2.1, and
where it knowingly differs. Decisions about undocumented behaviour are in
[decisions.md](decisions.md).

| Surface | Status | Notes |
|---------|--------|-------|
| Storage drivers: SQLite, PostgreSQL 15+ | Implemented | Plan 1.1. One shared test suite runs on both. Not an API surface: the storage behind every API. |
| OAuth: authorization code grant with PKCE, refresh, `/oauth/userinfo` | Implemented | Plan 1.2. Built-in users sign in with a password and, optionally, a TOTP code (enrolled by the command line, D-0125). Refresh tokens rotate; reusing one revokes its family (D-0123). |
| OAuth: JWT bearer grant (RFC 7523) | Implemented, differs | Plan 1.2. The header `alg` must be `RS256`; the C# SDK's alias URI is refused with `invalid_grant` until it is confirmed (D-0007). `impersonation` need not be in the requested scope, but the user's consent must cover it; an assertion valid for more than 7200 s is refused (D-0008). |
| OAuth: implicit grant, client credentials grant | Not offered | D-0121. `response_type=token` redirects with `unsupported_response_type`; other grant types get `unsupported_grant_type`. |
| OAuth: hosts | Differs | `/oauth/*` and `/logout` answer only on configured OAuth hosts; other hosts get `404` (D-0120). |
| OAuth: scopes | Differs | `signature`, `impersonation` and `extended` are recognised; every other scope, `openid` and `cors` included, is accepted, left out of the token and logged (D-0124). No 24-hour refresh variant for single-page apps (D-0123). |
| OAuth: `/oauth/userinfo` fields | Differs | `organization` is left out; `created` is the user's creation time in RFC 3339 with `Z`; `given_name` and `family_name` are split from `name` (D-0126). |
| OAuth: logout | Differs | Only `response_mode=logout_redirect` with a registered redirect URI redirects; otherwise a plain "signed out" page, never the sign-in page (D-0127). |
| OAuth: rate limits | Differs | Per process, on sign-in, TOTP and the token address; several processes multiply them. The hourly `/oauth/userinfo` limits are not adopted (D-0128). |
| REST: addresses and access | Implemented, differs | Plan 1.3. The 29 operations of [`api/operations.yaml`](../../api/operations.yaml), under `/restapi/v2.1/accounts/{accountId}`, on the hosts of `hosts.rest` only (D-0132). Every operation needs the `signature` scope (D-0131). An envelope is visible to its sender and the account's admins only (D-0130). |
| REST: account | Partly implemented | `GET` of the account returns `accountIdGuid`, `accountName` and `createdDate` only. |
| Envelopes: create, get, send, void, resend | Implemented, differs | Statuses `created` and `sent` on create, JSON or multipart. `resend_envelope` writes an audit event only; there is no email before Plan 1.5. The documented lengths of `emailSubject` (100) and `voidedReason` (200) are neither checked nor cut. |
| Envelopes: list | Implemented, differs | `GET /envelopes` needs `from_date`, `envelope_ids` or `folder_ids`; `transaction_ids` is not supported. It also reads `to_date` (exclusive), `status`, `count` (100 by default, at most 1000), `start_position` and `include`, and ignores other filters, so a list can hold more than such a filter asks for. The recycle bin is listed only when `folder_ids` names it (D-0004). `PUT /envelopes/status` takes only `envelope_ids=request_body`. It leaves out envelopes in the recycle bin (D-0004, D-0005). |
| Envelopes: ignored fields | Differs | Accepted without effect (D-0005): `eventNotification` until Plan 1.7; `envelopeIdStamping` and tabs until Plan 1.4b; `brandId`, `notification`, `emailSettings` and unknown fields; `include` values other than `recipients`, `documents` and `custom_fields`; `advanced_update` and `recycle_on_void`. |
| Envelopes: refused fields | Not offered | `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming the field: templates, recipient types other than signers, carbon copies and certified deliveries, signing groups, and phone, SMS, ID-check and certificate authentication of a recipient. `PUT` of an envelope refuses `recipients`, `envelopeDocuments` and `documentBase64`. `requireIdLookup` and `allowReassign` may only be false. Not refused yet, but ignored, among others: `socialAuthentications`, `excludedDocuments`, `documentVisibility`, `requireUploadSignature`, `requireSignOnPaper`, `signInEachLocation`, `workflow`, `enforceSignerVisibility` (D-0005). |
| Recipients | Implemented, differs | Recipients who have not acted may be changed or removed after the send, but not the last one who can act. `PUT` never adds a recipient, where DocuSign adds one to a draft. A recipient added at the current order becomes `sent` without `resend_envelope` (D-0133). `currentRoutingOrder` is answered inside `recipients` only. An access code is returned as `[omitted]`, and its documented length (50) is not checked (D-0134). |
| Documents | Implemented, differs | PDF only until Plan 1.7 (`UNSUPPORTED_FILE_TYPE`), changed on drafts only. Until Plan 1.4b a document is checked for its PDF header only, also when it is sent. The downloads `combined`, `archive` and `certificate` come with Plan 1.6 (`NOT_IMPLEMENTED_IN_THIS_RELEASE`). 25 MiB per document and 100 MiB per envelope by default. |
| Custom fields | Implemented | Text and list fields, until the envelope is final (D-0135). The documented length of a value is not checked. |
| Folders and recycle bin | Partly implemented | Four system folders whose IDs are their names, and no user folders. `inbox` holds only envelopes restored to it (D-0136). Deleted drafts are purged after 30 days by default. `fromFolderId`, and filters of the folder items other than paging, are ignored (D-0004, D-0005). |
| Audit events | Implemented, differs | signxline's own actions and messages. Events are kept without limit, also after a draft is purged, with the acting user's name and client address (D-0137). |
| Consumer disclosure | Implemented, differs | Stored per account and language, with a placeholder in English. The text is to be shown as text, where DocuSign's is HTML. `esignText` is stored without `custom`, `mustAgreeToEsign` as written, and `browser` is not a language code (D-0138). |
| Errors: single items | Implemented, differs | Recipients, documents and custom fields of an existing envelope report errors on the item and commit the others; a create is all or nothing. A recipient who has acted gives `ENVELOPE_INVALID_STATUS`, not `RECIPIENT_UPDATE_FAILED` (D-0006). |
| Error `INVALID_REQUEST_BODY` | signxline's own | D-0006. The body is not valid JSON or multipart, or a field has the wrong type (`400`); the `Content-Type` is wrong (`415`). |
| Error `VOIDED_REASON_REQUIRED` | signxline's own | D-0006. A void without a `voidedReason`. |
| Error `DUPLICATE_DOCUMENT_ID` | signxline's own | D-0006. A `documentId` used twice. |
| Error `ENVELOPE_IS_INCOMPLETE` | signxline's own | D-0006. A send without a document or without a recipient who can act, or the removal of the last such recipient after the send. |
| Error `FOLDER_DOES_NOT_EXIST` | signxline's own | D-0006. An unknown folder ID. |
| Error `CUSTOM_FIELD_DOES_NOT_EXIST` | signxline's own | D-0006. A change or removal of an unknown `fieldId`. |
| Error `UNSUPPORTED_FILE_TYPE` | signxline's own | D-0006. A document that is not a PDF, until Plan 1.7. |
| Error `REQUEST_TOO_LARGE` | signxline's own | D-0006. A document, envelope or request body over its limit (`413`). |
| Error `NOT_IMPLEMENTED_IN_THIS_RELEASE` | signxline's own | D-0006. A refused field (D-0005), or a download that comes with Plan 1.6. |
