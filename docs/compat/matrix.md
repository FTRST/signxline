# Compatibility Matrix

What signxline implements of the DocuSign eSignature REST API v2.1, and
where it knowingly differs. Decisions about undocumented behaviour are in
[decisions.md](decisions.md).

| Surface | Status | Notes |
|---------|--------|-------|
| Storage drivers: SQLite, PostgreSQL 15+ | Implemented | Plan 1.1. One shared test suite runs on both. Not an API surface: the storage behind every API. |
| OAuth: authorization code grant with PKCE, refresh, `/oauth/userinfo` | Implemented | Plan 1.2. Built-in users sign in with a password and, optionally, a TOTP code (enrolled by the command line, D-0125), or with an OpenID Connect provider ([guide](../sign-in.md), D-0310 to D-0316). `redirect_uri` is optional in the code exchange (D-0317). A registered `http://127.0.0.1` or `http://[::1]` redirect address matches on any port (D-0460). Refresh tokens last 30 days. Rotation keeps the original expiry unless `extended` renews it for 30 days. There is no 24-hour SPA variant, and reusing one revokes its family (D-0123). |
| OAuth: JWT bearer grant (RFC 7523) | Implemented, differs | Plan 1.2. The header `alg` must be `RS256` or the C# SDK's URI for it, `http://www.w3.org/2001/04/xmldsig-more#rsa-sha256` (D-0007). `impersonation` need not be in the requested scope, but the user's consent must cover it; an assertion valid for more than 7200 s is refused (D-0008). |
| OAuth: implicit grant, client credentials grant | Not offered | D-0121. `response_type=token` redirects with `unsupported_response_type`; other grant types get `unsupported_grant_type`. |
| OAuth: revoking a refresh token, `POST /oauth/revoke` (RFC 7009) | signxline's own | DocuSign's current pages name no revocation address; a person revokes an app's consent on a profile page. The client authenticates as at `/oauth/token`; the whole login the refresh token belongs to ends. Access tokens can't be revoked and end when they expire (D-0461). |
| OAuth: hosts | Differs | `/oauth/*` and `/logout` answer only on configured OAuth hosts; other hosts get `404` (D-0120). |
| OAuth: scopes | Differs | `signature`, `impersonation` and `extended` are recognised; every other scope, `openid` and `cors` included, is accepted, left out of the token and logged once per key per process (up to 32 distinct names, truncated to 64 characters, D-0124). A recognised scope outside the allowed set gives `invalid_scope`. |
| OAuth: `/oauth/userinfo` fields | Differs | `organization` is left out; `created` is the user's creation time in RFC 3339 with `Z`; `given_name` and `family_name` are split from `name` (D-0126). |
| OAuth: logout | Differs | Only `response_mode=logout_redirect` with a registered redirect URI redirects; otherwise a plain "signed out" page, never the sign-in page (D-0127). |
| OAuth: rate limits | Differs | Per process, on sign-in, TOTP and the token address; several processes multiply them. The hourly `/oauth/userinfo` limits are not adopted (D-0128). |
| REST API: rate limits | Implemented, differs | Only for an account that the operator gives such a limit. Counted for all server processes together in the database, in fixed windows of an hour and of 30 seconds, with the published headers and codes, as `429` with `Retry-After` (D-0362, D-0367). |
| Plans, limits and suspension of an account | Partly implemented, differs | The operator sets limits for envelopes, recipients, users and storage, or suspends the account (D-0361, D-0363). `accountInformation` then has `billingPeriod*`, `seatsAllowed`, `seatsInUse`, `envelopeSendingBlocked` and `suspensionStatus`. Codes of our own: `USER_LIMIT_EXCEEDED`, `STORAGE_LIMIT_EXCEEDED`, `ACCOUNT_SUSPENDED` (D-0366). No billing plans. |
| REST: addresses and access | Implemented, differs | The 172 operations of [`api/operations.yaml`](../../api/operations.yaml), under `/restapi/v2.1/accounts/{accountId}`, on the hosts of `hosts.rest` only (D-0132). Every operation needs the `signature` scope or gets 401 `USER_AUTHENTICATION_FAILED` (D-0131). The server checks user status, active membership and API rights on each request (D-0129, D-0320). An envelope is visible to its sender, account admins and authorized agents. Acting for a principal restricts even an admin to that sender (D-0130, D-0326). Templates are visible to their owner and account admins (D-0210). |
| REST: account | Partly implemented | `GET` of the account returns `accountIdGuid`, `accountName` and `createdDate` only, and with `include_account_settings=true` also `accountSettings`. `include_trial_eligibility` is ignored. |
| Account settings: `Settings_GetSettings`, `Settings_PutSettings` | Partly implemented, differs | Enforced: `signDateFormat` (six formats), the expiry and reminders of `accountNotification`, `envelopeStampingDefaultValue`, `accessCodeFormat`, `allowBulkSend`, `inSessionEnabled` and six switches in `tabAccountSettings` (D-0351). GET shows some more that are fixed, and leaves out the rest. A PUT of anything that would have no effect is `NOT_IMPLEMENTED_IN_THIS_RELEASE` with the name of the property, and stores nothing (D-0350). Members read, admins write (D-0355). |
| `UserAuthorization_*`, `UserAuthorizations_*`, `UserAgentAuthorizations_GetAgentUserAuthorizations` | Partly implemented | The principal and admins manage and list grants. On the agent list admins see all grants matching the filters. Others see only those they issued. Use `X-DocuSign-Act-On-Behalf` with Manage, Edit or Send. No Sign, single-envelope shares or legacy shared access (D-0326, D-0327). |
| `Users_GetUsers`, `Users_PostUsers`, `Users_PutUsers`, `Users_DeleteUsers` | Partly implemented | Members see IDs, names, email and status. Admins invite, update, close and reopen memberships. See [limits and ignored parameters](decisions.md#d-0323-invitations-and-closure). |
| Account invitations | signxline’s own activation page | `/oauth/activate` accepts a single-use link for seven days. Resending replaces it. Existing users must accept too. Their invitation ID still works in that account after acceptance (D-0324). |
| `User_GetUser`, `User_PutUser` | Partly implemented | Members can read themselves and change their name. Admins can change profiles and groups. Email is fixed. |
| `Groups_GetGroups`, `Groups_PostGroups`, `Groups_PutGroups`, `Groups_DeleteGroups` | Partly implemented | Members list groups. Admins manage up to 1,000 custom groups. Everyone and Administrators have automatic membership. Groups cannot grant admin rights. |
| `Groups_GetGroupUsers`, `Groups_PutGroupUsers`, `Groups_DeleteGroupUsers` | Partly implemented | Members read. Admins change up to 500 members per request. |
| Permission profiles: `PermissionProfiles_GetPermissionProfiles`, `PermissionProfiles_PostPermissionProfiles`, `PermissionProfiles_GetPermissionProfile`, `PermissionProfiles_PutPermissionProfiles`, `PermissionProfiles_DeletePermissionProfiles` | Partly implemented | Members read. Admins manage custom profiles. Personal and group rights add up. Use `include=user_count` on the list. Add `closed_users` to count closed members. Use `metadata` on the list or a single profile. See [enforced and kept settings](profiles.md). |
| Tab settings: `TabSettings_GetTabSettings`, `TabSettings_PutSettings` | Partly implemented, differs | The same data as `tabAccountSettings`. `textTabsEnabled`, `checkboxTabsEnabled`, `radioTabsEnabled`, `listTabsEnabled`, `noteTabsEnabled` and `numericalTabsEnabled` stop adding such fields; what is there stays usable (D-0354). |
| Password rules: `AccountPasswordRules_GetAccountPasswordRules`, `AccountPasswordRules_PutAccountPasswordRules` | Implemented, differs | The strength types, length and characters, checked when the operator sets a password. No expiry, no lockout and no `questionsRequired` (D-0352). |
| Account custom fields: `AccountCustomFields_GetAccountCustomFields`, `AccountCustomFields_PostAccountCustomFields`, `AccountCustomFields_PutAccountCustomFields`, `AccountCustomFields_DeleteAccountCustomFields` | Implemented, differs | At most 100. Each new envelope gets a copy, and a required one needs a value before the send (D-0353). `apply_to_templates=true` is refused: a template gets no copies, and an envelope made from it gets them when it is created (D-0218). |
| Envelopes: create, get, send, void, resend | Implemented, differs | Statuses `created` and `sent` on create, JSON or multipart. `resend_envelope` writes an audit event and sends the invitation again to the recipients whose turn it is. An `emailBlurb` of more than the documented 10,000 characters is refused (D-0175); the documented lengths of `emailSubject` (100) and `voidedReason` (200) are neither checked nor cut. |
| Envelopes: list | Implemented, differs | `GET /envelopes` needs `from_date`, `envelope_ids` or `folder_ids`; `transaction_ids` is not supported. It also reads `to_date` (exclusive), `status`, `count` (100 by default, at most 1000), `start_position`, `include`, the sender (`user_id`, `user_filter=sender`, `email` with `user_name`), `order` and most values of `order_by` (D-0139), and ignores other filters, so a list can hold more than such a filter asks for. The recycle bin is listed only when `folder_ids` names it (D-0004). `PUT /envelopes/status` takes only `envelope_ids=request_body`. It leaves out envelopes in the recycle bin (D-0004, D-0005). |
| Brands | Partly implemented, differs | List, create, read, change and delete brands and their three logos (D-0330 to D-0334). `brandId` on an envelope or template, or the account's signing default, sets the company name, logo and four colours of mails and the signing page, and the page's links and landing pages. At most 100 brands. PNG, JPEG or GIF logos of up to 300 KB. A brand given to user groups can be chosen only by their members (D-0330). Resource files and brand export are `NOT_IMPLEMENTED_IN_THIS_RELEASE`. Brand languages are stored without effect. |
| Signing groups | Partly implemented, differs | List, create, read, change and delete groups and their members, at most 50 groups of 50 (D-0335 to D-0339). A signer, carbon copy or certified delivery takes `signingGroupId` and no email. Every member gets a link of their own, one at a time can have the envelope open, and the first to finish signs for all. A copy of a bulk list can name a group too. Not with `clientUserId`, signing in person or conditional recipients. `groupEmail` gets no mail. `allowSigningGroups` turned off refuses new uses. |
| Envelopes: ignored fields | Differs | Accepted without effect (D-0005): `eventNotification` in a `PUT` (a create reads it, D-0171); `envelopeIdStamping` in a `PUT …/documents` (a create and a draft's `PUT` store it, D-0149); `emailSettings` and unknown fields; `include` values other than `recipients`, `documents`, `custom_fields`, `tabs` and `workflow`; `advanced_update` and `recycle_on_void`. |
| Recipient document visibility | Supported | Enable `enforceSignerVisibility` at creation. Use `excludedDocuments` or draft visibility PUTs for one or all recipients. GET returns effective string flags for one recipient. Rights changes are refused. Send freezes access (D-0257). |
| SMS and phone | Implemented, differs | With a provider, send by text or by email and text, and check a phone by text or call. Recipient answers include results after the first attempt. The sender hears of a text that did not arrive (D-0340 to D-0349). |
| Envelopes: refused fields | Not offered | `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming the field: recipient types other than signers, carbon copies and certified deliveries, and unsupported ID checks and certificate authentication of a recipient. `PUT` of an envelope refuses `recipients`, `envelopeDocuments` and `documentBase64`. `allowReassign` may only be false. Refused when the value asks for something: copying an envelope by `envelopeId`, `envelopeDocuments`, `anySigner`, a `workflow` with a `bulkListId` (any `workflow` when documents are replaced), a `signingLocation` other than online, inline `documentVisibility`, documents from cloud storage, document generation fields, `encryptedWithKeyManager`, `signerMustAcknowledge` other than `no_interaction`, a `deliveryMethod` outside D-0342, social authentication, bulk recipients, a signer's notary, and signing on paper, with an uploaded signature or at each location (D-0005). On a document, non-empty `tabs` and an `applyAnchorTabs` other than null or true; tab lists and tab fields as "Tabs: refused lists and fields" says, `senderRequired` true among them (D-0145). |
| Recipients | Implemented, differs | Recipients need unique positive integer IDs. Each envelope holds at most 1000 recipients, 1000 documents and 1000 custom fields. Recipients who have not acted may be changed or removed after the send, but not the last one who can act. `PUT` adds an unknown recipient to a draft; after the send it reports the item as unknown. A recipient added at the current order becomes `sent` without `resend_envelope` (D-0133). `currentRoutingOrder` is answered inside `recipients` only. An access code is returned as `[omitted]` (D-0134). Its documented length (50) is checked only while the account asks for a format (D-0351). |
| Completion | Implemented, differs | The worker draws saved values and seals each PDF before completion. Combined excludes the certificate unless `certificate=true`. Archive contains documents and certificate. Only the sealed certificate claims PDF/A-2b (D-0160 to D-0167). |
| Completion mail | Implemented, differs | Sender and email recipients get 90-day links. Embedded delivery belongs to the app. Download sessions last 20 minutes (D-0168). |
| Documents | Implemented, differs | PDF; also HTML, Word, Excel, PowerPoint, ODT, RTF, text, PNG and JPEG when a Gotenberg sidecar is configured, converted on send; HTML must not load other files (D-0177). Anything else is `UNSUPPORTED_FILE_TYPE`. Changed on drafts only. On upload a PDF is checked for its header, Office files and pictures for how they begin; since Plan 1.4b a PDF is opened in the PDF worker when the draft is prepared and when it is sent, and one that cannot be opened or rewritten fails with `PDF_VALIDATION_FAILED` (D-0149). Completed downloads are sealed. Before completion, including after decline or void, numbered documents are originals and combined, certificate and archive downloads are unsealed (D-0167). Portfolio and encryption are unavailable. 25 MiB per document and 100 MiB per envelope by default. |
| Documents from HTML: `documents[].htmlDefinition` | Partly implemented, differs | Plan 2.4. On envelope create, on a draft's `PUT …/documents`, and on a template's create and `PUT …/documents`. `source` holds the HTML; it is laid out at once on US Letter with one-inch margins in an 11-point serif face, the PDF becomes the document and the HTML is kept as sent beside it (D-0240). Read: `maxScreenWidth` (a whole number, 1 to 10000), `showMobileOptimizedToggle` (`true` or `false`; blank asks for nothing), `headerLabel` (plain text, at most 200 characters), `removeEmptyTags` (comma-separated tag names); `documentId`, when sent, must be the document's own ID, else `400` naming it. Blank text in these fields asks for nothing. Ignored and logged: `displayOrder`, `displayPageNumber`, `documentGuid`; `source: "document"` or no `source` beside bytes, with the whole object. Refused by name: `displayAnchors`, `displayAnchorPrefix` (`NOT_IMPLEMENTED_IN_THIS_RELEASE` naming the field, without its path), HTML beside `documentBase64` or `fileExtension`, `source: "document"` without bytes (D-0242). Tags DocuSign's guide allows keep their text or are refused by name; `<sub>`, `<sup>`, `<s>`, `<strike>`, `<del>` and the styles that do the same, hidden text, `<map>` and `<picture>` are refused, `<style>` is ignored; `<img>` is read with a `data:` PNG, JPEG or GIF only, written again by the render worker, and always starts a block of its own, also inside a paragraph (below the text beside it, in the PDF and the text view alike); a style that shows a picture is refused; `colspan` and `rowspan` 1 to 12 must fill the table's grid exactly (D-0241). Fields come from `data-ds-type` tags and from `{{"tabLabel": …}}` and `{{"groupName": …, "value": …}}` markers that a request tab names; such tabs lose their positions and anchors and take the size the layout gave them, `scaleValue` ignored; a field without a `width` that is wider than the room there is, such as a text field in a table of four columns, narrows to it, down to 24 points; a tag's field is required unless it says `required="false"`, a checkbox optional unless it says `required`; `list` comes from a `select`, a radio group from `input type="radio"` tags of one `name` or from markers, `note` from a tag's `value` or text; a field is refused on a list item, a table's own tags or a tag that is passed over; a tag's `name` is at most 60 characters and 64 bytes, a `title` or a marker tab's `tooltip` at most 200 characters (D-0246). A refused document of a `PUT …/documents` gets its own `errorDetails` and the others are saved; a replaced document's fixed fields give way to the HTML's (D-0242). Limits as for template sources: 2 MiB of HTML (D-0248); the PDF laid out counts against the document and envelope size limits (a document an HTML source replaces no longer counts its old size), and all the HTML reads of one call share one `api.send_budget_secs`: a document still being read then, and any after it, fails with `UNABLE_TO_LOAD_DOCUMENT`, and one still waiting for a render slot makes the call `503`. Signers read such a document as text that fits the screen, drawn by the signing page from a tree of the layout, never from the sender's HTML; with `maxScreenWidth`, wider screens open the pages instead, and `showMobileOptimizedToggle` false hides the switch between the two (D-0244). A document from a template keeps its text view; an HTML source in a composite template's item names only that item's recipients (D-0245). |
| Responsive HTML: `ResponsiveHtml_GetEnvelopeHtmlDefinitions`, `ResponsiveHtml_GetEnvelopeDocumentHtmlDefinitions`, `ResponsiveHtml_PostResponsiveHtmlPreview`, `ResponsiveHtml_PostDocumentResponsiveHtmlPreview` | Implemented, differs | Plan 2.4. With `getEnvelope`'s access, in every state of the envelope. The definitions answer the HTML as sent with the stored settings, as strings; `documentIdGuid` is left out. A document without an HTML source, or a `documentId` that names none, is `{}`; an envelope without one is `{"htmlDefinitions": []}`. A preview answers `201` with one HTML string per document (`""` without an HTML source), written by signxline from the stored layout: a `section` naming `maxScreenWidth` and `showMobileOptimizedToggle` in `data-` attributes, the header label, the document's name as a heading, then the text with each field as a `span`; the body's `maxScreenWidth`, `showMobileOptimizedToggle` and `headerLabel` change that answer only. Refused by name: `source` in a preview's body, a `documentId` other than the path's, a `removeEmptyTags` other than the stored (`NOT_IMPLEMENTED_IN_THIS_RELEASE`), `displayAnchors`, `displayAnchorPrefix`; a document preview of a document the envelope lacks is `DOCUMENT_DOES_NOT_EXIST` (D-0243). The four template operations are not offered. |
| Tabs | Implemented, differs | Plan 1.4b. The 18 types from `signHereTabs` to `listTabs`, on signers only: tabs on a carbon copy are refused, on a certified delivery ignored. Positions are whole pixels of 1/72 inch, and a tab's top-left corner must lie on its page; with both an anchor and a position the anchor wins. Sizes not sent are signxline's (D-0003). The values of sign here, initial here, date signed, the name, email, company and title types are ignored; list items may be pre-selected. At most 1000 tab items a request, 10,000 tabs an envelope and 4000 bytes a value. Each tab answers only the properties its type declares; radio sizes are stored, not answered. A radio group is named by `groupName` and `documentId` in `PUT` and `DELETE`; its `tooltip` is ignored (logged) and not answered, and its `value` is not answered and is refused when it disagrees with the selected radio. After the send only a recipient who is still `created` gets tab changes, narrower than D-0133. `include_anchor_tab_locations` and `include_metadata` are ignored: every tab is always answered. The tab writes take bodies of up to 8 MiB; tabs sent with a create or a recipient keep those calls' limits (D-0145). An account can turn six types off (D-0354). |
| Tabs: refused lists and fields | Not offered | `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming the list or field: nonempty `approveTabs`, `commentThreadTabs`, `commissionCountyTabs`, `commissionExpirationTabs`, `commissionNumberTabs`, `commissionStateTabs`, `declineTabs`, `drawTabs`, `envelopeIdTabs`, `formulaTabs`, `notarizeTabs`, `notarySealTabs`, `phoneNumberTabs`, `polyLineOverlayTabs`, `prefillTabs`, `signerAttachmentTabs`, `smartSectionTabs`, `ssnTabs`, `viewTabs`, `zipTabs`, `tabGroups` and nonempty `documents[].tabs`; and, when the value asks for something, conditional, shared and seal fields, validation patterns, a concealed value (`concealValueOnDocument`), `tabGroupLabels`, `customTabId`, `mergeField`, `formula`, `handDrawRequired`, a `stampType` other than `signature`, `anchorTabScope`, and `senderRequired` true (D-0145). |
| Tabs: numerical | Implemented, differs | `numericalValue` is accepted plain or with comma groups and answered with them and two decimals. Currency formats work as their names spell; a positive and a negative format with different separators are refused. Only the culture `fr` has its own defaults; every other culture falls back to `en`, which also stands in for the sender's own locale policy, as signxline has no user settings (D-0145). |
| Anchors | Implemented, differs | Every document is searched, whatever `documentId` the tab names; a radio group's anchored radios only in the group's document. `right` alignment takes the anchor's right edge, and `points` is accepted as `pixels`. At most 200 characters an anchor, 100 distinct queries an envelope and 1000 tabs an anchor. An anchor that is not found fails the send, or the draft's preparation, with `ANCHOR_TAB_STRING_NOT_FOUND`, a code taken from a public DocuSign repository, unless the tab ignores it. On a draft, a change of the documents places every anchor again: changes to its first match are kept and taken by every match, those to later matches are lost, and these get new `tabId`s; a tab the caller moved stays as a fixed tab (D-0146, D-0149). |
| `transformPdfFields` | Implemented, differs | Form fields become tabs when the document is prepared, the type taken from the field's name as the public page describes; the `Docusign` prefix is matched in any case, `eSign` only in that case. Fields of a type signxline doesn't offer fail the document, and a signed document is refused. The tabs go to `assignTabsToRecipientId`, else recipient 1, else the first signer. Adding or deleting a tab that did not come from a transform, or changing such a tab's `tabLabel` or `value`, makes the transformed tabs again, so edits to them are lost and they get new `tabId`s; so does a change of the documents or the recipients of a draft. A value that a field gave the sender's tab of its name is then taken back and comes from the fields again. A widget partly off its page is moved onto it, and an empty one makes no tab unless it has to be filled (D-0147). |
| Pages and page images | Implemented, differs | Plan 1.4b. Unconverted drafts give `PAGE_IMAGE_NOT_FOUND`. PNG only, no WebP, and `prefer_svg` is ignored. `dpi` 1 to 310, default 94, for both operations. `GET …/pages` carries each image, base64, in `imageBytes`, which the published spec describes as a number of bytes, an inference the maintainer agreed to; it holds at most 10 pages, each at most 1600 pixels wide and 4 million pixels, and 16 MiB of images, and answers whole or fails with `PAGE_IMAGE_NOT_FOUND`. `start_position=thumbnail` is refused; `nocache` and `show_changes` are ignored. When no image slot is free in time the answer is `503` (D-0148). |
| Form data | Implemented, differs | Plan 1.4b. `GET …/form_data` answers the values as stored, in every state, drafts included. The account setting `allowDataDownload` is always `true` and can't be changed. The sender, admins and authorized agents can read form data (D-0326). `prefillFormData` is never answered, as prefill tabs are refused. `DeliveredTime`, `SignedTime` and `DeclinedTime` come only from the times signxline stores, so each is left out until the recipient has viewed, signed or declined. `originalValue` is what the sender had set, also once the signer's value has taken its place. No item has an `errorDetails` (D-0145). |
| Envelopes from before Plan 1.4b | Differs | Their tabs were ignored, so they have none. A draft is prepared at its next change or its send; a draft that asked for `transformPdfFields` and has a document cannot be sent (`INVALID_REQUEST_PARAMETER` on its first document) until its documents are sent again, as Plan 1.3 did not keep which document asked. A sent envelope keeps its forms as they are, and `GET …/documents` answers a document's `pages` only once a read has stored them (D-0147, D-0149). |
| PDF worker: platforms | Differs | Linux is the platform: every limit of the worker applies. On macOS and other Unix systems the memory limit is not enforced, and on Windows only the wall clock bounds a child; `serve` starts there only with `render.allow_unenforced_memory_limit` set. Outside Linux, once the binary has changed on disk the server starts no worker child, so renders and sends fail with `500` until a restart; a replacement between the process's start and the hashing at start goes unseen (D-0149). |
| Custom fields | Implemented | Text and list fields with unique names up to 1000 bytes and positive integer IDs, until the envelope is final, except on drafts in the bin (D-0135). The documented length of a value is not checked. A new envelope also gets the account's fields (D-0353). `required` is enforced for those only; on a field of the envelope's own it is stored without effect. `show` is stored and answered, but the certificate lists no custom fields. |
| Folders and recycle bin | Partly implemented | Four system folders and no user folders. The IDs `draft`, `inbox`, `sentitems` and `recyclebin` have names `Draft`, `Inbox`, `Sent Items` and `Deleted Items` respectively (D-0183). `inbox` holds only envelopes restored to it (D-0136). Moving an in-flight envelope to the bin voids it. Restoring it leaves it voided. Binned drafts are read-only and restore to `draft` even when the target is Inbox or Sent Items. A direct move to `draft` fails. Deleted drafts are purged after 30 days by default. A template ID in `envelopeIds` moves the template to the bin and back by the same rules; `GET` of a folder lists envelopes only (D-0212). `fromFolderId`, and filters of the folder items other than paging, are ignored (D-0004, D-0005). |
| POST `/envelopes/{envelopeId}/views/sender` | Partial | Created draft through send. Prepare or Tagger, including `recipient` and `tagging`. Refuse other states, recycled drafts and edits outside the stored permissions. |
| POST `/envelopes/{envelopeId}/views/edit` | Partial | Same as sender, including send. A save-only handoff requires `sendButtonAction=redirect`, Tagger start and Back disabled. Refuse a direct send then. |
| POST `/envelopes/{envelopeId}/views/correct` | Partial | Sent or delivered only. Change name, email and order for people yet to act, optionally resend. No document or field changes, legacy correct body or redirect send action. |
| POST `/views/console` | Partial | Optional body, `returnUrl` and `envelopeId`. Start at list, draft or documents. Access covers the issuer's account rights even with an ID. No account switch, administration or framing. |
| Recipient views (embedded signing) | Partly implemented, differs | The certificate records the last view statement at or before the signer finished (D-0166). The URL works once, for 5 minutes. A `returnUrl` over 470 characters is refused, not cut. `frameAncestors` takes exact origins only. `pingUrl`, `pingFrequency`, `messageOrigins`, `displayFormat`, `xFrameOptions`, `xFrameOptionsAllowFromUrl` and `clientURLs` have no effect. A finished recipient gets a read-only view ending in `viewing_complete`. The return event `signing_complete` covers this signer alone (D-0151). |
| Audit events | Implemented, differs | signxline's own actions and messages. Events are kept without limit, also after a draft is purged, with the acting user's name and client address (D-0137). `locale` is ignored (D-0356). |
| Consumer disclosure | Implemented, differs | Stored per account and language, with a placeholder in English. The text is to be shown as text, where DocuSign's is HTML. `esignText` is stored without `custom`, `mustAgreeToEsign` as written, and `browser` is not a language code (D-0138). |
| Connect: configurations | Implemented, differs | Plan 1.7. For the account's admins only. JSON SIM only; SOAP, XML, OAuth, mutual TLS, `password`, `pausePublish`, `groupIds` and `integratorManaged` are refused by name. See the field rules below. `PUT` changes only the fields it is given. At most 20 per account (D-0171). Logs, failures and the retry queue are not offered. |
| Connect: `eventNotification` | Implemented, differs | Plan 1.7. Read by the create only, by the same rules (D-0171). Its messages have no `configurationId` (D-0174). |
| Connect: messages | Implemented, differs | Plan 1.7. In order per envelope and receiver, up to 33 attempts in about 23.4 hours, where DocuSign tries for 15 days (D-0176, D-0178). Recipient events follow the state machine (D-0170). Completed events attach the requested sealed documents or certificate. Earlier events keep the originals even on retry (D-0172); tabs: see "Connect: tabs in messages". Too large a message goes without its documents, then without its summary (D-0175). Waiting events are dropped when the configuration is turned off or its users change (D-0171). Private addresses are refused by default. |
| Connect: HMAC keys | Implemented, differs | Plan 1.7. At most 2 keys. The response bodies are those of the Admin API's operations for an organization, which is an inference. Deleting is by place in the list, so a repeated `DELETE` removes the next key (D-0173). |
| Connect: tabs in messages | Implemented, differs | Plan 1.4b. `includeData` `tabs` puts each signer's tabs into the message's recipients, as `include=recipients,tabs` answers them; other recipients get none, and `recipients` alone puts in no tabs. A summary too large with its tabs is stored without them, and the messages to receivers that asked for tabs then say `data.tabsOmitted`, signxline's own flag beside those of D-0175 (D-0145). |
| Templates | Implemented, differs | Plan 2.1. 25 operations: create, list, read and change a template, its documents, recipients, tabs, custom fields and page images, each as its twin on a draft (D-0211). Every recipient needs a `roleName`, unique byte for byte. A template isn't prepared: no anchors, no `pages` on its documents, `pageCount` left out, page images rendered when asked, and `combined`, `archive` and `certificate` refused (D-0218). The list searches ASCII letters in any case, takes 2,000 at most and lists the recycle bin only with `folder_types=recyclebin`. Deleted and restored with `PUT /folders/{folderId}`; `purgeState` is refused (D-0212). `shared` true, `workflow`, `notification`, `eventNotification`, `enforceSignerVisibility` true, `allowRecipientRecursion` true, a password, and `templateLocked` or `defaultRecipient` true on a recipient are refused by name (D-0216). A missing or hidden template is `TEMPLATE_DOES_NOT_EXIST`, 404 (D-0217). |
| Envelopes from templates | Implemented, differs | Plan 2.1. `templateId` with `templateRoles`, and `compositeTemplates` with server and inline templates, JSON or multipart; the result is checked as any create. Roles match by `roleName` with its case; an unfilled role is left out unless `templateRequired`, and the audit event names the roles left out and the templates used (D-0213). A role gets the checks of a create's recipient, so a `deliveryMethod` outside D-0342 is refused by name (D-0216). An inline template's `envelope` gives only its subject and message; the other fields a create reads are refused there by name (D-0216). Tabs of a role match by list, label and document (D-0214). Composite rules, conflicts and the multipart `compositeTemplateId` are in D-0215. At most 1,000 composite items and 100 stored templates (D-0218). |
| Templates: not offered | Not offered | Sharing with groups, lock, notification, workflow, scheduled sending, delayed routing and document visibility of a template, HTML definitions and previews, edit and recipient views, document fields, page deletion and rotation, tabs by document or page other than the read, favourites, automatic matching, templates of an existing envelope, and native `.sxl.json` templates (D-0219). These answer `RESOURCE_NOT_FOUND`. |
| Errors: single items | Implemented, differs | Recipients, documents and custom fields of an existing envelope report errors on the item and commit the others; a create is all or nothing. Changing or removing someone who opened, signed or declined gives `RECIPIENT_UPDATE_FAILED` on that item (D-0154). |
| Error `INVALID_REQUEST_BODY` | signxline's own | D-0006. The body is not valid JSON or multipart, or a field has the wrong type (`400`); the `Content-Type` is wrong (`415`). |
| Error `VOIDED_REASON_REQUIRED` | signxline's own | D-0006. A void without a `voidedReason`. |
| Error `DUPLICATE_DOCUMENT_ID` | signxline's own | D-0006. A `documentId` used twice. |
| Error `ENVELOPE_IS_INCOMPLETE` | signxline's own | D-0006. A send without a document or without a recipient who can act, or the removal of the last such recipient after the send. Also a send without a value in a custom field that the account requires (D-0353). |
| Error `FOLDER_DOES_NOT_EXIST` | signxline's own | D-0006. An unknown folder ID. |
| Error `CUSTOM_FIELD_DOES_NOT_EXIST` | signxline's own | D-0006. A change or removal of an unknown `fieldId`. |
| Error `UNSUPPORTED_FILE_TYPE` | signxline's own | D-0006. A document that is neither a PDF nor of a format the configured converter takes (D-0177). |
| Error `REQUEST_TOO_LARGE` | signxline's own | D-0006. A document, envelope or request body over its limit (`413`). |
| Error `NOT_IMPLEMENTED_IN_THIS_RELEASE` | signxline's own | D-0006. A refused field (D-0005), or a request for portfolio or encrypted downloads. |
| Error `TAB_DOES_NOT_EXIST` | signxline's own | D-0149. A `PUT` or `DELETE` of a `tabId`, or of a radio group's `groupName` and `documentId`, that the recipient does not hold, or of a radio the named group does not hold (on that radio). |
| Error `TEMPLATE_DOES_NOT_EXIST` | signxline's own | D-0006, D-0217. A template that doesn't exist, that the caller may not see, that is in the recycle bin when it is used, or whose ID isn't a GUID or is an envelope's (`404`). |

## Request field rules

Unknown fields have no effect. The lists below give the names behind the
table above. For fields checked by value, null, false, blank text, the text
`false`, empty lists and empty objects ask for nothing (D-0005).

| Request | What the caller can expect |
|---|---|
| REST JSON (D-0180) | Contract names match in any case. Caller keys keep their spelling. In contract objects even unknown names collide across case. Repeats must agree in type and value, including in ignored fields, or give `INVALID_REQUEST_BODY`. The scan stops above 1000 levels or 2 million names and values, counting containers twice. |
| Envelopes (D-0181, D-0182) | Request `status` matches in any case and answers are lowercase. An unclosed multipart filename quote still permits a final `;documentid=` followed only by digits. |
| Create and replace documents | Replacing documents and creating a template refuse top-level `templateId`, `templateRoles` and `compositeTemplates`; an envelope create takes them (D-0213 to D-0215). Both refuse top-level `documentBase64`. Replacing documents also refuses `recipients`. Document fields checked by value include `docGenFormFields`, `isDocGenDocument` and `remoteUrl`. Updates ignore body `envelopeId` and envelope PUT ignores `customFields`. |
| Refused recipient lists | `editors`, `agents`, `intermediaries`, `witnesses`, `notaries`, `seals`, `authorizedSignatories`, `participants`, `notaryWitnesses`. Even null counts here and for fields refused by presence at the top level. |
| Refused recipient options | Any non-null `idCheckInformationInput`. Signers alone also refuse non-null `recipientSignatureProviders` and `requireSignerCertificate`. Checked by value are `socialAuthentications` and, on signers alone, `isBulkRecipient`, `notaryId`, `requireSignOnPaper`, `requireUploadSignature` and `signInEachLocation`. Other types ignore signer-only options. |
| Ignored envelope and document options | `authoritativeCopy`, `allowMarkup`, `enableWetSign`, `canSignOffline`, `useDisclosure`, `display`, `includeInDownload`, `expireAfter`, `expireEnabled`, `documentTemplateId`, `isSignatureProviderEnvelope`. |
| Ignored recipient options | `signatureInfo`, `embeddedRecipientStartURL`, `suppressEmails`, `signerMustAcknowledgeUseAccountDefault`, `password`, `recipientAttachments`, `bulkRecipientsUri`, `delegatedBy`, `delegatedTo`. Neither `firstName`, `lastName` nor `fullName` replaces `name`. |
| Ignored query options | Recipient calls ignore `combine_same_order_recipients` and `resend_envelope`. Other ignored options include `change_routing_order`, `merge_roles_on_draft`, `offline_signing`, `watermark` and `show_changes`. Downloads refuse `encrypt=true`. Only `combined` reads `certificate`. |
| Tab fields checked by value | The conditional, shared, seal and validation fields above are `conditionalParentLabel`, `conditionalParentValue`, `shared`, `requireAll`, `requireInitialOnSharedChange`, `shareToRecipients`, `isSealSignTab`, `validationPattern` and `validationMessage`. |
| Ignored tab input | `italic`, `underline`, `fontColor`, `caption`, `disableAutoSize`, `templateLocked`, `templateRequired`, metadata objects, `anchorTabProcessorVersion`, `source`, `status` and computed list and numerical `value`. PUT cannot change `tabId`, `recipientId` or anchor fields. |
| Connect refusals | Nonblank `deliveryMode` other than SIM or `eventData.format` other than JSON, missing or wrong `eventData.version` (require `restv2.1` on create or when replacing event data), legacy `envelopeEvents` and `recipientEvents`, `configurationType` of `customrecipient`, `salesforce` or `eOriginal`. Unsupported switches include `useSoapInterface`, `requireMutualTls`, `signMessageWithX509Certificate`, `includeCertSoapHeader`, `includeOAuth`, `enableOAuthPerConfiguration` and `oAuthConfiguration`. Envelope notifications use `signMessageWithX509Cert` and `includeCertificateWithSoap` for the X.509 and SOAP options. |
| Connect ignored input | POST ignores `connectId`. No effect from `enableLog`, `loggingEnabled`, `includeDocumentFields`, `includeTimeZoneInformation`, `includeTimeZone`, `includeSenderAccountAsCustomField`, `soapNameSpace`, `userName`, `disabledBy`, `senderOverride`, `senderSelectableItems`, Salesforce or external folder fields. Only `recipients`, `documents`, `custom_fields` and `tabs` affect `includeData`. Other nonblank entries round-trip. Event names ignore case. Only envelope and recipient sent, delivered, completed and declined events, envelope voided and recipient authenticationfailed fire. |
| Connect updates | Lists and `eventData` replace the whole value. No membership check on `userIds`. Limits in bytes are 500 for names, 4096 for URLs and 100 per event or data entry. Each list takes up to 1000 entries. A URL change redirects queued events. Deletion drops them. In-flight attempts continue. |

## Signing, files and notifications

| Surface | What the caller can expect |
|---|---|
| PDFs (D-0142 to D-0144, D-0160) | Empty-password PDFs can lose encryption and editing restrictions. Password-required, ambiguous, signed or irreparable files and visible fields lacking usable appearances can fail preparation. The working copy flattens visible annotations and removes active content and attachments. Colours may change. The ID stamp uses 7-point type at the upper left. |
| Placement (D-0140, D-0141) | Coordinates follow the rotated crop box. Ignore `UserUnit` and rotations outside multiples of 90. Empty boxes use A4. Anchors use font ascent or ink top. Matching ignores case by default, allows extra spaces and partial words, searches hidden text but skips annotations and field values. Matches cannot overlap or cross lines. |
| Conversion (D-0177) | Supported suffixes are `html`, `htm`, `docx`, `doc`, `xlsx`, `xls`, `pptx`, `odt`, `rtf`, `txt`, `png`, `jpg`, `jpeg`. Images get no OCR. Replacement content without a name or extension defaults to PDF. Conversion failure or exceeding the total PDF limit stops the send with `UNABLE_TO_LOAD_DOCUMENT`. |
| Delivery (D-0150, D-0156) | Continue counts as opening. Delivery needs every signer and certified delivery, including later orders, and excludes copies. Adding recipients cannot undo delivery. After all act the envelope remains delivered and cannot be voided or binned while sealing. |
| Invitations (D-0153) | Email signers and certified deliveries get invitations on their turn, again on address change, removal of `clientUserId` or envelope resend. Recipient `emailNotification` overrides subject and body. Invited email recipients get void and decline notices. Only the sender sees the decline reason in mail. Retries can duplicate mail. |
| Access codes (D-0152) | PUT keeps `[omitted]` and clears the code on empty text. New recipients cannot use the placeholder. New codes ignore case. Old ones may require exact case. Five misses lock the recipient for 15 minutes. Replacing the code unlocks it. Default limit is ten attempts per address per minute. |
| Views (D-0151, D-0155) | Match recipient GUID `userId` or `userName` plus `email` exactly. All supplied IDs must agree. No embedded ID or signing out of turn gives 400. Require HTTPS except dev loopback, no credentials in `returnUrl`, at most 20 frame origins of 300 characters each without wildcards or IPv6. No origins blocks framing. Framed HTTPS sessions use partitioned cookies and expose a bearer secret to the page. Require nonblank `authenticationMethod`. It and `authenticationInstant`, `assertionId`, `securityDomain` reject controls and more than 255 characters. |
| Signing fields (D-0157, D-0158) | Signatures and initials default to required. Other editable fields start optional and unlocked even when filled. Names, recipient email, signing date and notes are read-only. First and last names use outer words, with no surname for one word. Placed tabs start `active`, become `signed` even if skipped at finish or `declined` on decline. Radio groups have no status. |
| Files (D-0161 to D-0168) | The signer and PDF see fields moved back onto the page at an edge. API positions stay as sent. Text that cannot fit at six points or lacks glyphs can block finish. The server seals each file at PAdES B-B or B-T with a timestamp authority. Trust defaults to an instance authority. The English certificate uses UTC and appears as `summary`. ZIP has no JSON summary. Merging drops alternative layers, page labels, tags and output intents. The audit hash in the PDF ends at completion, before file hashes and downloads. Mail links require a tap and any access code, expire on address change and carry no attachments. |
| Connect delivery (D-0170 to D-0178) | Recipient events precede envelope events. `requiresAcknowledgement=false` gives one attempt. Envelope notifications spell it `requireAcknowledgment`. Otherwise retries are the default. Events over three days old stop on the next failure. The default 25 MiB cap can set `data.documentsOmitted` then `data.summaryOmitted`. Summaries over 2 MiB after dropping tabs are unavailable. |
| Connect signatures | `includeHMAC` without a key, or with one that can't be read, fails the attempt, which is tried again if the receiver allows it (D-0178). Nothing is sent unsigned. POST alone returns the full new secret. GET returns four-character prefixes, oldest first. IDs start at 1 and shift after deletion. |

## Sending view differences (D-0236 and D-0237)

Paths follow `/restapi/v2.1/accounts/{accountId}`. All four return 201 and a
one-use URL valid for ten minutes. Unknown envelope IDs get 400
`ENVELOPE_DOES_NOT_EXIST`. The three envelope views require `returnUrl` and
`viewAccess=envelope`. Use string booleans. Header, recipient, document,
Back and discard settings restrict actions by step. The stored start wins
over `send` query hints. Ignore unknown top-level names and null settings.
Refuse unknown or reserved settings including `showEditMessage` and nonempty
locks. Contacts, bulk send, visibility editing and page editing accept only
false. Default palette sections, custom palette default and the template
matching prompt are accepted without effect.

`previousPage` goes back within the visit or cancels. Envelope returns add
lowercase `send` or `save` with the envelope ID, or `cancel`, `error` or
`sessionEnd` without adding an ID. List and document starts offer an explicit
return as an extension. Account callbacks stay unchanged. See
[console checks](console-results.md) for example and contract coverage.

## Permission profiles and shared access

Scenarios 24 to 27 use the examples with those numbers. The harness reads
back the [profile settings](profiles.md), checks that a viewer can create a
draft through a group, checks a single change and deletes an unused profile.

Example 26 differs by language. Node ignores the form's switches and C#
sends the original profile. Java randomizes ten switches. Python writes
its defaults and expects three return values from a method that returns a
profile. The harness checks the stored result before attributing a fault
to an example.

Scenario 28 runs example 43 through invitation, activation, authorization
and the agent's envelope list (D-0326). It leaves out opening the DocuSign
web app. C# attempts to parse an absent rate-limit reset header during
lookup, before it checks for null.

## SDK smoke tests

The harness also runs its own smoke test with PHP `docusign/esign-client 10.0.0`
and Ruby `docusign_esign 8.0.0`. These checks appear separately in the report.

## DocuSign's example programs

The harness runs 39 scenarios in Node, Python, Java and C# with DocuSign's
example code unchanged (`tests/conformance`, pass rules in D-0184). No example changes account
settings, so the harness checks those separately for each SDK. A separate Node
check sends to a signing group and verifies that only one member can sign.
Neither check appears in the table. Rows 34–36 cover examples 28–30, creating
a brand and using one directly and through a template. Rows 37–39 cover
examples 20, 37 and 46 for phone authentication, text delivery and delivery
by both email and text. Only `make conformance-matrix` writes the block
below, and only from a full run of the pinned examples. A cell that is not
`pass` has its reason under the table. For example 38, `not offered` means the
server refused `formulaTabs`. A different refusal or success fails the check.

<!-- conformance:begin -->
From a full run of the image `sha256:1d09e96fb972ab75ef83a6c5476228330afa56d204d861d9f4bde1e3a96ce176`, in dev mode.
Examples at these commits: Node `079c5eb22f931932bc4480d14843071d3a3f2d01`, Python `1795aa630c9159c6138f67cdf9a4405a5547aea1`, Java `e9aa39ed167cc743486cf0138a1270b884a0cbc5`, C# `523695c846123b74ba4deefbef1715c5022414ff`.

| # | Scenario | Node | Python | Java | C# |
|---|----------|------|--------|------|----|
| 1 | Embedded signing | pass | pass | pass | pass |
| 2 | Signing via email | pass | pass | pass | pass |
| 3 | Send binary documents | pass | pass | pass | pass |
| 4 | List envelopes | pass | pass | pass | pass |
| 5 | Envelope info | pass | pass | pass | pass |
| 6 | Envelope recipients | pass | pass | pass | pass |
| 7 | List envelope documents | pass | pass | pass | pass |
| 8 | Download a document | pass | pass | pass | pass |
| 9 | Envelope tab data | pass | pass | pass | pass |
| 10 | Set tab values | pass | pass | pass | pass |
| 11 | Access code | pass | pass | pass | pass |
| 12 | Custom field data | pass | pass | pass | pass |
| 13 | Delete and restore | pass | pass | pass | pass |
| 14 | Bulk send | pass | pass | pass | pass |
| 15 | Pause signature workflow | pass | pass | pass | pass |
| 16 | Unpause signature workflow | faulty example | pass | pass | pass |
| 17 | Conditional recipients | pass | pass | pass | pass |
| 18 | Scheduled sending | pass | pass | pass | pass |
| 19 | Delayed routing | pass | pass | pass | pass |
| 20 | Signing in person | pass | pass | pass | pass |
| 21 | Document visibility | pass | pass | pass | pass |
| 22 | Embedded sending | pass | pass | pass | pass |
| 23 | Embedded console | pass | pass | pass | pass |
| 24 | Create a permission profile | pass | pass | pass | pass |
| 25 | Give a group a profile | pass | pass | pass | pass |
| 26 | Change one profile setting | faulty example | faulty example | faulty example | faulty example |
| 27 | Delete a permission profile | pass | pass | pass | pass |
| 28 | Shared access (example 43, web app not run) | pass | pass | pass | faulty example |
| 29 | Create a template | pass | pass | pass | pass |
| 30 | Use a template | pass | pass | pass | pass |
| 31 | Add a document to a template | pass | pass | pass | pass |
| 32 | Set template tab values | pass | pass | pass | pass |
| 33 | Responsive signing with formulas | not offered | not offered | not offered | not offered |
| 34 | Create a brand | pass | pass | pass | pass |
| 35 | Apply a brand to an envelope | pass | pass | pass | pass |
| 36 | Apply a brand to a template | pass | pass | pass | pass |
| 37 | Phone authentication | pass | pass | pass | pass |
| 38 | Delivery by text | pass | pass | pass | pass |
| 39 | Delivery by email and text | pass | pass | pass | pass |

- 16, Node: faulty example: the example gives the workflow under a name that its SDK ignores, so the request has no body
- 26, Node: faulty example: the form supplies no profile name and the example ignores every checkbox
- 26, Python: faulty example: the worker unpacks the returned profile as a triple after updating it
- 26, Java: faulty example: the example changes ten fields at random
- 26, C#: faulty example: the example writes back the profile without changing a setting
- 28, C#: faulty example: the lookup parses the optional rate limit reset before checking for null. Web app not run
- 33, Node: not offered: The server refuses formulaTabs.
- 33, Python: not offered: The server refuses formulaTabs.
- 33, Java: not offered: The server refuses formulaTabs.
- 33, C#: not offered: The server refuses formulaTabs.
<!-- conformance:end -->

## Workflow inputs and client evidence

Create and draft updates accept `notification`. GET and PUT on the envelope’s
`/notification` resource read and replace reminders and expiry (D-0252).
Smart reminders and maximum reminder counts remain unsupported.

Create, envelope PUT and the workflow and step operations accept pauses before
the dispatch (`workflowStatus` `paused`) or before a routing order (one
`pause_before` step per order). An envelope PUT with `workflowStatus`
`in_progress` ends the current pause, with or without `resend_envelope=true`
(D-0254). `scheduledSending` with one rule, in the workflow or by its own
operations, sends the envelope at a later time (D-0253). `delayedRouting` with
one rule on a step, or by its own operations, opens a routing order after a time
(D-0254). `recipientRouting` on a step chooses one signer by earlier answers
(D-0255). `inPersonSigners` sign on the device of a host (D-0256).
`include=workflow` embeds the workflow. The field stays out of lists
and Connect messages.

Senders can create private bulk lists, test and send their own drafts,
and read batch status and paged envelopes (D-0258). Drafts accept
`roleName` and the custom field `mailingListId`. Ordinary send refuses
linked drafts. Scheduled lists, templates, per-copy webhooks, batch
listing, rename, actions and notification defaults return
`NOT_IMPLEMENTED_IN_THIS_RELEASE`. Reads refuse
`documents_by_userid=true`, `folder_ids=expiring_soon`,
`user_filter=recipient` and `recipient_only`, and `order_by=expire`,
`action_required`, `envelope_name` and `signer_list`. Legacy top-level expiry
fields retain D-0005 behaviour. Connect's `eventNotification` is separate.

The stems below matched the pinned MIT example blobs. See the
[client inventory](../superpowers/specs/2026-12-26-signxline-plan-2.5-workflow-features-design.md#client-scenarios)
for commits, directories and suffixes. No client was run. None combines reminders
and expiry. Numeric step IDs, date-only schedule formats, TimeSpan delays and
conditional ordering differences still need confirmation before activation.

| Scenario | Node | Python | Java | C# |
|---|---|---|---|---|
| eg031 | bulkSendEnvelope | eg031_bulk_send | BulkSendEnvelopes | SendBulkEnvelopes |
| eg032 | pauseSignatureWorkflow | eg032_pause_signature_workflow | PauseSignatureWorkflow | PauseSignatureWorkflow |
| eg033 | unpauseSignatureWorkflow | eg033_unpause_signature_workflow | UnpauseSignatureWorkflow | UnpauseSignatureWorkflow |
| eg034 | useConditionalRecipients | eg034_use_conditional_recipients | UseConditionalRecipients | ConditionalRecipientsWorkflow |
| eg035 | scheduledSending | eg035_scheduled_sending | ScheduledSendling | ScheduledSending |
| eg036 | delayedRouting | eg036_delayed_routing | DelayedRouting | DelayedRouting |
| eg039 | signingInPerson | eg039_in_person_signer | InPersonSigning | InPersonSigning |
| eg040 | setDocumentVisibility | eg040_document_visibility | SetDocumentVisibility | SetDocumentVisibility |
