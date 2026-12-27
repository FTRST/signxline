# Plan 1.4b — PDF engine in the server: design

- **Status:** Reviewed; the maintainer's answers to its questions
  (2026-12-24) are in §18
- **Date:** 2026-12-22
- **Item:** [#6](https://github.com/occupysaas/signxline/issues/6), brief
  [`docs/paths/plan-1.4b-pdf-server.md`](../../paths/plan-1.4b-pdf-server.md)
- **Sources:** [Plan 1.4 design](2026-12-03-signxline-plan-1.4-pdf-engine-design.md)
  (§2, §3.3 to §3.5, §5 to §9, §13; "1.4 design" below);
  [sub-project 1 design](2026-11-06-signxline-sp1-core-api-design.md) §2.2,
  §2.3, §3.1, §4, §6.2, §7, §8, §13, §14 and §16 ("SP1 design");
  [breakdown §2](2026-11-06-signxline-breakdown-estimates.md), Plan 1.4;
  the [Plan 1.3 design](2026-12-18-signxline-plan-1.3-contract-envelopes-design.md)
  ("1.3 design") and the code merged up to upstream `main` at `2f6c2f4`;
  [who builds what](../../paths/design-owners.md); DocuSign's MIT-licensed
  `esignature.rest.swagger-v2.1.json` at `docusign/OpenAPI-Specifications`
  commit `858a3ae59b0edbc8beea4fa3a6d7fe803833dd68` ("the spec file"); the
  public pages listed in §16.
- **Decision IDs:** D-0003 (reserved by SP1 design §16) and D-0145 to D-0149.
- **Why a spec of its own:** the brief's "How to start" asks only for a plan
  written from the Plan 1.4 design. That design covers 1.4b only as far as
  the library's API needs it (its §13 leaves the protocol, the tab model,
  the units and the page images open), so this document designs the server
  half before the plan is written.
- **How this was written:** without the Superpowers plugin. The spec was
  written on Claude Opus 5.5 at high effort, as CONTRIBUTING §3 asks, and
  reviewed in five rounds on Claude Opus 5.5 at high effort before the plan.
  This revision was then reviewed again, together with the plan, in further
  rounds on Claude Opus 5.5, as CONTRIBUTING §3 asks of every spec and
  plan; the pull request gives the number of rounds and what each changed.
  It was amended for the maintainer's answers of 2026-12-24 (§18): §5.8,
  the anchor error code and the points that waited on an answer.

## 1. Goal

After this plan an SDK can put tabs on an envelope's PDF documents, by
position, by anchor text or from the PDF's own form fields, read them back,
and get each page's size and image. Every PDF is opened, measured and
searched in a child process that a hostile file cannot use to take the
server down.

**Done when** (the brief's, made checkable):

1. All 18 tab types of SP1 design §2.3 can be created with an envelope, with
   a recipient and through `…/recipients/{recipientId}/tabs`, and read back
   through that operation, `…/documents/{documentId}/tabs`, `GET …/recipients`
   with `include_tabs=true` and `GET /envelopes/{envelopeId}` with
   `include=recipients,tabs`. A test per type checks the round trip of the
   properties the type's definition declares (§5.6).
2. Anchor tabs and `transformPdfFields` place tabs on envelope create: inline
   for `status=sent`, and by the `prepare_envelope` job for a draft (§9).
3. `GET …/documents/{documentId}/pages` and
   `GET …/documents/{documentId}/pages/{pageNumber}/page_image` serve the
   pages and their images (§8).
4. A render that passes its CPU-time, memory or wall-clock limit fails that
   request with its documented error, and the server answers the next
   request. A test runs the real worker binary to each limit (§14).
5. `api/esignature.yaml` holds the eight new operations of §4, each with
   `x-source`; every response in the HTTP tests is checked against it; the
   isolation suite covers each new operation.
6. `make lint`, `make deny`, `make test`, `make test-pg`, `make test-s3` and
   `scripts/check-migrations.sh upstream/main HEAD` pass.

## 2. Non-goals

- The PDF library ([Plan 1.4a](../../paths/plan-1.4a-pdf-library.md)).
  `crates/signxline-pdf` is not changed. This plan uses its public API as
  merged (1.4 design §3.3).
- Drawing tab values, the signature and the envelope-ID stamp into the final
  document, and flattening (Plan 1.6). This plan only stores
  `envelopeIdStamping` and tries a stamp during preparation (§9.3).
- What a signer types into a tab, and the signing page that draws tabs
  (Plan 1.5). This plan validates and formats values a sender pre-fills; 1.5
  applies the same rules to typed values.
- Conversion of non-PDF documents (Plan 1.7). §9.5 says how anchors on
  converted documents are connected.
- The values signers enter, in `GET …/form_data` (Plan 1.5). This plan
  adds the operation, as the maintainer asked (§18, question 1), and it
  answers the values as stored (§5.8).
- The two worker calls Plan 1.5 needs (a page's text in reading order, and
  a PNG rewrite) stay with 1.5; nothing in this plan gets in their way.
- WebP page images: PNG only, as the maintainer agreed (§18, question 2);
  1.5 adds WebP. SVG (`prefer_svg`, in today's
  reference pages but not in the pinned spec file) is ignored: PNG is always
  sent, which those pages allow.
- Whether a signer without a tab may sign freeform. This plan sends an
  envelope whose signer has no tab, as 1.3 does; the public troubleshooting
  page ties `ONESIGNALLSIGN_NOT_SATISFIED` to an account setting signxline
  does not have. Plan 1.5, which builds the signing, decides.
- Tab types outside the 18, the tab operations the SP1 design does not list
  (`POST`, `PUT` and `DELETE …/documents/{documentId}/tabs`,
  `…/pages/{pageNumber}/tabs`, `tabs_blob`), deleting a page and
  `PUT …/page_image`.
- A system-call filter (seccomp) for the worker, and Windows job objects
  (§10.5). Rate limits on the page operations beyond the worker slots.

**Anti-goals** (a failure even if every test passes):

- A PDF that makes the server process crash, hang or run out of memory.
- A tab value, an anchor string, a form-field name or value, or any text or
  pixel of a document in a log line, an error message, a metric label or
  `Debug` output.
- A tab of one account readable or changeable with another account's token,
  or a page image served to a caller who may not see its envelope.
- An envelope sent with an anchor that was not found, unless the tab says
  `anchorIgnoreIfNotPresent`.
- A document accepted at send that 1.6 could not stamp or seal later
  (D-0142, 1.4 design §13).

## 3. Approaches considered

1. **A fresh child process per worker request (chosen).** The child is the
   `signxline` binary itself, started with a hidden subcommand. It sets its
   own limits before it reads a byte of the document, runs one request and
   exits. CPU time is counted per process, so a fresh process gives each
   request its own budget, and nothing a crafted file leaves behind outlives
   its request. The cost is one process start per request (a few
   milliseconds) and a copy of the document over a pipe.
2. **A pool of long-lived workers.** Cheaper per request, but `RLIMIT_CPU`
   counts the whole life of a process, the heap of one request is still
   there for the next, and a worker that was damaged by one file would serve
   the next. Rejected for this plan; it can come later behind the same
   trait if the metrics (§10.6) show the start cost matters.
3. **Threads in the server with `catch_unwind`.** Rejected by SP1 design §3.1
   and 1.4 design §3.4: stack overflow, memory exhaustion and endless loops
   cannot be caught in-process.

## 4. Operations

All under `/restapi/v2.1/accounts/{accountId}`, behind the bearer check and
`AccountGuard`, with the visibility rule of D-0130.

| Operation | `operationId` in the spec file |
|---|---|
| `GET …/envelopes/{envelopeId}/recipients/{recipientId}/tabs` | `Recipients_GetRecipientTabs` |
| `POST …/recipients/{recipientId}/tabs` | `Recipients_PostRecipientTabs` |
| `PUT …/recipients/{recipientId}/tabs` | `Recipients_PutRecipientTabs` |
| `DELETE …/recipients/{recipientId}/tabs` | `Recipients_DeleteRecipientTabs` |
| `GET …/envelopes/{envelopeId}/documents/{documentId}/tabs` | `Tabs_GetDocumentTabs` |
| `GET …/documents/{documentId}/pages` | `Pages_GetPageImages` |
| `GET …/documents/{documentId}/pages/{pageNumber}/page_image` | `Pages_GetPageImage` |
| `GET …/envelopes/{envelopeId}/form_data` | `FormData_GetFormData` |

Eight operations, so 37 in all. Each is added to `api/operations.yaml` with
the public reference page it was checked against, and `make api` writes it
into `api/esignature.yaml` with its `x-source` (1.3 design §5). The plan's
first task records the address of each of the first seven reference pages
(§16 lists them) and reads the parts not yet read, under the rule of §16;
`FormData_GetFormData`, added after the maintainer's answer (§18, question
1), is added by its own task (§5.8). No SDK code was needed to understand
these operations.

Existing operations that change:

- `POST /envelopes`, `POST` and `PUT …/recipients`: the `tabs` of a signer are
  stored (§5), no longer ignored. In a `PUT …/recipients` item the tabs are
  added to the recipient's, except those it already holds: a tab whose
  `tabId` the recipient holds (a tab, or an unplaced anchor source answered
  under that ID, §5.6), and a group whose `groupName` and `documentId` the
  recipient holds when every radio of the item carries a `tabId` of that
  group, are left as they are, neither added nor changed (changes go
  through `PUT …/tabs`). So a caller that reads a recipient with
  `include_tabs=true` and sends it back with a new name stores no tab twice,
  and after the send such an echo does not fail an item that D-0133 allows;
  only tabs that remain to be added fail it there, for a recipient that is
  no longer `created` (§5.7, D-0145). `envelopeIdStamping` is stored (§9.3), no
  longer ignored; `documents[].assignTabsToRecipientId` is read (§7).
  `documents[].tabs` (the spec file's `document` definition has it) is
  refused when it is not empty, with `NOT_IMPLEMENTED_IN_THIS_RELEASE`
  naming `tabs`, by the rule of 1.3 design §8.8: tabs left out would change
  what is signed (D-0145). `documents[].applyAnchorTabs`, which the spec
  file describes only as "Reserved for Docusign.", is accepted and
  ignored when it is absent or true (`true`, or `"true"` in any case;
  anchors are applied, §6); any other value is refused with
  `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it, on `POST /envelopes` and on
  `PUT …/documents`, because no permitted source says what `false` asks,
  and anchors placed where the caller may have asked for none would change
  what is signed (D-0145). Tabs on a `certifiedDeliveries` recipient are an
  unknown field there (the spec file's `certifiedDelivery` has no `tabs`)
  and are ignored, as SP1 design §2.3 ignores unknown fields.
- `PUT /envelopes/{envelopeId}`: `envelopeIdStamping` is read as a boolean
  and stored on a draft that is not in the recycle bin, like `emailSubject`
  and `emailBlurb` (an edit audited by the field's name; on any other
  envelope `ENVELOPE_INVALID_STATUS`; a value equal to the stored one is
  no edit, on any status, as for `emailSubject`, so a void or resend `PUT`
  that echoes the stored value succeeds); it clears no mark (§9.2, "anything
  else"), as the stamp check runs whether or not it is set (§9.3). On
  create and here, a value other than `true`, `false` or the strings
  `"true"` and `"false"` (in any case) is `INVALID_REQUEST_BODY` naming
  `envelopeIdStamping`, the code and message 1.3 gives every boolean field
  of the wrong type, and nothing is stored (D-0149).
  `GET /envelopes/{envelopeId}` answers it (`"true"` or `"false"`), as the
  spec file's `envelope` declares it, and so does each envelope of the
  lists (`GET /envelopes`, `PUT /envelopes/status`), which answer an
  envelope as `GET` does; the same holds for a document's `pages` and
  `errorDetails` under `include=documents`. It leaves the list of ignored and
  logged fields of 1.3 design §8.8 for these two operations, which store
  it. `PUT …/documents`, whose body is an envelope definition that may
  carry it but which changes no field of the envelope, still accepts,
  ignores and logs it as 1.3 does, with no new behaviour (D-0149).
- `GET …/recipients`: `include_tabs=true` embeds each recipient's tabs.
  `include_anchor_tab_locations` and `include_metadata` are accepted and
  ignored (D-0145).
- `GET /envelopes/{envelopeId}`: `tabs` in `include`, together with
  `recipients`, embeds the tabs; alone it changes nothing, because tabs are
  answered inside their recipient (D-0145). `include_anchor_tab_locations`
  is accepted and ignored here too.
- `POST`, `PUT` and `DELETE …/recipients` on a draft: a recipient's tabs and
  anchor sources go with it, and the draft is prepared again (§9.2).
- `GET …/documents`, and `GET /envelopes/{envelopeId}` with
  `include=documents`: each document carries `pages` once its page list is
  stored, by its preparation or by the first read that opened it (§8.2)
  (pageId, sequence, width, height and dpi 72, without image bytes).
- `PUT …/documents`, `PUT …/documents/{documentId}`, `DELETE …/documents`:
  a change of a draft's documents places its anchor and transformed tabs
  again (§6.6, §7.4).
- `GET …/documents`, and `GET /envelopes/{envelopeId}` with
  `include=documents`: a preparation error of a draft is reported in the
  `errorDetails` of the document it names (§9.2). The spec file's
  `envelope` has no `errorDetails`, so the envelope itself does not carry
  it (D-0149).

## 5. The tab model

### 5.1 The 18 types

| List in the request | Definition in the spec file | Kind | Size from the request |
|---|---|---|---|
| `signHereTabs` | `signHere` | signature | `scaleValue` only |
| `initialHereTabs` | `initialHere` | signature | `width`, `height`, `scaleValue` |
| `dateSignedTabs` | `dateSigned` | filled at completion | `width`, `height` |
| `fullNameTabs`, `firstNameTabs`, `lastNameTabs`, `emailAddressTabs` | same names | filled from the recipient | `width`, `height` |
| `companyTabs`, `titleTabs`, `textTabs`, `emailTabs`, `numberTabs`, `numericalTabs`, `dateTabs` | `company`, `title`, `text`, `email`, `number`, `numerical`, `date` | entered by the signer | `width`, `height` |
| `noteTabs` | `note` | shown, not entered | `width`, `height` |
| `checkboxTabs` | `checkbox` | entered | `width`, `height` |
| `radioGroupTabs` | `radioGroup` with `radios` | entered | none (D-0003) |
| `listTabs` | `list` with `listItems` | entered | `width`, `height` |

The other lists of the spec file's `tabs` definition (`approveTabs`,
`envelopeIdTabs`, `formulaTabs`, `ssnTabs`, `zipTabs`, `signerAttachmentTabs`
and the rest) are refused when they are not empty, with
`NOT_IMPLEMENTED_IN_THIS_RELEASE` naming the list, as D-0005 refuses a
field whose omission would change what is signed. So is `tabGroups`.

### 5.2 Fields

The fields of SP1 design §2.3, and the type-specific ones each type needs:

- **Every type:** `tabId` (ours, a lower-case GUID, ignored on create),
  `documentId`, `pageNumber`, `xPosition`, `yPosition`, the anchor fields
  (§6), `tabLabel`, `name`, `tooltip`, `locked`, `required`, `tabOrder`,
  `recipientId` (must equal the recipient that holds the tab, else the item
  fails with `INVALID_REQUEST_PARAMETER`).
  `name` and `tooltip` are stored as sent (or, for a transformed field, as
  §7.3 maps them) and answered only by the types whose definition declares
  them (§5.6). The exception is a `radioGroup`: its definition declares
  `tooltip` (and no `name`), but signxline keeps no group-level properties
  beyond `groupName` and `documentId`, so a group's `tooltip` is accepted,
  ignored and logged as an ignored field (by its name,
  `radioGroupTabs.tooltip`, once per account and process, as 1.3 design
  §8.8 logs the others), and not answered; a transformed radio group's
  tooltip (§7.3) is dropped. A `radio` declares neither. Its `value` (the
  group's definition declares one too) is accepted only when it is empty
  or equals the `value` of the radio the item selects; any other value is
  `INVALID_REQUEST_PARAMETER` on the item, because the selection is made
  by `radios[].selected` alone, and a group `value` that disagrees with it
  would leave unclear which radio is pre-selected (D-0145).
- **Size:** `width`, `height`, `scaleValue`, as §5.1 says per type;
  `scaleValue` is stored for `signHere` and `initialHere` and answered by
  them.
- **Text-like types:** `value`, `font`, `fontSize`, `bold`, `maxLength`.
- `signHere`, `initialHere`: `optional`.
- `checkbox`: `selected`. `radioGroup`: `groupName`, `radios`, each with
  `value`, `selected`, its own position or anchor fields, `locked` and
  `required`. `list`: `listItems` (`text`, `value`, `selected`).
- `numerical`: `numericalValue`, `minNumericalValue`, `maxNumericalValue`,
  `validationType`, `localePolicy` (§5.5).

Fields that change only how a tab looks or is navigated (`italic`,
`underline`, `fontColor`, `caption`, `disableAutoSize`, `templateLocked`,
`templateRequired`, the `…Metadata` objects, `anchorTabProcessorVersion`,
`source`, `status`) are accepted and ignored. Fields that would change what
is signed or who may fill a tab are refused when their value asks for
something, with `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming the field, by the
rule of 1.3 design §8.8: `conditionalParentLabel`, `conditionalParentValue`,
`shared`, `requireAll`, `requireInitialOnSharedChange`,
`shareToRecipients`, `concealValueOnDocument`, `validationPattern`,
`validationMessage`, `tabGroupLabels`, `customTabId`, `mergeField`,
`formula`, `handDrawRequired`, `isSealSignTab`, `stampType` other than
`signature`, `anchorTabScope`, and `senderRequired` when true (the spec
file: the sender must fill the tab before the envelope is sent, which
signxline does not enforce). D-0145 lists them; the matrix gets a row.

### 5.3 Checks

All numbers may be sent as JSON numbers or strings, as 1.3 accepts them.
Each failure is `INVALID_REQUEST_PARAMETER` on its item, with the path of
the field in the message, unless a code is named.

- `pageNumber`, `xPosition`, `yPosition`: integers, `pageNumber` at least 1,
  positions at least 0 (the spec file: "Must be an integer. May be zero";
  the public `tabs/fixed/` page: negative positions are an error).
  A tab has either `anchorString` or `documentId` with `pageNumber` and both
  positions; with neither, the item fails. With both, the anchor wins and
  the position fields are ignored (D-0145).
- A `radioGroup` must carry a `documentId`, also when its radios are placed
  by anchors, as it names the group (§5.7); without one the item fails.
  Its radios have no `documentId` of their own (the spec file's `radio`
  declares none): they lie on the group's document, and anchored radios are
  searched and placed there only (§6.2; D-0145, D-0146).
- `documentId` must name a document of the envelope
  (`DOCUMENT_DOES_NOT_EXIST`). Once the document's pages are stored
  (§8.2), the page must exist and the tab's top-left corner must lie on the page, in the
  displayed frame (1.4 design §5). Before that, the check runs in
  preparation (§9), or after the send in §9.4's `open`.
- `width`, `height`: integers from 1 to 10,000. `scaleValue`: a number from
  0.5 to 2.0 (the spec file).
- `tabLabel`: at most 500 characters (the spec file). `value`: at most 4000
  bytes (the spec file, `text`). `listItems` and `radios`: at most 1000
  each; at most one selected.
- `fontSize`: one of the spec file's `Size7` to `Size72`; `font`: one of its
  list. Both are stored for 1.6 and do not change the size except through
  D-0003.
- `value` by type: `numberTabs` a decimal number (optional `-`, digits,
  optional `.` and digits); `emailTabs` the address shape 1.3 checks;
  `numericalTabs` §5.5. On `signHereTabs`, `initialHereTabs`,
  `dateSignedTabs`, `fullNameTabs`, `firstNameTabs`, `lastNameTabs`,
  `emailAddressTabs`, `companyTabs` and `titleTabs` a sent `value` is
  ignored: the index page of EnvelopeRecipientTabs
  (`…/reference/envelopes/enveloperecipienttabs/`) marks the values of all
  nine as ones that cannot be set; the signer and completion fill them.
  That page contradicts itself on `listTabs`: its table of tab types says the
  value can be set, its table of properties says it cannot. signxline
  lets a sender pre-select a list item (`listItems[].selected`), as the
  spec file's `listItem` allows, and records the reading in D-0145.
- `locked=true` with an empty `value` on a type the signer fills is allowed;
  1.5 decides how it shows.
- **Who may hold tabs:** signers only (the public index page of the
  EnvelopeRecipientTabs group, `…/reference/envelopes/enveloperecipienttabs/`,
  says tabs apply to signers and in-person signers, and 1.3 refuses
  in-person signers). Non-empty tabs on a carbon copy fail
  that recipient with `INVALID_REQUEST_PARAMETER` (D-0145); on a certified
  delivery they are ignored (§4).
- **Limits** (D-0145): at most 1000 tab items in one request (D-0006), and
  at most 10,000 tabs in an envelope, counting every anchor match, radio and
  transformed field. One more is `INVALID_REQUEST_PARAMETER`, on the call or,
  in preparation, on the document that would add it.

### 5.4 Sizes and units

Positions and sizes are stored and answered as integer pixels of 1/72 inch,
which are PDF points in the displayed page frame (D-0002, D-0140). Values
computed from an anchor or a form field are rounded once, half away from
zero, at the end. A size not sent comes from D-0003:

| Types | Default width × height (pixels) |
|---|---|
| `signHere` | 140 × 40, times `scaleValue` |
| `initialHere` | 56 × 40, times `scaleValue` (sent `width`/`height` are scaled too) |
| single-line text types, `list` | 120 × line height |
| `note` | 200 × 3 line heights |
| `checkbox`, each radio | 12 × 12 |

The line height is `ceil(1.5 × fontSize)`, with `fontSize` 11 when none is
sent, so 17 pixels by default. A transformed field keeps the size of its
widget (§7). The public pages read for this plan give no default sizes
(§16), so all of these are D-0003's.

### 5.5 `numericalTabs` and `localePolicy`

The public number-fields page (`…/concepts/tabs/number-fields/`, read
2026-12-21) and the spec file give these rules:

- `numericalValue` is a decimal with at most two fraction digits (the page:
  no supported format has more), between `minNumericalValue` and
  `maxNumericalValue`, whose defaults and outer bounds are -999999999.99 and
  999999999.99 (the page and the spec file). A value outside, or a bound
  outside those, is `INVALID_REQUEST_PARAMETER` on the tab.
- **How `numericalValue` is written** (D-0145). The page's request example
  sends it plain (`20000`) and its stored example holds thousands separators
  (`-50,000.00`); it does not say what input is accepted. signxline accepts
  an optional `-`, digits either plain or in comma-separated groups of
  three, and an optional `.` with one or two digits; anything else is
  `INVALID_REQUEST_PARAMETER`. It answers the value as the page's stored
  example shows it: comma thousands separators and two decimals
  (`-50,000.00`), whatever the locale.
- `validationType` is `number` or `currency` (any case), default `number`.
- `value` is computed from `numericalValue` and answered; a sent `value` is
  ignored.
- **Formats.** The names the spec file lists for `currencyPositiveFormat`
  and `currencyNegativeFormat` spell their layout (`CSym`, `Space`, the
  thousands and decimal separators `Comma`, `Period`, `Space`, `Quote`,
  `Minus`, `OPar`/`CPar`, `Leading`); each listed name is implemented as it
  spells. A positive and a negative format that use different thousands or
  decimal separators are `INVALID_REQUEST_PARAMETER` on the tab, as the page
  says such a pair is an error, also when one of them comes from the
  culture. A `number` value uses the separators and the sign style of the
  formats in force, without the symbol: the page's number example with an
  explicit negative format in parentheses is `(50.000,00)`.
- **Culture defaults** (D-0145), for `Default` or a missing format:

  | `cultureName` | Currency, positive and negative | Number | Currency |
  |---|---|---|---|
  | `en`, or none | `$1,234,567.89`, `($1,234,567.89)` | `1,234,567.89`, `(1,234,567.89)` | `USD` |
  | `fr` | `1 234 567.89 €`, `-1 234 567.89 €` | `1 234 567.89`, `-1 234 567.89` | `EUR` |
  | any other | as `en` | as `en` | `USD` |

  The `fr` row is the page's example for that culture. The `en` row is
  ours, built from the page's default U.S. stored value `($50,000.00) USD`
  (with `useLongCurrencyFormat`) and the spec file's example `($ 1,234.56)`;
  the two differ in the space after the symbol, and the row follows the
  page. The page says that without a policy the sender's own locale policy
  applies; signxline
  has no user settings, so `en` stands in for it, and every other culture
  falls back to `en` too. Both are differences, in the matrix.
- **Currency symbol** from `currencyCode` (any case): `USD` `$`, `EUR` `€`,
  `GBP` `£`, `JPY` `¥`; any other code of the spec file's list is written as
  its three letters in the symbol's place; a code not in that list is
  `INVALID_REQUEST_PARAMETER`.
- `useLongCurrencyFormat=true` appends a space and the three-letter code,
  as the page's example `($50,000.00) USD` shows.
- The rules and both tables live in `signxline-core`, so 1.5 applies the
  same ones to what a signer types, and each row has a unit test.

### 5.6 Reading tabs back

`EnvelopeRecipientTabs` and `EnvelopeDocumentTabs` group tabs by list, as
the spec file defines them. Each tab answers, of the following, only those
its type's definition in the spec file declares (the contract check refuses
any other property, 1.3 design §10): `tabId`, `recipientId`,
`recipientIdGuid`, `documentId`, `pageNumber`, `xPosition`, `yPosition`,
`width`, `height`, `tabType`, `tabLabel` (the type's name when none was
sent, as the spec file says), `status` `active`, the stored fields, and its
anchor fields when it came from an anchor. Numbers are strings, as in 1.3.
So, for example, `signHere` answers no `locked` or `required`, `checkbox`
no `value` and `list` no `name`. A `radioGroup` declares no `tabId`,
position, size or `errorDetails`: it answers its `groupName`, recipient,
`documentId`, `tabType` and `radios`. It does not answer the `tooltip`
or `value` its definition declares: the tooltip is ignored on input
(§5.2), and the group keeps no value of its own, as the selection is
stored and answered on the radios (each answers `selected` and its
`value`), so a group `value` would only repeat the selected radio's
(D-0145). A `radio` follows the same rule: it
declares, among others, a `tabId`, a position, `locked`, `required`, the
anchor fields and `errorDetails`, but no `width` or `height`, so radio
sizes are stored (D-0003, for 1.5 to draw) and not answered (D-0145).
An anchor tab that is not placed yet (a draft before its preparation) is
answered once, with its source's `tabId` and its anchor fields and
without `documentId`, `pageNumber` or a position; a `deleted` source
(§6.6) is not answered. A pending anchored radio is answered the same way,
inside its group (which answers its `documentId`), with its anchor fields
and no position. `GET …/documents/{documentId}/tabs` takes
`page_numbers` (a comma list of page numbers; anything else is
`INVALID_REQUEST_PARAMETER`) and ignores `include_metadata`; it filters
radios by their own page, and leaves out a radio group none of whose
radios is left.

**Order** (D-0145). The spec file's definitions do not fix an order, so
signxline fixes one, used by every tab read and by form data (§5.8): the
lists come in the order of §5.1's table (`signHere`, `initialHere`,
`dateSigned`, `fullName`, `firstName`, `lastName`, `emailAddress`,
`company`, `title`, `text`, `email`, `number`, `numerical`, `date`,
`note`, `checkbox`, `radioGroup`, `list`), which is the order of
`TabType` in `signxline-core`. Within a list, tabs come in the order they
were stored, and a type's unplaced anchor sources follow its placed tabs,
in the order of their `tabId` (the order the store reads them in; a
source keeps no order of storing). In a radio group, its unplaced
anchored radios follow its placed radios.

### 5.7 Changing tabs

- **When:** on a draft not in the recycle bin, always; on a `sent` or
  `delivered` envelope, only the tabs of a recipient who is still `created`
  (routing has not reached them). The reference page of
  `Recipients_PutRecipientTabs` (first part, read 2026-12-21) makes an update
  of a tab whose recipient is not `created` an error and sends changes after
  the send through a correction flow signxline does not have, and SP1 design
  §6.1 allows after the send only "the operations the docs allow". So a
  recipient who is `sent` or later cannot get tab changes, although D-0133
  lets such a recipient itself still change; the same rule holds for `POST`
  and `DELETE` (D-0145). Otherwise `ENVELOPE_INVALID_STATUS`: for the whole
  call when the envelope's state is the cause, on the item when the
  recipient's is.
- **Answers:** `POST` `201`, `PUT` and `DELETE` `200`, each with the tabs of
  the request and an `errorDetails` on each failed item (the reference
  pages, D-0006).
- **`POST`** adds tabs, with the checks of §5.3. On a draft, anchors are
  placed by the next preparation. After the send the documents are fixed,
  so anchors are placed inline, in the request, with the worker (§9.4).
- **`PUT`** changes tabs named by `tabId` in the list of their type. A
  `tabId` the recipient does not hold, or one sent in the list of another
  type, is `TAB_DOES_NOT_EXIST` on the item (signxline's own code, D-0149).
  It may change every field of §5.2 except the anchor fields, `tabId` and
  `recipientId` (the reference page: some anchor fields may be set in a
  `POST` only). A `value` on a type whose value cannot be set (§5.3) is
  ignored, as the page marks those values. Every change of a tab's
  position, whatever its origin, is checked at once against the stored
  pages of its document, as an added fixed tab is (§9.2's table), and fails
  the item with `INVALID_REQUEST_PARAMETER` when the corner leaves its page.
  After the send, a move of a tab, or a change of its `documentId`, onto a
  document without stored pages (sent before this plan) first runs §9.4's
  `open` on that document, inline, and is then checked against the pages
  it stores (D-0145).
  The position of a tab placed by an anchor may change: the tab is then
  detached from its source and is a fixed tab from then on (§6.6). The
  position of a transformed tab may change too, but it stays a transformed
  tab, and the change lasts as any change to a transformed tab does
  (below). An anchor tab not placed yet is answered with its source's
  `tabId` (§5.6); a `PUT` naming it changes the source's other fields, and
  a `DELETE` naming it deletes the source.
- **Transformed tabs** on a draft may be changed and deleted like others,
  and such a change clears no mark (§9.2). It lasts until something remakes
  the transformed tabs: a change of the documents, of a tab that did not
  come from a transform, or of the recipients (§9.2's table). Then the
  caller's changes to them are lost and they get new `tabId`s (D-0147).
- **`DELETE`** deletes the tabs named by `tabId`; an unknown one is
  `TAB_DOES_NOT_EXIST` on the item. A group item names its group (below)
  and deletes the radios it lists, by `tabId`; a radio the named group
  does not hold is `TAB_DOES_NOT_EXIST` on that radio, and the item's other
  radios are deleted. A group goes when the caller deletes its last radio
  and none of its radios' anchor sources is `pending` or `placed`, so
  deleting a whole group lists all its radios. Nothing else deletes a group
  for having no radio: when a document change deletes its placed radios
  (§6.6), it stays for them to be placed again. Deleting the group's
  document deletes the group and the anchor sources of its radios.
- **Radio groups.** The spec file's `radioGroup` has no `tabId`, so in `PUT`
  and `DELETE` a group is named by its `groupName` together with its
  `documentId` (both declared by `radioGroup`) within the recipient, and a
  radio by its `tabId`. As the pair names the group, a `PUT` cannot change
  `groupName` or `documentId`; it changes the radios it lists, and a radio
  the named group does not hold is `TAB_DOES_NOT_EXIST` on that radio. So
  that the pair names one group (`groupName` compared byte for byte, here
  and in the duplicate check below), a second group with
  the same `groupName` and `documentId` on one recipient is refused with
  `INVALID_REQUEST_PARAMETER` on the item, on create, on `POST …/tabs` and
  on `POST` and `PUT …/recipients`; a transform that would make such a pair
  fails its document the same way (§7.2). A group item without radios is
  refused, for the whole call, with `INVALID_REQUEST_PARAMETER`. A group the
  recipient does not hold is `TAB_DOES_NOT_EXIST`. A `radioGroup` has no
  `errorDetails` either, so the error of a group item is answered on each
  of its radios' `errorDetails` (D-0145).
- Every change (one call) appends one audit event in its transaction, naming tabs by
  `tabId` and type only, never by label or value (1.3 design §8.6), and is a
  compare-and-set on the envelope's version (D-0137). Multi-item rules are
  D-0006's.

### 5.8 Form data

`GET …/envelopes/{envelopeId}/form_data` (`FormData_GetFormData`) was added
after the maintainer's answer (§18, question 1). Sub-project 1 lists it
(SP1 design §1, conformance scenario 9, and §2), and it reads the tabs of this
plan. It reads stored rows only: no worker request runs, no document is
opened, and nothing is written. Its reference page
(`…/reference/envelopes/envelopeformdata/get/`, read 2026-12-24) and the
spec file's `envelopeFormData`, `recipientFormData`, `formDataItem` and
`prefillFormData` are the sources, with the how-to page the reference page
links (`…/how-to/get-envelope-tab-values/`, read 2026-12-24). Neither page
says which tabs an item stands for or how a check box, radio or list value
is written (the how-to's example answer has empty `formData` lists), so
those points are D-0145's.

- **Access.** Behind the bearer check, `AccountGuard` and D-0130, as
  `GET /envelopes/{envelopeId}`: an envelope that does not exist, is
  purged or is not visible to the caller is `ENVELOPE_DOES_NOT_EXIST`, and
  an envelope ID that is not valid is answered as that operation answers
  it. The page and the spec file let the sender read form data, and also
  a caller the envelope is shared with, and a full admin of the account
  who is a recipient of that envelope; they need an account setting that
  lets senders download form data. signxline has no such setting and no
  sharing, and lets every caller who sees the envelope read it: its
  sender, or any admin of the account, a recipient of it or not (D-0130).
  These are matrix lines. The page lists no query parameters; none are
  read.
- **States.** Every state in which `GET /envelopes/{envelopeId}` answers
  the envelope, a draft before its preparation included. The page speaks
  of envelopes in process, completed or cancelled, and the spec file lists
  `created` among the statuses this answer carries, so a draft is answered
  too (D-0145).
- **The answer** (`200`, `envelopeFormData`; strings, as in 1.3):
  - `envelopeId`; `emailSubject` and `status` as
    `GET /envelopes/{envelopeId}` answers them; `sentDateTime` as that
    operation answers it, so left out on a draft.
  - `recipientFormData`: one item per recipient, in the order
    `GET …/recipients` answers them, with `recipientId`, `name`, `email`,
    and `SentTime`, `DeliveredTime`, `SignedTime` and `DeclinedTime` taken
    from the recipient's stored sent, delivered, completed and declined
    times, in the format 1.3 answers times, each left out when the
    recipient has none. Its `formData` holds one item per tab of that
    recipient, in the order of §5.6 ("Order"), which
    `GET …/recipients/{recipientId}/tabs` answers too, and is an empty
    list for a recipient without
    tabs (a carbon copy or a certified delivery, §5.3).
  - `formData`: the items of every recipient's `formData`, recipient after
    recipient in the same order. The spec file says only that it holds
    form data items; this reading is D-0145's.
  - `prefillFormData` is left out. Its items stand for prefill tabs, and
    `prefillTabs` is one of the lists §5.1 refuses, so it would always be
    empty; its sender fields only describe those items.
- **An item** (`formDataItem`) stands for one tab as
  `GET …/recipients/{recipientId}/tabs` answers it (§5.6): an unplaced
  anchor source once, each placed match as its own item, and a `deleted`
  source or a dropped anchor (`anchorIgnoreIfNotPresent`) not at all.
  - `name`: the tab's `tabLabel` as stored (the type's name when none was
    sent, §5.6); for a radio group, its `groupName`. The page calls it the
    name of the form field; the label is what names a tab's data, and what
    a transformed field's name becomes (§7.3).
  - `value`: the value as stored. For the text-like types, the stored
    `value`; for `numerical`, the `value` §5.5 answers; for a `checkbox`,
    `"true"` or `"false"` from `selected`, as signxline answers booleans;
    for a radio group, the `value` of its selected radio; for a `list`, the
    `value` of its selected item, as §7.3 already treats a list's value.
    It is `""` when nothing is stored or selected, and for the nine types
    whose value cannot be set (§5.3).
  - `originalValue`: the same as `value`. The page calls it the initial
    value; until 1.5 keeps what a signer enters, the stored value is both.
  - `listSelectedValue`: on a `list` only, the same as its `value`.
  - `numericalValue` and `originalNumericalValue`: on a `numerical` tab
    only, its `numericalValue` as §5.5 answers it.
  - `errorDetails` is left out: no item has an error of its own.
- **Errors.** Only those above: nothing is parsed or rendered.
- **Contract.** The operation is added to `api/operations.yaml` with its
  reference page, and `make api` writes it into `api/esignature.yaml` with
  its `x-source` (§4). Every answer in the HTTP tests is checked against
  it, and the isolation suite covers it (§14).
- **What 1.5 adds.** 1.5 keeps the values a signer enters beside those
  sent. Then `value`, `listSelectedValue` and `numericalValue` answer what
  the signer entered, `originalValue` and `originalNumericalValue` keep
  the value as stored here, and `DeliveredTime`, `SignedTime` and
  `DeclinedTime` fill as recipients act. One function builds an item from
  a stored tab, and 1.5 changes only it.

## 6. Anchor tabs

### 6.1 Fields

`anchorString`, `anchorXOffset`, `anchorYOffset`, `anchorUnits`,
`anchorIgnoreIfNotPresent`, `anchorCaseSensitive`, `anchorMatchWholeWord`,
`anchorAllowWhiteSpaceInCharacters` and `anchorHorizontalAlignment`. The
last two are not in SP1 design §2.3; the library supports both and the
spec file documents both, so the API accepts them (1.4 design §13, D-0146).

### 6.2 Search

- One `find_anchors` call per document, with all distinct queries of the
  envelope that are not yet placed (1.4 design §13). A query is the
  anchor string with its three matching flags; two tabs with the same query
  share its matches.
- Every document of the envelope is searched, in document order, and every
  match places a tab, as the public auto-place page says ("every instance").
  A `documentId` sent with an anchor tab does not limit the search
  (D-0146), with one exception: the anchored radios of a `radioGroup` are
  searched and placed in the group's `documentId` only, as that document
  names the group (§5.3, §5.7).
- Defaults, as the spec file and D-0141 give them: case-insensitive, not
  whole-word, extra whitespace allowed.

### 6.3 Position

With `first` and `last` the boxes of the match's first and last glyph (1.4
design §6.4), all in points of the displayed frame:

- `anchorHorizontalAlignment` `left` (default): x = `first.x` + x offset.
  `right`: x = `last.x + last.width` + x offset, the right edge of the
  anchor. The spec file says the tab's left side is aligned "with the last
  character"; the public auto-place page says the offset is measured from
  the anchor's right edge. This plan takes the right edge and logs the
  reading in D-0146.
- y = `first.y` (the top of the anchor, D-0140) + y offset.
- Offsets are decimal numbers, negative allowed, in `anchorUnits`:
  `pixels` (default) and `points` 1, `inches` 72, `mms` 72/25.4, `cms`
  720/25.4 per unit. `points` is in SP1 design §8 but not in the spec
  file's list; it is accepted as a synonym of `pixels`, because both are
  1/72 inch (D-0146). Any other unit is `INVALID_REQUEST_PARAMETER`.
- The result is rounded (§5.4). A tab whose top-left corner falls outside
  its page fails, as a fixed tab would (D-0146).

### 6.4 Not found

- A query with no match in any document: the envelope's preparation fails
  with `ANCHOR_TAB_STRING_NOT_FOUND` (status `400`), naming the first
  document, unless every tab with that query has
  `anchorIgnoreIfNotPresent=true`; those tabs are then dropped and not
  answered in reads. The public auto-place page says that an error is
  returned and names no code, and the public error pages list none for it.
  The code and its status appear in issues #6 and #8 of DocuSign's
  MIT-licensed `docusign/sample-app-emr-java`, where a DocuSign member
  explains it as the anchor string not being in the document; the
  maintainer chose it on that source (§18, question 4). The message is
  signxline's own words (D-0149).
- A document whose text cannot be searched (the search hits a limit of 1.4
  design §3.5 or of the worker, or fails inside the library) fails with
  `ANCHOR_TAG_PROCESSING_FAILURE`, which the public troubleshooting page
  documents for text that cannot be extracted for anchors.

### 6.5 Limits (D-0146)

The cost of a query is at worst the length of the text times the length of
the anchor (1.4 design §13). The public pages give no limits. So:

- an `anchorString` has at most 200 characters after trimming, and may not
  be empty;
- an envelope has at most 100 distinct queries;
- one anchor tab places at most 1000 tabs.

The first two are checked on the request (`INVALID_REQUEST_PARAMETER` on the
item), the third in preparation (on the document where the 1001st match
falls). The worker's CPU and wall-clock limits bound the rest.

### 6.6 Anchors on a draft whose documents change

An anchor tab as sent is kept as its *source*. Preparation places each
source that has not been placed: the first match keeps the source's
`tabId`, each further match is a new tab with its own `tabId`. These tabs
are ordinary tabs from then on. A placed tab whose position the caller
changes (§5.7) is detached from its source: it is a fixed tab, kept when the
source is placed again. When the detached tab is the one that holds the
source's `tabId` (its first match), the source takes a new `tabId` in the
same write, and its other placed tabs follow it, so a detached tab and a
source never share an ID: once the source is pending again it is answered,
changed and deleted under its new ID, and a `PUT` or `DELETE` of the
detached tab's ID touches only that tab. A source is `pending` (not placed yet), `placed`,
`absent` (not found, with `anchorIgnoreIfNotPresent`) or `deleted`: it
becomes `deleted` when the caller deletes the last tab still placed from
it, moves it (which detaches it), or deletes the source while it is pending
(§5.7). A `deleted` source is never placed again.

When a draft's documents change (a document added, replaced or deleted),
every tab placed by an anchor is deleted and every source that is not
`deleted` becomes unplaced (`pending`) again, so that the next
preparation searches the new documents. Changes made to the second and
later matches since the last preparation are lost, and they get new
`tabId`s. The first match takes the source's `tabId`, which no detached tab
holds (above); changes made to it are written to the source as well, so
they stay, on every match placed again, except that a radio is selected
on one match at most. When a form field has the label of a tab of an
anchor, or of an absent one, the transformed tabs are made again too
(§9.2), as the field may need its own tab then. Once the envelope is
sent, documents cannot change, and no preparation moves a placed tab again. D-0146 records this.

## 7. `transformPdfFields`

### 7.1 When

For each document with `transformPdfFields=true` (stored per document from
now on; 1.3's envelope-level flag, set when any document asks, stays as it
is), preparation reads its form fields with `form_fields`. Tabs are made
from them (§7.2, §7.3). Then, if the document has fields,
`remove_form_fields` writes the working copy. "Has fields" is what
`form_fields` answers, and it leaves out a field shown on no page: a
document whose only fields are shown nowhere keeps them and gets no
working copy, and as they show on no page they make no tab and draw
nothing. The working copy is stored in the
document's `working_blob_id` (the `pdf_blob` of SP1 design §4) and used from
then on for page images, anchors and 1.6. The original bytes stay as they
are, for the archive. A transform always reads the original, also when the
document is transformed again (its mark cleared by a change of §9.2's
table, or set by another build): the working copy has no fields left. A
document transformed again loses its earlier working copy, the images
cached of it and its transformed tabs in the same write that stores the
new ones.

SP1 design §7 asks to "normalise to a working copy" every PDF. This plan
writes one only for a transformed document: for every other document the
original is the working copy, because nothing in 1.4b changes it, and the
stamp check (§9.3) has already shown that 1.6 can rewrite it (D-0147).

- `has_signatures` is asked first. A signed document with
  `transformPdfFields=true` fails with `UNABLE_TO_LOAD_DOCUMENT`: removing
  the fields deletes their signatures (D-0144), and the public
  troubleshooting page uses that code for processing that would break an
  existing signature (D-0147). This holds whatever a later call of the same
  worker request answers: an error after a `true` from `has_signatures`
  does not replace it.
- `CannotRewrite` from `remove_form_fields` fails the document with
  `PDF_VALIDATION_FAILED`. The file opened, but it cannot be rewritten, and
  1.6 would fail on it after everyone signed (D-0142, 1.4 design §13).
- Without `transformPdfFields`, form fields stay in the document and are
  drawn in page images; they are not tabs.

### 7.2 Which tab type

The public pdf-transform page (read again 2026-12-21) chooses the type by
the field's name alone. A name that contains, anywhere, one of its fragments
directly after `Docusign` or `eSign` gives that type. The page writes the
prefixes `Docusign` (older material writes `DocuSign`) and `eSign`, and does
not say whether case counts. `Docusign` and the fragment are compared
without regard to ASCII case. `eSign` is compared exactly as the page
writes it: without regard to case it would occur inside everyday words
(`DesignDate`, `ResignNumber`, `RedesignNote`) and make them typed tabs,
and a `number` tab made that way fails its document when the value is not a
number (D-0147). The longest fragment wins, so `SignHereOptional` beats
`SignHere`:

| Fragment | Tab |
|---|---|
| `SignHere`, `SignHereOptional` | `signHere`, the second with `optional=true` |
| `InitialHere`, `InitialHereOptional` | `initialHere`, likewise |
| `DateSigned`, `FullName`, `FirstName`, `LastName`, `EmailAddress`, `Company`, `Title`, `Number`, `Date`, `Note`, `List`, `Checkbox`, `Radio` | that type |
| `IgnoreTransform` | no tab; the field is still removed |
| `EnvelopeID`, `SSN`, `ZIP5`, `ZIP5DASH4`, `Approve`, `Decline`, `View`, `SignerAttachment`, `SignerAttachmentOptional` | refused: the document fails with `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming the tab type, not the field (D-0147) |

A field without a fragment becomes a data field, a `text` tab, whatever its
kind, as the page says: a check box, a radio button, a choice or an
unsigned signature field included. Its `value` is the field's value as the
library reads it (a check box's on-state when checked, else empty; a
multi-select joined with newlines). `PushButton` and hidden fields make no
tab, because they carry nothing to fill. The fragment decides the type even
when the field's kind does not fit it (`Checkbox` on a text field gives a
`checkbox` tab, unchecked unless the value is the on-state). Mapping by kind
would be more useful for check boxes, but it is not what the page
describes, and the maintainer chose to follow the page (§18, question
5 (b)), so no matrix row is needed for it.

A radio button with the `Radio` fragment: the buttons that share a field
name make one `radioGroup`, named by the field, each button a radio whose
`value` is its on-state. A group whose `groupName` and `documentId` equal
those of another group of the same recipient fails the document with
`INVALID_REQUEST_PARAMETER` (§5.7, D-0147). A `List` field: a `list` whose `listItems` are the
choice's options.

### 7.3 Properties and recipient

- The public page maps name to `tabLabel`, tooltip to `name`, read-only to
  `locked`, required to `required`, default value to `value` and maximum
  length to `maxLength`. The field's current value, when it has one, is the
  `value` instead (the page says the tab keeps the field's value); a check
  box or radio sets `selected`. The position and size are the widget's
  bounds, rounded (§5.4). A widget partly on its page is moved so that its
  top-left corner is on it; one of a data field that rounds to zero size
  makes no tab unless the field is required; a field of zero size that is
  required or has a fragment, and a widget wholly off its page, fail the
  document (D-0147). A widget without a name gets the type's name as
  `tabLabel`.
- **A field whose name equals the `tabLabel` of a tab the sender gave**
  (case-sensitive, as the spec file's `transformPdfFields` and the public
  page say; the label as stored, so a tab sent without one matches by its
  type's name, §5.6; an anchor source counts once, by its own label while
  it is pending and by those of its tabs once placed, and not at all when
  its anchor is not found; transformed tabs are
  not the sender's) makes no tab of its own. Its value is document text, untrusted, so it gets the
  checks a value sent by the caller gets, and is never stored without
  them (D-0147). The first of these that applies decides:
  - two or more of the sender's tabs carry the label: the document fails
    with `INVALID_REQUEST_PARAMETER`, as nothing says which tab the value
    is for;
  - the tab's type takes no `value` from the sender (the nine of §5.3,
    `numerical`, whose `value` is computed, §5.5, and `checkbox`, which has
    `selected` and no `value`): the document fails the same way;
  - the sender gave the tab a value (for a `list`, selected an item): the
    field's value is not used;
  - the field has no value (neither a current nor a default one): nothing
    is written;
  - otherwise the value must pass the check of §5.3 for a sent value of
    that type (at most 4000 bytes; a `number` a decimal number; an `email`
    the address shape; a `list` the `value` of one of its items, which then
    becomes the selected one). If it fails, the document fails with
    `INVALID_REQUEST_PARAMETER`, the message naming the document and never
    the field; if it passes, it becomes that tab's `value`. It stays the
    field's value: when the transformed tabs are made again (§9.2), it is
    taken back first and comes from the fields as they are then, unless
    the caller changed it.
- **Every other tab goes to one recipient:** the document's
  `assignTabsToRecipientId` (public pdf-transform page), else recipient `1`.
  That recipient must be a signer of the envelope; if `1` does not exist or
  is not a signer, the first signer by routing order and then
  `recipientId` (SP1 design §7, "the first signer"). An
  `assignTabsToRecipientId` that names no signer fails the document with
  `INVALID_REQUEST_PARAMETER`. D-0147 records how the two sources were
  combined.
- A field whose name, tooltip, value, options or on-state holds U+0000
  fails the document with `INVALID_REQUEST_PARAMETER`, whichever database
  is used.
- Transformed tabs count toward the 10,000 of §5.3 and are checked like
  sent ones (a value that is not a number on a `number` tab fails the
  document).

### 7.4 On a draft whose documents change

Replacing or deleting a document deletes the tabs made from its fields and
its working copy; a replacement is transformed again by the next
preparation. A transformed tab the caller changed is replaced too.

### 7.5 On a draft whose recipients change

Who gets the transformed tabs depends on the recipients (§7.3). So on a
draft with a transformed document, adding or deleting a recipient, or
changing a recipient's `routingOrder` (which can change "the first signer";
1.3 refuses a change of a recipient's type), marks every transformed
document unprepared:
its transformed tabs and working copy are deleted, and the next preparation
makes them again from the original. Deleting the recipient who held them
deletes them at once, with its other tabs. After the send, a recipient's
transformed tabs stay with it, and deleting it deletes them (D-0133 allows
it only before the recipient acts). D-0147 records this.

## 8. Pages and page images

### 8.1 `GET …/pages/{pageNumber}/page_image`

- **Format:** PNG only (`image/png`, the only type the spec file lists for
  this operation), with `X-Content-Type-Options: nosniff` and
  `Cache-Control: private, no-store`. WebP stays with 1.5, as the
  maintainer agreed (§18, question 2).
- **Size:** `dpi` is an integer from 1 to 310, default 94. The spec file and
  the public reference page document that range and default for
  `Pages_GetPageImages` only; the reference page of `Pages_GetPageImage`
  gives neither, so this operation takes the same (D-0148). The
  scale is `dpi / 72` pixels per point. `max_width` and `max_height`
  (integers of at least 1) lower the scale until the image fits, which the
  spec file describes as recalculating the dpi. The result is then lowered
  further, if needed, to the library's limit (8192 pixels a side, 32 million
  pixels, 1.4 design §7), so a giant page gives a smaller image instead of
  an error. The library gets `RenderSize::Scale`, or `RenderSize::Width` for
  the three widths below.
- **The three widths** of SP1 design §7 (480, 960, 1600) are what the signing
  app (1.5) asks for: `max_width` of exactly one of them with no `dpi` or
  `max_height` renders at that width.
- `show_changes` and `prefer_svg` are accepted and ignored.
- **Pixels:** opaque RGB, 8 bits a channel (1.4 design §7: the render is
  opaque), so a PNG is at most about 3 bytes a pixel.
- **Errors:** a page that does not exist is `PAGE_IMAGE_NOT_FOUND` (public
  troubleshooting page), `0` included; so is a render that fails or passes
  a worker limit. A parameter out of range is `INVALID_REQUEST_PARAMETER`,
  and so is a `{pageNumber}` that is not a decimal integer (`a`, `-1`,
  `1.5`) (D-0148). A document that is not a PDF yet (1.7) is
  `PAGE_IMAGE_NOT_FOUND` too. No free image slot in time is `503` (§8.4);
  a protocol fault or a worker that cannot start is `500` (§10.3).
- The image is of the working copy when there is one (§7.1), else of the
  original. It shows what the file draws, annotations included (1.4 design
  §7), and no tabs.

### 8.2 `GET …/pages`

Returns `pageImages`: `pages` of the window, with `startPosition`,
`endPosition`, `resultSetSize`, `totalSetSize` and `nextUri` or
`previousUri` as the list operations of 1.3 page. Each page is a `page`:
`pageId` (a GUID of ours, kept until the document is sent again or
deleted; see "Page list" below), `sequence` (the
page number), `width` and `height` (pixels of the image sent), `dpi` (the
effective one: the asked `dpi` times every lowering below, rounded down, at
least 1; `dpi=310` lowered to 1600 pixels wide on a Letter page gives
188), `mimeType` `image/png` and `imageBytes`, the base64 PNG of the
page at that size. It is the image `page_image` returns for the same
parameters unless the lowering of this operation (below) made it smaller.

- **Page list.** A document's pages, with their `pageId`s, are stored by
  its preparation (§9.1) or, before that, by the first read that opens the
  document (a page request, or `open` after the send, §9.4). Such a read
  stores the list in one conditional insert: only if the document's
  current blob is still the blob it opened and no list is stored yet
  (`ON CONFLICT DO NOTHING`); otherwise it answers with the stored list. A
  read whose opened blob is no longer the current one (a preparation wrote
  a working copy, or the document was sent again, meanwhile) opens the
  current blob once more; if that changed too, the read answers
  `PAGE_IMAGE_NOT_FOUND`. A preparation locks the document row before it
  reads the stored list, keeps a list whose page count and sizes match what
  it opened, and replaces it otherwise. `pageId`s are kept until the
  document is sent again or deleted, the changes that delete the list in
  §9.2's table; a document sent again gets new ones (D-0148).
- **`imageBytes`.** The spec file and the public reference page describe it
  only as "the number of image bytes", while the operation "returns images".
  This plan carries the image, as the operation's purpose says; the
  maintainer agreed (§18, question 8), and D-0148 keeps it as an
  inference.
- **Window.** `count` defaults to 10 and may be at most 10;
  `start_position` is a page index from 0. `start_position=thumbnail` (the
  reference page offers it without saying what it returns) is
  `INVALID_REQUEST_PARAMETER` (D-0148). `nocache` is ignored, as the cache
  is never stale (§8.3).
- **Bytes of one answer** (D-0148). In this operation each image is lowered
  further, to at most 1600 pixels wide and 4 million pixels, so one PNG is
  at most about 12 MiB, and the worker's frame for it is capped at 16 MiB
  (§10.2). The images of one answer together hold at most 16 MiB before
  base64: the window ends at the page that would pass that, `endPosition`
  and `nextUri` say where to go on, and the first page of a window is always
  sent. So one answer holds at most about 22 MiB of base64 plus the JSON
  around it, and the server holds one such answer per request it serves.
  When the document's page list is stored, the window is rendered in one
  worker request, with no `open`, for pages that exist only; the child
  renders page by page, and the parent, which counts the bytes, does not
  read an image that would pass the budget: it kills the child and ends the
  window there. When it is not
  stored yet, a worker request with `open` alone runs first, and its list
  is stored as "Page list" says before the window is rendered.
- **Errors** (D-0148). The call answers whole or not at all: when the
  `open` of the document fails, or the render of any page of the window
  fails or passes a worker limit, it answers `PAGE_IMAGE_NOT_FOUND` and no
  page, as `page_image` does for that page (a caller can step past a bad
  page with `count=1`). No free image slot in time is `503` with
  `Retry-After: 5` and no body (§8.4); a protocol fault or a worker that
  cannot start is `500` (§10.3). A parameter out of range is
  `INVALID_REQUEST_PARAMETER`.

### 8.3 Cache

Images are stored as blobs of the envelope's account (encrypted, Plan 1.1),
with a `page_image` row, only for the three widths of §8.1 and the default
(`dpi` 94 with no maximum). Others are rendered each time.

- **Key:** the blob that was rendered (the working copy, or the original
  when there is none), the page and the width in pixels. A lookup uses the
  document's current blob, so a working copy that preparation writes (§7.1)
  makes every image of the original unreachable at once, and no read can
  meet a stale image.
- **Writes:** after the render, in a transaction that inserts the row only
  if the rendered blob is still the document's current one
  (`INSERT … SELECT … WHERE EXISTS`, `ON CONFLICT DO NOTHING`). A render
  that raced a preparation or a document change, or lost a race with the
  same render, inserts nothing and deletes its own object.
- **Clean-up:** rows reference their rendered blob without a cascade, so a
  blob that still has images cannot be deleted: the transaction that
  deletes a working copy or a replaced document's blob first locks the
  document row, then deletes its rows and their images' `blob` rows, and
  the objects are deleted after the commit, best effort; the sweep of 1.3
  design §8.3 catches the rest. The lock comes first because the `EXISTS`
  of an image insert reads that row under a share lock: an insert that
  committed first is then seen and its image returned for deletion, and
  one that comes later waits and then finds its blob no longer current, or
  its document gone, and inserts nothing. Preparation that writes a
  working copy updates the document row first and deletes the rows of the
  original in its transaction. The purge of a draft locks the document
  rows, then deletes them with the envelope.
- A cached image is served without starting the worker.

### 8.4 Access and slots

The caller must see the envelope (D-0130). Page operations work in every
state, a draft before preparation included: then the worker opens the
document for the request. Page requests use their own worker slots
(`image_workers`, §10.4), never those of preparation, so no caller can
starve a send by asking for images. A page request that waits longer than
its wall-clock limit for a slot answers `503` with `Retry-After: 5` and no
body (D-0148).

## 9. Preparation

### 9.1 What it does

1.3's `Preparer` hook (1.3 design §8.4) is replaced by a preparer that uses
the render worker. For an envelope it:

1. fails at once with the stored error if the envelope carries the
   migration's block (§9.2, "Envelopes from before this plan"); otherwise
   finds the documents that are not prepared (their mark is cleared, §9.2,
   or, on a draft only, was set by another build of the server) and the
   anchor sources that are not placed;
2. runs one worker request per document that needs one (§10.2), with the
   calls it needs: open (page sizes), `has_signatures`, for
   `transformPdfFields` `form_fields` and `remove_form_fields`, for
   unplaced anchors `find_anchors`, and the stamp check (§9.3);
3. computes, in `signxline-core`, the anchor tabs (§6), the transformed tabs
   (§7) and the check of every fixed tab against the page sizes;
4. writes, in one transaction with a compare-and-set on the envelope's
   version: the pages (a stored list is kept when it matches, §8.2), the
   working copies, the placed and transformed tabs,
   the documents' prepared mark with the server's build ID (§9.2), the
   cleared `preparation_error` and one audit event (`documents prepared`,
   naming document IDs only).

The first error stops it: `(code, documentId)`, as 1.3's hook returns.
The write fails closed: before it writes anything it checks that the
preparer answered all of its work, i.e. that every document of the work
has a result, that every anchor source of the work was either placed or
reported absent, and that every fixed tab lies on a document that has
pages, in its result or already stored for this build. If any of these fails, the call is a `500` and nothing is
written, whatever the preparer was.

### 9.2 When

- **`status=sent`** on create, and every send of a draft: inline, before the
  send's commit, within `api.send_budget_secs` (1.3, unchanged). A failure
  commits nothing (create) or leaves the draft a draft (send). SP1 design
  §6.2 says a send always runs preparation again. Here the send runs it
  again for everything whose result could have changed since the last
  preparation, and reuses the rest: the marks are cleared by every change
  that could change a result (the table below), a mark holds the build ID of
  the server that set it and, on a draft, counts only for the same build (a
  new build of the library can change results), and preparation is
  deterministic, so running it again would give the same result (D-0149).
  The build ID is the SHA-256 of the running executable
  (`CARGO_PKG_VERSION` is the same for every build between two releases),
  computed once at start in `apps/signxline` with `sha2` and passed into
  `ApiState`; the in-process test `Renderer` runs inside a test binary, so
  tests pass an ID of their own. On Linux the bytes are read through
  `/proc/self/exe`, which is the running file even after an upgrade
  replaced it on disk, and the child is started from the same link
  (§10.1), so the child is always the build the ID names. Elsewhere
  `current_exe()` gives a path, which after an upgrade may hold the new
  binary: the ID is read from it at start, and the pool refuses to start a
  child once that file has changed (§10.1), so a result never comes from a
  build other than the one the ID names; only a replacement between the
  process's start and that read goes unseen, and the matrix notes it. If
  the read fails, `serve` refuses to start. It reads the ID once, off the
  async runtime, after every check that can refuse a start and before it
  writes a signing key or binds a port, so a refusal leaves nothing behind. After the send, a mark of any build counts as prepared (§9.4).
- **A draft:** a `prepare_envelope` job is enqueued in the transaction of the
  create and of every change of its documents, tabs or recipients, with the
  dedupe key
  `prepare:<envelopeId>:<version>`. The job prepares at that version; when
  its compare-and-set loses, a newer job exists and it ends. Only an error
  that names a document is stored (every error preparation returns does,
  §9.1): as the envelope's `preparation_error`, code and `documentId` both
  set (§12), and
  `GET` answers it in that document's `errorDetails` (SP1 design §6.2; the
  spec file's `envelope` has no `errorDetails`, §4). The next change clears it. A job error that is not the
  document's (the store, a worker that cannot start) is retried by the
  queue, not stored.
- **The job's time.** `serve` runs the job in a worker pool of its own, with
  as many workers as `job_workers`, so a job that runs has its slot and no
  other kind of job waits for slow drafts. The jobs of one account share a
  lane, and at most half of the workers, rounded up, run one lane. The send
  budget does not hold for the job. Each document has its worker's limits,
  whose error is stored; a draft that takes more than 15 minutes in all is
  given up without an error and left to its send, or tried again if it was
  waiting for a worker then.
- Reads never wait for preparation: they answer what is stored.
- **What a change clears.** This is the one place that says it; §6.6, §7.4
  and §7.5 describe the consequences.

  A change clears the union of what every row it matches clears. Only a
  caller's change clears or enqueues anything: preparation's own writes
  (the placed and transformed tabs, the values that `tabLabel` matching
  gives to sender tabs, §7.3, pages, working copies, marks) clear nothing
  and enqueue no job.

  | Change on a draft | Clears |
  |---|---|
  | A document added, replaced or deleted (its bytes, `transformPdfFields` or `assignTabsToRecipientId` included) | that document's mark, its pages, working copy and transformed tabs; every anchor placement of the envelope (§6.6) |
  | A document deleted, or one changed while a tab holds a value that a form field gave it (§7.3) or an anchor's tab, or an absent anchor, has the label of a form field | also the mark of every document with `transformPdfFields`: a deleted document may have held the sender's tab that a field of another one matched, the value has to come from the fields again, and the anchor, placed again, may leave the field or take it |
  | A tab that did not come from a transform (fixed or anchor) added or deleted, or its `tabLabel` or `value` changed, on an envelope with a document that has `transformPdfFields` | the mark of every such document, because `tabLabel` matching (§7.3) gives field values to sender tabs: its transformed tabs are made again, edits to them are lost and they get new `tabId`s (D-0147) |
  | A transformed tab changed or deleted by the caller | nothing: the change stands until a row above or below remakes the transformed tabs |
  | An anchor tab added | also its own source, which is pending |
  | A fixed tab added, or any tab moved, whatever its origin | nothing more; it is checked against the stored pages at once, or by the next preparation if its document has none |
  | A recipient added or deleted, or its `routingOrder` changed | the mark, the transformed tabs and the working copy (with the images cached of it) of every document with `transformPdfFields`, in the change's own write (§7.5) |
  | Anything else (subject, custom fields, a tab's other fields) | nothing |

  After the send, documents cannot change and only §9.4 runs: for a
  `POST …/tabs`, and for a `PUT …/tabs` that moves a tab, or changes its
  `documentId`, onto a document without stored pages (§5.7).
- **Envelopes from before this plan** (D-0149): the migration marks no
  document prepared and enqueues no job. A draft is prepared by the job of
  its next change, or at its send. A sent envelope stays as it is: its tabs
  were ignored by 1.3, so it has none; `GET …/documents` answers no `pages`
  for a document until a read has stored them (§8.2); page images work, as
  they open the document, and the first one stores its page list; a
  `POST` of tabs to it runs `open` on each document without pages, inline,
  and stores only the pages (§9.4).
  1.3 stored `transformPdfFields` per envelope only (set when any document
  asked), so which documents asked is lost: the migration sets the new
  per-document flag to false everywhere, and gives each draft whose
  envelope flag is set and that has at least one document the
  `preparation_error` `INVALID_REQUEST_PARAMETER` on its first document and the block `preparation_blocked`, so that the sender sends its documents again with
  the flag where it belongs, rather than having some forms silently not
  transformed or others transformed without asking. A sent envelope with
  the flag keeps its forms as they are; the matrix says so. While the block
  is set, preparation fails at once with that error (§9.1 step 1), so a
  send fails with it and no other edit clears it; a change of the draft's
  documents clears the block, and the next preparation then runs.

### 9.3 The stamp check and `envelopeIdStamping`

Every document's working copy is stamped once in the worker with a fixed
test text of the stamp's length, and the result is thrown away. A
`CannotRewrite` or `UnsupportedText` fails the document with
`PDF_VALIDATION_FAILED`, so the failure comes at send and not after everyone
has signed (D-0142, 1.4 design §13). `envelopeIdStamping` is stored on the
envelope for 1.6; the check runs whether or not it is set, because 1.6
rewrites every document when it flattens.

### 9.4 Anchors after the send

A `POST …/recipients/{recipientId}/tabs` on a sent envelope, and a `PUT` of
it that moves a tab or changes its `documentId` (§5.7), run, inline, in
the preparation slots, under `api.send_budget_secs`, only this:

- `open` on each document the new or moved tabs need (a fixed or moved
  tab's document, every document for an anchor, the group's document for
  an anchored radio) that has no pages at all (sent before this plan), to
  store its pages;
- `find_anchors` for the new anchors, on the stored working copy or
  original;
- the check of every new or moved fixed tab against the pages, as on a
  draft.

It writes only those pages and the new placed tabs or the moved ones, with
the call's audit event. A
document's mark counts whatever build set it; no transform, stamp check or
rewrite runs, no working copy is written and no transformed tab is made or
remade, so §6.6 holds. A failure fails that item
(`ANCHOR_TAB_STRING_NOT_FOUND`
or `ANCHOR_TAG_PROCESSING_FAILURE`); the others commit (D-0006).

### 9.5 Converted documents

[Who builds what](../../paths/design-owners.md#proposed-owners) gives
anchors on converted documents to whichever of 1.4b and 1.7 merges second.
If 1.7 has merged first, this plan runs preparation on the converted PDF and
adds the test of an anchor in an HTML and a Word document (scenario 2).
Otherwise 1.7 does.

### 9.6 Tabs in Connect payloads

[Who builds what](../../paths/design-owners.md) gives tabs in Connect
payloads to whichever of 1.4b and 1.7 merges second. If 1.7 has merged
first, this plan adds the tabs of each recipient to the payloads 1.7 sends
when the configuration asks for them, with a test. Otherwise 1.7 does.

## 10. The render worker

### 10.1 Process

- **Child:** `signxline render-worker`, a hidden subcommand that reads no
  configuration file and opens no store. Before it reads its request it:
  sets a panic hook that prints nothing (1.4 design §3.4); blocks
  `SIGTERM`, `SIGINT` and `SIGHUP`, which whoever stops the server sends to
  its children too (Ctrl-C, systemd); on Linux, asks to
  be killed when its parent dies (`PR_SET_PDEATHSIG`), then checks that
  `getppid()` is still the process ID the parent passed as an argument and
  exits at once if not (the parent died before the `prctl`), closes every
  descriptor it inherited beside stdin, stdout and stderr, and sets
  `PR_SET_NO_NEW_PRIVS`; sets its resource limits, soft and hard alike so
  they cannot be raised: `RLIMIT_AS` (memory), `RLIMIT_CPU` (CPU time,
  hard one second above soft), `RLIMIT_FSIZE` 0 (it writes no file),
  `RLIMIT_CORE` 0, `RLIMIT_NOFILE` 3 (it opens no file or socket) and
  `RLIMIT_NPROC` 0 (it starts no process; the kernel does not hold root to
  it). The limits come as arguments
  from the parent. It starts no threads and runs no async runtime.
- **Parent:** a `RenderPool` in `apps/signxline` implements the
  `signxline-api` trait `Renderer` (§11). `PR_SET_PDEATHSIG` fires when the
  *thread* that started the child ends, and tokio's blocking threads end
  when idle. So every child is started by one dedicated spawner thread that
  lives as long as the pool. Dropping the pool ends the spawner, and its
  children die with it (`PR_SET_PDEATHSIG`), also one an in-flight request
  still holds; in the server the pool lives as long as the process. The
  async side asks the spawner over a channel and
  gets the child back. `kill_on_drop` and the async pipes need tokio's
  `Command`, which must be spawned inside a runtime, so the spawner thread
  holds the runtime's `Handle` and enters it (`Handle::enter`) while it
  spawns. Each request takes a slot, starts
  the child from the running executable, an empty environment, the
  working directory `/`, stdin and stdout as pipes, stderr to `/dev/null`
  (a dependency's message could quote the document) and `kill_on_drop`.
  Under the wall clock, which starts when the spawner is asked for the
  child, it writes the request, closes stdin and reads the replies, and it
  kills the child when the clock runs out. A child that is not started by
  then, or got less than half of the time because its start took the rest,
  is `Unavailable`: a slow start is not the document's fault. The spawner
  passes over an order whose request has ended. The slot is free again once
  the child is gone and reaped, also when the request was cancelled.
- **The running executable.** On Linux the child is started from
  `/proc/self/exe`: executing that link runs the same file as the parent
  even after an upgrade renamed a new binary over it, whereas
  `current_exe()` would then name `"… (deleted)"`, so that every start
  failed until a restart, or, had the path been overwritten, would start the
  new build under the old build's ID (§9.2). On other systems the pool uses
  `current_exe()`, records the file's identity at start (on Unix its device,
  inode, size and modification time; elsewhere its size and modification
  time) and compares it before every start: a file that changed is not
  started, and the request fails as `Unavailable` (`500`, logged as an
  error) until the server is restarted. Guards fail closed: a result never
  comes from a binary other than the one whose ID the marks record. Tests
  give the pool an executable of their own, which is used as given.
- One child per request. A request names one document and a list of calls
  on it, which the child runs in order, stopping at the first error. This
  refines 1.4 design §13 ("names one `Document` method"): sending a 25 MB
  document once per method would double the work of preparation.

### 10.2 Protocol (stdin and stdout)

Every message is a frame: one tag byte, a 4-byte big-endian length, then
that many bytes. `J` frames hold UTF-8 JSON (`serde_json`, unknown fields
refused), `B` frames raw bytes.

- **Request:** one `J` frame `{"v": 1, "calls": [...]}`, then one `B` frame
  with the document. Calls:
  - `open`: the page list (`PageInfo`);
  - `has_signatures`;
  - `form_fields`;
  - `remove_form_fields`: its output becomes the document that later calls
    of the same request use;
  - `find_anchors {queries}`;
  - `stamp_check {text}`: `stamp_all_pages`, keeping only the outcome;
  - `render {page, size}`: the child encodes the pixels as PNG, so only the
    compressed image crosses the pipe and the encoder runs under the limits.
- **Replies:** per call one `J` frame, `{"ok": ...}` or
  `{"err": "<PdfError variant>"}` with the variant's numbers only; after an
  `ok` of `remove_form_fields` or `render`, one `B` frame with the bytes.
  Then `{"done": true}`, and the child exits with 0.
- **Bounded replies.** The parent passes the caps the child must keep:
  `find_anchors` carries `max_matches_per_query` (1001) and
  `max_matches_total` (10,001), one above the limits of §6.5 and §5.3, and
  the child answers `{"err": "TooManyMatches"}` instead of a longer list;
  `form_fields` carries `max_fields` (10,001, one above the tab limit of
  §5.3) and `max_reply_bytes` (8 MiB), and the child answers
  `{"err": "TooManyFields"}` when the widgets pass the first or the reply
  it has built passes the second (a form with that much text is not one
  that can become tabs); both are `INVALID_REQUEST_PARAMETER` on the
  document, as the tab limit is. `render` carries no byte cap: the parent
  alone enforces the caps of the table below (and, for `GET …/pages`, the
  window's budget, §8.2), as it reads each frame's length before its body.
  `open`'s
  page list has no bound in 1.4 design §3.5: with widths and heights
  written as full-precision floats (about 90 bytes a page) it stays within
  the 4 MiB cap up to about 45,000 pages, and a file with more gives `TooLarge`, which
  fails the document safely (`PDF_VALIDATION_FAILED`).
- **Frame caps**, derived from those bounds, because the child has read a
  hostile file:

  | Reply | Cap |
  |---|---:|
  | `form_fields` (`J`): the child's own `max_reply_bytes` | 8 MiB |
  | any other `J` frame (at most 10,001 matches of about 150 bytes; a page list of about 90 bytes a page) | 4 MiB |
  | `remove_form_fields` (`B`) | twice `api.document_max_bytes` |
  | `render` for `page_image` (`B`): 32 million pixels, 3 bytes each | 100 MiB |
  | `render` for `GET …/pages` (`B`, §8.2) | 16 MiB |

  The parent reads a frame's length before its body; one over its cap is
  not read: the child is killed and the outcome is `TooLarge`, the
  document's fault like a limit (§10.3), not a server fault.
- **Other checks:** the replies must match the calls in number and kind;
  the PNG must start with its signature and its header must give the size
  asked for. Anything else is a protocol fault.
- No library type crosses the pipe as such: both sides use the protocol's
  own `serde` types in `apps/signxline`, built from and into the library's
  and the trait's types. The library stays without serialisation.

The child flushes each reply before it runs the next call: when a limit or
a crash ends it, the replies the parent has read tell which call was in
flight, and so which error to answer (§7.1, §11.2).

### 10.3 Outcomes

| What the parent sees | Outcome | Logged |
|---|---|---|
| All replies, exit 0 | the results | — |
| A `PdfError` reply | that error, mapped as §11.2 | variant |
| Killed by `SIGXCPU` | `Limit(Cpu)` | warn |
| Wall clock passed, killed by the parent | `Limit(Wall)` | warn |
| Killed by `SIGABRT` | `Aborted`: Rust aborts both on an allocation that fails under `RLIMIT_AS` and on a stack overflow, and the parent cannot tell them apart | warn |
| A frame over its cap (§10.2) | `TooLarge` | warn |
| Killed by `SIGTERM`, `SIGINT` or `SIGHUP`, or, for the job, by a `SIGKILL` the parent did not send | `Unavailable`, `500`; the job tries again | warn, with the signal |
| Exit code 3 or 4: the child found itself orphaned, or could not set a limit or guard, and read no request; or its exit cannot be read | `Unavailable`, `500`; the job tries again | error, with the code |
| Any other exit or signal before `done`, for a send and a page request a `SIGKILL` the parent did not send included | `Crashed` | warn, with the signal or code |
| A protocol fault after a normal exit | `Protocol`, answered as a server fault (`500`) | error |
| The child cannot be started, or not in time (§10.1), or (outside Linux) its executable changed since the start (§10.1) | `Unavailable`, `500` | error |

The child installs no handler for `SIGXCPU`, so with the default action it
ends at the soft CPU limit. If it inherited an ignored or blocked
`SIGXCPU`, it runs on to the hard limit and the kernel's `SIGKILL` ends it;
the parent does not read the child's CPU time to tell that `SIGKILL`
apart, so it is `Crashed`, still the document's fault (D-0149), except for
the job: it tries again, up to the queue's attempts, and stores nothing.

No log line holds bytes of the document or of a reply. A limit, an abort, an
oversized reply or a crash is the document's fault, never the server's: the request fails, the slot is
freed and the next request starts a fresh child.

### 10.4 Limits and configuration

A new `render` section (in `apps/signxline`'s configuration, checked with
the others at start):

| Key | Default | Range |
|---|---:|---|
| `send_workers`: slots for inline preparation (sends, tabs after the send) | 2 | 1 to 64 |
| `job_workers`: slots for the `prepare_envelope` job | 1 | 1 to 64 |
| `image_workers`: slots for the page operations | 2 | 1 to 64 |
| `memory_mib` (per child) | 2048 | 256 to 65,536 |
| `prepare_cpu_secs`, `prepare_wall_secs` (per document) | 20, 30 | 1 to 600 |
| `image_cpu_secs`, `image_wall_secs` (per request) | 10, 15 | 1 to 600 |
| `allow_unenforced_memory_limit` | false | §10.5 |

The memory default leaves room for the 1 GiB of decoded content the stamp
may hold (1.4 design §3.5) beside a 25 MB document. The CPU and wall limits
are per child; the send budget of 1.3 still bounds a send's whole
preparation, and waiting for a slot counts against it. A send that is
waiting for a slot, or for a child to start in it, when its budget ends answers `503` with `Retry-After: 5`
and no body, as a page request does (§8.4): the server was busy, and the
document is not at fault (D-0149). The three kinds of slot are separate,
so page requests and background jobs cannot hold the slots a send waits
for. One account holds at most half of a process's send slots, rounded up
(`send_workers.div_ceil(2)`, as the job's lanes in §9.2): its sends, its
tabs after a send and its completion trials (whose width is capped at that
share) wait for its own share first, then for a slot, and both waits count
as waiting for a slot, so a budget that ends in either answers `503`; tabs
after a send that waited answer `503` for the whole call (D-0149, #73).
A send slot asked for without an account is refused as a fault of the
server (`500`). Each process (`api`, `worker`, `all`) has its own slots (a process
without the API role starts no `send_workers` or `image_workers`; in the
role `all` the API and the `prepare_envelope` handler share the one pool),
so the memory children may use is at most the sum of its slots times `memory_mib`
per process (10 GiB with the defaults for `all`); the README says so.

### 10.5 Platforms

- **Linux** is the platform the server is built and tested for (CI runs on
  Ubuntu). Every limit of §10.1 applies.
- **macOS and other Unix systems:** `RLIMIT_AS` is not reliably enforced, and
  `PR_SET_PDEATHSIG` does not exist. CPU and wall-clock limits apply; the
  memory limit does not. `serve` refuses to start there unless
  `render.allow_unenforced_memory_limit` is `true`, and then logs a warning
  at start. Guards fail closed. So `make dev` refuses to start on a Mac until
  a contributor sets that key, or its `SIGNXLINE_*` override, on purpose;
  the plan decides whether `examples/dev.yaml` sets it (it is a development
  file only) and the README says which.
- **Windows:** only the wall clock applies, under the same setting. Job
  objects are left for later (§2).
- The desktop app does not use this worker (1.4 design §3.5; Plan 4.2
  decides).

### 10.6 Metrics

`signxline_render_seconds` (histogram, label `kind`: `prepare`, `image`,
`pages`), `signxline_render_failures_total` (label `reason`: `cpu`, `wall`,
`aborted`, `too_large`, `crashed`, `protocol`, `pdf`), `signxline_render_slots_waiting`
(gauge) and `signxline_page_image_cache_total` (label `result`: `hit`,
`miss`). No label holds an ID or a document value. [Who builds
what](../../paths/design-owners.md) proposes render metrics for 1.4b.

## 11. Crates and errors

### 11.1 Layout

- **`crates/signxline-core`:** the tab model (types, fields, checks, default
  sizes, units), anchor placement from matches, the transform mapping from
  plain field records, numerical values and `localePolicy`. No I/O, no
  dependency on `signxline-pdf`: it takes plain numbers and strings.
- **`crates/signxline-api`:** the eight operations, the tab parts of the
  existing ones, the new `Preparer`, and the trait `Renderer` with its
  request and result types. Tests use an in-process `Renderer` that calls
  `signxline-pdf` directly (a dev-dependency); `serve` never can, because
  `ApiState` takes a `Renderer` and the app builds only `RenderPool`.
  1.3's `Preparer` signature changes; its test doubles change with it,
  their assertions do not.
- **`crates/signxline-store`:** the migration and `Tx` methods of §12.
- **`apps/signxline`:** the `render-worker` subcommand, the protocol,
  `RenderPool`, the `render` configuration, the `prepare_envelope` job
  handler, the metrics, the build ID (§9.2). Its new normal dependencies:
  `signxline-pdf` (the child calls the library), `png`, `rustix` and
  `sha2`, which the maintainer accepted (§18, question 3).
- **`crates/signxline-pdf`:** unchanged.

### 11.2 Errors

Codes the public pages list, used with their meaning there:

| Code | When |
|---|---|
| `PDF_VALIDATION_FAILED` | `PasswordRequired`, `UnsupportedEncryption`, `Malformed`, `NoPages`, `CannotRewrite`, `UnsupportedText` in the stamp check, `TooComplex`, `Internal` (and any variant the library adds later: its `PdfError` is `#[non_exhaustive]`, and the worker reports an unknown one as `Internal`), a worker limit, abort, oversized reply (`TooLarge`) or crash while opening or checking a document |
| `UNABLE_TO_LOAD_DOCUMENT` | a signed document with `transformPdfFields` (§7.1); a preparation past the send budget (1.3, unchanged), unless it was waiting for a slot (`503`, §10.4) |
| `ANCHOR_TAG_PROCESSING_FAILURE` | the anchor search of a document fails or passes a limit (§6.4); `TooManyMatches` is `INVALID_REQUEST_PARAMETER` (§6.5), and so is `TooManyFields` (§10.2) |
| `PAGE_IMAGE_NOT_FOUND` | no such page, or its render fails or passes a limit (§8.1) |
| `DOCUMENT_DOES_NOT_EXIST`, `INVALID_RECIPIENT_ID`, `INVALID_REQUEST_PARAMETER`, `ENVELOPE_INVALID_STATUS`, `NOT_IMPLEMENTED_IN_THIS_RELEASE` | as 1.3 uses them |

A code a public DocuSign repository shows, in D-0149 and `ALL_CODES`
(the auto-place page documents the error but not its code; the code and
its status `400` appear in issues #6 and #8 of the MIT-licensed
`docusign/sample-app-emr-java`, §6.4; the message is signxline's own):

| Code | When |
|---|---|
| `ANCHOR_TAB_STRING_NOT_FOUND` | an anchor with no match and without `anchorIgnoreIfNotPresent` |

signxline's own code, in D-0149, the matrix and `ALL_CODES`:

| Code | When |
|---|---|
| `TAB_DOES_NOT_EXIST` | a `PUT` or `DELETE` of a `tabId`, or of a radio group's `groupName` and `documentId`, that the recipient does not hold, or of a radio that the named group does not hold (on that radio); the message names the item by its path in the request, never by text it sent |

Messages are signxline's own and name only IDs, the field path and the
error kind ("exceeds the processing limits"), never an anchor string, a
value or a field name of the document. Statuses follow D-0006 (`400`),
plus `503` for §8.4 and §10.4.

## 12. Data

One new migration, the same in both folders, **numbered at merge time**
(CONTRIBUTING, "Migration numbers"): `NNNN_pdf_server.sql`, numbered as the
next free number on `main` while the work runs (the store loads only
numbered files) and renamed at merge if `main` has gained a migration
meanwhile. No
merged migration changes.

- `envelope`: add `envelope_id_stamping` (bool, default false),
  `preparation_error_code` and `preparation_error_document_id` (both null,
  and a `CHECK` that they are both null or both set: a stored error always
  names a document, §9.2), and `preparation_blocked` (bool, default false; §9.2).
- `document`: add `transform_pdf_fields` (bool, default false for every
  existing row: 1.3 kept only the envelope's flag, set when any document
  asked, so the per-document choice cannot be recovered; §9.2 says what
  happens to such drafts), `assign_tabs_to_recipient_id` (null),
  `working_blob_id` (null, references `blob`, unique; the `pdf_blob` of SP1
  design §4), `prepared_build` (text, null: the build ID of the server that
  prepared it, §9.2; null is "not prepared") and `page_count` (null).
- The same migration gives every draft whose envelope flag is set and that
  has at least one document the `preparation_error` and
  `preparation_blocked` of §9.2, and enqueues nothing.
- `document_page`: envelope, document, page number, `page_id` (GUID,
  unique), displayed width and height in points (real), rotation. Primary
  key (envelope, document, page); deleted with its document. This is the
  `page_sizes` of SP1 design §4.
- `tab_anchor`: the anchor sources of §6.6. Envelope, `source_id` (the
  `tabId` its first match takes; a new one when the tab holding it is
  detached, §6.6), recipient, the group's `tab_id` for an anchored radio
  (deleted with its group), tab type, the anchor fields, the other
  sent fields (JSON), state (`pending`, `placed`, `absent`, `deleted`;
  §6.6). Deleted with its recipient.
- `tab`: envelope, `tab_id` (GUID, unique), recipient, type, `parent_tab_id`
  (a radio's group), `origin` (`fixed`, `anchor`, `transform`),
  `anchor_source_id` (null unless `anchor`), `transform_document_id` (null
  unless `transform`), `document_id`, `page`, `x`, `y`, `width`, `height`
  (integers; null only on a radio group), `label`, `value`, `locked`,
  `required`, `tab_order`, `props` (JSON of the type's other fields). Deleted
  with its recipient; indexes on (envelope, recipient) and (envelope,
  document, page).
- `page_image`: envelope, document, `rendered_blob_id` (the working copy or
  original that was rendered; references `blob`, without a cascade, §8.3),
  page, width in pixels, height, `blob_id` (the image, unique). Primary key
  (`rendered_blob_id`, page, width) (§8.3); deleted with its document too.

SQLite and PostgreSQL get the same columns with their own types, as 0004
does. Every new `Tx` method takes the account and filters by it, and has
`storetest` cases on both drivers, among them: the compare-and-set of a
preparation racing a tab change, the reset of anchors on a document change,
the cascade of a recipient's tabs, a detach that gives the source a new
`source_id` and moves its other tabs with it, the page-image race with a
preparation and with a document replaced or deleted, a page list stored
by a read racing a document change or a preparation, and the purge of a
draft with working copies and cached images. The purge and the blob sweep
know the two new kinds of blob.

## 13. Security

- Every byte of a document is parsed only in the child (SP1 design §13).
  The parent reads PDF headers (1.3) and PNG headers, nothing else.
- The child's replies are untrusted (§10.2).
- `Debug` of the new types shows lengths and IDs only: no tab value, label,
  anchor string, field name or value, no bytes. A test per type checks it,
  as 1.3 does for `PreparedInput`.
- The log test of 1.3 is extended: a create with tabs, anchors, a
  transformed document and a page request must not log a value, an anchor
  string, a field value or image bytes.
- Page images get the same headers as document downloads where they apply
  (`nosniff`; `Content-Disposition: inline`), and `Cache-Control: private,
  no-store`, because they show the document.
- The limits of §5.3, §6.5, §8 and §10.4 bound every request; each has a
  test at its edge.

## 14. Testing

- **Core (unit):** each tab type's checks, defaults and sizes (D-0003);
  units and rounding; anchor placement for both alignments, all units and
  negative offsets, on the four rotations; off-page refusal; the transform
  mapping for every fragment (any case after `Docusign`, after an exact
  `eSign`; everyday words such as `DesignDate` give no type), every kind
  without a fragment, and
  each refusal; `tabLabel` matching (a value given to the sender's tab
  only after the check of its type; two sender tabs with the label, a type
  that takes no value, and a value that fails, each failing the document);
  recipient choice, also with no signer at all; `numericalValue` bounds, every listed
  currency format, a mismatched pair, each culture and currency row and
  `useLongCurrencyFormat`.
- **Worker (in `apps/signxline`, with the real binary,
  `CARGO_BIN_EXE_signxline`):** the protocol round trip for each call; from
  a fake child, a frame one byte over each cap of §10.2 (`TooLarge`, the
  document's error, the child killed) and one exactly at it (read), and a
  reply of the wrong kind (`Protocol`); `find_anchors` with a
  one-character anchor in a document with more matches than the cap
  (`TooManyMatches`); `form_fields` on a built form of 10,002 widgets, and on
  one whose reply passes 8 MiB (`TooManyFields`); `open` on a built file of
  80,000 empty pages (`TooLarge`, the document refused, the next request
  served); on Linux the child started from `/proc/self/exe`, and
  elsewhere a changed executable refused before a start (the identity check
  tested on its own, on any Unix); a child started by the spawner thread
  exits when the
  parent is killed, and one whose parent ID does not match exits at once;
  and the brief's limit test: a PDF the test builds that draws one form
  XObject a million times passes a 1-second CPU limit; the same file with a
  high CPU limit passes a 2-second wall clock; a render of 32 million pixels
  under a 256 MiB memory limit passes it (`Aborted`), after a normal page
  rendered under the same limit has shown that the limit alone does not
  stop the child. After each, the same pool renders
  a normal page. The panic hook prints nothing (unit test). Linux only; the
  tests say so with `cfg`.
- **Store:** §12.
- **HTTP:** each new operation's success and each error it can return; tabs
  of all 18 types through every path of Done-when 1, each answering only
  the properties its definition declares (radio sizes read from the
  store); a radio group changed and deleted by `groupName` and
  `documentId`, a group item of a `DELETE` deleting only the radios it
  lists, a radio outside the named group refused on that radio, a duplicate
  pair refused (on create, on `POST …/tabs` and on `POST` and `PUT
  …/recipients`), a group without `documentId` refused, and anchored
  radios placed in the group's document only; a moved tab checked against
  its page; a moved anchor tab detached from its source, and, between a
  document change and the next preparation, the detached tab and its
  source answered with distinct IDs, a `PUT` or `DELETE` of the detached
  tab's ID touching only that tab; an unplaced anchor
  tab changed and deleted, and a deleted source not placed again; anchors
  (found, not
  found, ignored, hidden text, two documents, after the send); a transformed
  form with every field kind, `tabLabel` matching and
  `assignTabsToRecipientId`; a signed form refused, also when a later call
  fails; preparation of a draft by the job, its sticky error (on its
  document) and its clearing, and no job enqueued by its own writes;
  `envelopeIdStamping` on create and on a draft's `PUT`, stored and
  answered, an equal value accepted on a sent envelope (a void that echoes
  it included) and a different one refused; a recipient read with
  `include_tabs=true` and sent back by `PUT …/recipients` with a new name
  stores no tab twice, on a draft and after the send; a radio group's
  `tooltip` accepted, logged once and not answered, and its `value`
  refused when it disagrees with the selected radio; `senderRequired`
  true refused and false accepted; `documents[].applyAnchorTabs` false
  refused and true accepted; `envelopeIdStamping` of a wrong type refused
  on create and on `PUT /envelopes`, and still logged as ignored on `PUT
  …/documents`; an anchored radio group kept through a document change and
  deleted with its document; `pageId`s kept from a page request through
  the preparation; a draft's recipients
  changed after a transform (tabs made again for the new recipient); the
  migration's handling of drafts and sent envelopes from before it; a mark
  with another build ID: a draft is prepared again, a sent envelope is not;
  a fixed tab added after the send to a document without pages, and a tab
  moved after the send onto such a document, are checked against the pages
  `open` stores; page
  images at each width, `dpi`, `max_width`/`max_height`, a page out of
  range, the cache hit, no stale image after a working copy is written or a
  document replaced, and a render racing a preparation; `GET …/pages` at its
  byte budget: a window of pages whose images pass 16 MiB together ends
  early with `nextUri`, one whose single first page passes it still returns
  that page, and no answer holds more than the bound of §8.2; `GET
  …/pages` failing as a whole with `PAGE_IMAGE_NOT_FOUND` when `open` or a
  page of the window fails, `503` when no slot is free, and a
  `{pageNumber}` that is not an integer refused; a page request
  while every image slot is busy does not delay a send; form data
  (§5.8) of each kind of value (text, numerical, check box, radio group,
  list, a type whose value cannot be set), in the order of §5.6, of a
  draft with an unplaced anchor, and of a sent envelope with its sent
  times.
  These use the in-process `Renderer` and the PDFs the 1.4a tests build.
- **Contract:** every JSON response against `api/esignature.yaml` (1.3);
  `page_image` by its `Content-Type` and PNG signature.
- **Isolation:** every operation of §4 with another account's token, a
  non-admin who is not the sender, and a token without `signature`, each
  paired with a success (1.3 design §10).
- **`make test-pg`** for the store, **`make test-s3`** for the cached images
  and working copies.
- **SDK smoke** (by hand, as in 1.3): per SDK, create an envelope with a PDF,
  a fixed and an anchor `signHereTabs` and a `textTabs`, list recipients with
  `include_tabs`, read a recipient's tabs, read the envelope's form data
  (`getFormData`, conformance scenario 9), and fetch a page image, with
  the same SDK images as 1.3's smoke run.

## 15. Delivery

One pull request, `Closes #6` (AGENTS.md, "Other rules"), its work in commits
that each build and pass the checks: the contract and `operations.yaml`;
the core tab model; numerical values; anchor placement; the transform
mapping; the migration and store; the worker protocol and child; the pool,
its limits and configuration; the preparer and the `prepare_envelope` job;
the tab operations; form data; the page operations and cache; isolation,
logs and SDK
smoke; docs (decisions, matrix, design owners, README).

Documents changed with it: `docs/compat/decisions.md` (D-0003, D-0145 to
D-0149; the note that D-0003 is not written yet goes), `docs/compat/matrix.md`
(tabs, anchors, transform, pages, form data (§5.8), the own code
`TAB_DOES_NOT_EXIST`; the transform row
says that adding or deleting a tab that did not come from a transform, or
changing such a tab's `tabLabel` or `value`, makes the transformed tabs
again, so edits to them
are lost and they get new `tabId`s; `envelopeIdStamping`
and tabs leave the "ignored" row), `docs/paths/design-owners.md` (the rows
this spec settles: preparation, `pdf_blob`, the `tab` table, render
metrics; form data, which the maintainer gave to 1.4b (§18, question 1);
and a note on the row of page images that WebP moves to 1.5, as the
maintainer agreed (§18, question 2), since 1.4 design §2 and §7 gave the
encoding to 1.4b), and the
README's configuration section.

## 16. Sources

- `docusign/OpenAPI-Specifications` (MIT), commit `858a3ae5`, the spec
  file: the first seven operations of §4 and their parameters; the definitions
  `tabs`, `EnvelopeRecipientTabs`, `EnvelopeDocumentTabs`, the 18 tab
  definitions (among their fields `senderRequired`: "When **true,** the
  sender must populate the tab before an envelope can be sent using the
  template"), `radio`, `listItem`, `localePolicyTab`, `document`
  (`transformPdfFields`, `assignTabsToRecipientId`, and `applyAnchorTabs`,
  described only as "Reserved for Docusign."), `envelopeDocument`,
  `page` and `pageImages`. Read 2026-12-21 from the cache `make api` keeps.
  For §5.8, read 2026-12-24 from the same cache: the operation
  `FormData_GetFormData` and the definitions `envelopeFormData`,
  `recipientFormData`, `formDataItem` and `prefillFormData`.
- developers.docusign.com, read 2026-12-21, summarised in our own words:
  `…/esign101/concepts/tabs/` (no default sizes, no limits),
  `…/concepts/tabs/auto-place/` (offsets, units, alignment, every instance,
  an error when not found, hidden anchors recommended, no limits, no code),
  `…/concepts/tabs/pdf-transform/` (name fragments, property mapping,
  `assignTabsToRecipientId` defaulting to 1, case-sensitive `tabLabel`
  matching, the prefixes written `Docusign` and `eSign`, a field without a fragment
  becoming a data field), `…/concepts/tabs/fixed/` (points from the top-left,
  integers, negative positions an error, no default sizes),
  `…/concepts/tabs/number-fields/` (§5.5), `…/esign101/error-codes/`
  (statuses only) and `…/error-codes/troubleshooting-common-errors/`
  (`ANCHOR_TAG_PROCESSING_FAILURE`, `PAGE_IMAGE_NOT_FOUND`,
  `PDF_VALIDATION_FAILED`, `UNABLE_TO_LOAD_DOCUMENT`,
  `ONESIGNALLSIGN_NOT_SATISFIED`).
- The reference pages of the seven operations, read 2026-12-21, which go into
  `api/operations.yaml`:
  `…/reference/envelopes/enveloperecipienttabs/list/`, `…/create/`,
  `…/update/`, `…/delete/`; `…/reference/envelopes/envelopedocumenttabs/get/`;
  `…/reference/envelopes/envelopes/getpageimages/` and `…/getpageimage/`.
  Only the first part of each was read (the pages are long). What this
  spec takes from them: the index page of EnvelopeRecipientTabs (tabs on
  signers and in-person signers; the nine types of §5.3 whose values cannot
  be set; its contradiction on lists), read again 2026-12-21 for those
  points; `list` (`include_anchor_tab_locations` and `include_metadata`); `create` (`201`, integer positions at 72 DPI,
  500-character `tabLabel`, some anchor fields in a `POST` only); `update`
  (`200` with `errorDetails`, drafts, recipients in `created` only);
  `delete` (drafts, `200`); `envelopedocumenttabs/get` (`page_numbers` as
  single page numbers); `getpageimages` (`dpi` 1–310, default 94, `pages`
  fields, `thumbnail`, `prefer_svg`); `getpageimage` (no `dpi` range or
  default, `max_*` recalculating the dpi). Anything else the spec says
  about these operations is unconfirmed until the rest is read.
- The reference page of `FormData_GetFormData`,
  `…/reference/envelopes/envelopeformdata/get/`, read 2026-12-24,
  summarised in our own words: it returns the envelope's tab data; it
  works for envelopes in process, completed or cancelled that the caller
  sent or that are shared with the caller; a full admin of the account
  may also read it for an envelope another user sent to that admin as a
  recipient; an account setting must let senders download form data; it
  lists no query parameters; its fields are those of the spec file's
  definitions; it says nothing of which tabs are included or how check
  box, radio or list values are written; it lists no error code beyond
  the shape of a `400`. The spec file's description of the operation says
  the same.
- The how-to page that reference page links,
  `…/how-to/get-envelope-tab-values/`, read 2026-12-24, summarised in our
  own words: it calls the same operation with a bearer token and shows an
  answer with `formData`, `envelopeId`, `status`, `sentDateTime` and
  `recipientFormData` (each with `formData`, `recipientId`, `name`,
  `email`), whose `formData` lists are empty. It says nothing of which
  tabs are included, how values are written, who may call it or in which
  states.
- Issues #6 and #8 of DocuSign's MIT-licensed `docusign/sample-app-emr-java`
  (https://github.com/docusign/sample-app-emr-java/issues/6 and
  …/issues/8, read 2026-12-24): the code `ANCHOR_TAB_STRING_NOT_FOUND`
  with status `400`, which a DocuSign member explains as the anchor
  string not being in the document (§6.4). Only the code, its status and
  its meaning are taken; the message is signxline's own.
- **Rule for the rest:** the plan's first task reads the rest of each page.
  Anything found there that changes behaviour this spec describes comes
  back as a change to this spec, reviewed like the spec itself, before the
  plan builds on it.
- ISO 32000-2 (interactive forms, page boxes); the PNG specification (ISO/IEC
  15948); Linux `setrlimit(2)` and `prctl(2)`.
- No SDK or example code was needed. No DocuSign account, web app, signing
  page or email was observed. No AGPL or GPL PDF code was consulted.

## 17. Decisions to log

| ID | Decision |
|---|---|
| D-0003 | Default tab sizes of §5.4: sign here 140 × 40 and initials 56 × 40, both times `scaleValue`; text types and lists 120 × line height; notes 200 × 3 lines; check boxes and radios 12 × 12; line height `ceil(1.5 × fontSize)` with `fontSize` 11 when none is sent. |
| D-0145 | The tab model where the docs are silent: the 18 types and the fields stored, ignored and refused (§5.1, §5.2), `documents[].tabs` refused; integer positions whose top-left must lie on the page, the anchor winning over a position; tabs on signers only, refused on carbon copies, ignored on certified deliveries; after the send, tabs changed (`POST`, `PUT`, `DELETE`) only for recipients still `created`, as the update reference page allows, so narrower than D-0133 for recipients; the values of sign here, initial here, date signed, full, first and last name, email address, company and title ignored (the index page marks them as not settable), list items pre-selectable although that page contradicts itself on lists; `numericalValue` accepted plain or with comma groups and answered with them and two decimals; a `number` value in the sign style of the negative format; the limits of 10,000 tabs and 4000-byte values; `include_anchor_tab_locations` and `include_metadata` ignored, on `GET /envelopes/{envelopeId}` too, all tabs always answered; `include=tabs` without `recipients` changes nothing; `numericalTabs` values and bounds, mismatched formats refused, the culture table (`en`, `fr`, others as `en`, `en` standing in for the sender's locale policy) and the currency-symbol table of §5.5; each tab answering only the properties its definition declares, radio sizes stored but not answered; a radio group named by `groupName` and `documentId` in `PUT` and `DELETE`, a second group with the same pair on one recipient refused, a group without radios refused for the whole call, its item errors answered on its radios; a `radioGroup` requiring `documentId`; a `DELETE` of a group item deleting the radios it lists, the group going when the caller deletes its last radio and no source of its radios is pending or placed, kept through a document change, and deleted with its document together with its radios' sources; `groupName` compared byte for byte; a radio the named group does not hold `TAB_DOES_NOT_EXIST` on that radio, `groupName` and `documentId` not changed by `PUT`; after the send, a tab moved onto a document without stored pages opening that document first; `page_numbers` filtering radios by their page; every move of a tab checked against the stored pages at once; an unplaced anchor tab changed or deleted through its source's `tabId` (§5.6, §5.7); in a `PUT …/recipients` item, a tab whose `tabId` the recipient holds, and a group whose pair it holds with every radio of the item carrying a `tabId` of that group, left as they are (neither added nor changed), so that an echo of a recipient read with `include_tabs` stores no tab twice and, after the send, fails no item D-0133 allows (§4); `name` and `tooltip` stored for every type and answered where the type's definition declares them, except a `radioGroup`'s `tooltip`, which is accepted, ignored, logged as `radioGroupTabs.tooltip` and not answered, as signxline keeps no group-level properties beyond `groupName` and `documentId`; a group's `value` accepted only when empty or equal to the selected radio's `value` (else `INVALID_REQUEST_PARAMETER` on the item) and not answered, the selection being answered on the radios (§5.2, §5.6); `senderRequired` true refused, as the spec file makes it a duty of the sender before the send that signxline does not enforce, and false accepted; `documents[].applyAnchorTabs` accepted when absent or true and refused otherwise, as the spec file only reserves it ("Reserved for Docusign.") and no permitted source says what `false` asks (§4); form data (§5.8): answered in every state `GET /envelopes/{envelopeId}` answers, a draft included, to every caller D-0130 lets see the envelope (its sender or any admin), without the account setting the page names and without sharing, which signxline does not have, where the page names the sender, callers the envelope is shared with, and full admins who are its recipients; the order of §5.6 (lists in `TabType` order, then stored order, unplaced anchor sources after placed tabs, by `tabId`), used by the tab reads too; one item per tab as the recipient's tab read answers it, named by its `tabLabel` (a radio group by its `groupName`), its `value` and `originalValue` both the stored value (a check box `"true"` or `"false"`, a radio group its selected radio's `value`, a list its selected item's `value`, also in `listSelectedValue`, `""` for the nine types whose value cannot be set), `numericalValue` and `originalNumericalValue` on numerical tabs only; the envelope's `formData` the items of every recipient in turn; `prefillFormData` and the items' `errorDetails` left out; the reference page, the spec file and the how-to page (whose example has empty `formData` lists) being silent on all of these except that the spec file lists `created` among the statuses, which supports answering drafts. |
| D-0146 | Anchors: every document searched, `documentId` not limiting; `right` alignment at the right edge of the last glyph; `points` accepted as `pixels`; decimal offsets rounded once; off-page matches fail; 200 characters, 100 queries, 1000 matches; placed anchors reset when a draft's documents change, with new `tabId`s for later matches; a placed tab that is moved is detached from its source and stays a fixed tab, and when that tab holds its source's `tabId`, the source takes a new one in the same write, its other placed tabs following, so no detached tab shares an ID with a source; the anchored radios of a `radioGroup` searched and placed only in the group's `documentId`; a source whose last placed tab the caller deleted is `deleted` and never placed again (§6.6). |
| D-0147 | `transformPdfFields`: the `Docusign` prefix and the fragment compared without regard to case, the `eSign` prefix exactly as the public page writes it (in any case it occurs in everyday words such as `DesignDate` or `ResignNumber`), anywhere in the name; a name without a fragment a `text` tab whatever the kind, push buttons and hidden fields left out; types outside the 18 refused; field value over default value; `tabLabel` matching gives the value to the sender's tab only after the check §5.3 runs on a sent value of that tab's type, and fails the document (`INVALID_REQUEST_PARAMETER`) when that check fails, when two or more of the sender's tabs carry the label, or when the tab's type takes no value from the sender (the nine of §5.3, `numerical`, `checkbox`), never storing an unchecked value (§7.3); other tabs to `assignTabsToRecipientId`, else recipient 1, else the first signer; transformed tabs made again when a draft's recipients change, and whenever a tab that did not come from a transform is added or deleted or its `tabLabel` or `value` changes (§9.2), while the caller's own changes to transformed tabs clear nothing: edits to transformed tabs are lost only on such a remake, and they get new `tabId`s, which the matrix row says too; a moved transformed tab stays transformed and is remade, its change lost, like the others; a transform that would give a recipient two radio groups with the same `groupName` and `documentId` fails its document; signed documents refused, whatever a later call of the same request answers; a working copy only for transformed documents (SP1 §7 asks it for all), kept beside the original; a transform always read from the original, a document transformed again losing its earlier working copy, the images cached of it and its transformed tabs in the same write, and a recipient change deleting them at once; the per-document flag of drafts from before this plan. |
| D-0148 | Page images: PNG only, WebP left to 1.5 (1.4 design §2 and §7 gave it to 1.4b), `prefer_svg` ignored; `dpi` 1–310, default 94, as documented for `Pages_GetPageImages` and applied to `Pages_GetPageImage` too; in `GET …/pages` the answered `dpi`, `width` and `height` are those of the image after its lowering; maxima and the library limit lower the scale instead of failing; `GET …/pages` carries base64 images in `imageBytes` (an inference from the operation's purpose, as the spec file and the reference page call the field a number of bytes; the maintainer agreed, §18 question 8), 10 a window, at most 1600 pixels wide and 4 million pixels each and 16 MiB a window; `start_position=thumbnail` refused; GUID `pageId`s, stored by the first read or the preparation that opens the document and kept until the document is sent again or deleted, a read that opened a blob no longer current trying the current one once (§8.2); the cache keyed by the rendered blob, for the three widths and the default only; `nocache` and `show_changes` ignored; separate image slots and `503` when none is free in time; `GET …/pages` answering whole or `PAGE_IMAGE_NOT_FOUND` when its `open` or any page of its window fails; a `{pageNumber}` of `0` or past the last page `PAGE_IMAGE_NOT_FOUND`, one that is not a decimal integer `INVALID_REQUEST_PARAMETER`. |
| D-0149 | The worker and errors: the mapping of §11.2, oversized replies and aborts counted as the document's fault; `Limit(Cpu)` only on `SIGXCPU`, any `SIGKILL` the parent did not send a crash, also one that follows an inherited ignored `SIGXCPU` (§10.3); drafts blocked by the migration only when they have a document; a preparation error stored only when it names a document (code and `documentId` both set, a `CHECK` of the migration) and answered on that document only, as the spec file's `envelope` has no `errorDetails`; the own code `TAB_DOES_NOT_EXIST`; `ANCHOR_TAB_STRING_NOT_FOUND` with status `400` for an anchor that is not found, the code and status taken from issues #6 and #8 of DocuSign's MIT-licensed `docusign/sample-app-emr-java` (a DocuSign member explains it there as the anchor string not being in the document), as the auto-place page documents the error but not its code, its message signxline's own words; the maintainer accepted the text of those issues as the source of the code (on #6, 2026-12-24); the stamp check at preparation; `envelopeIdStamping` stored on create and on a draft's `PUT /envelopes` and answered by `GET`, no longer an ignored field there, a value equal to the stored one no edit on any status, a value of the wrong type `INVALID_REQUEST_BODY` as for 1.3's other booleans, and still accepted, ignored and logged on `PUT …/documents`; a send reusing what is still marked prepared, marks cleared by a caller's changes of §9.2's table, never by preparation's own writes, and, on a draft, valid only for the build (SHA-256 of the executable, read through `/proc/self/exe` on Linux, from which the child is started too; elsewhere from `current_exe()`, whose file the pool refuses to start once it has changed; `serve` refuses to start if it cannot be read) that set them, after the send valid whatever build set them, with no re-preparation after the send (only `open` for documents without pages, anchors and the check of new or moved fixed tabs) (SP1 §6.2 says a send always runs again); envelopes from before this plan, drafts with the envelope-level transform flag blocked until their documents change; `TooManyFields` (more than 10,001 widgets, or a reply over 8 MiB, which a legitimate form of 10,000 fields averaging more than about 800 bytes of JSON each also meets) and a page list over its cap (about 45,000 pages) refusing the document; the default limits and the three kinds of slot; `serve` refusing to start where memory cannot be limited unless the setting allows it. |

Each entry cites what the public pages say, or that they are silent
(CLEAN_ROOM, "Provenance"). The six IDs are all this item has; a further
point goes into one of these entries rather than a new ID.

## 18. Questions for the maintainer, and the answers

Asked on the issue; answered by the maintainer on #6 on 2026-12-24. Each
answer is recorded below the question it answers, which keeps its
number.

1. **Form data.** Who builds what proposes `GET …/form_data` for 1.4b, but
   the brief does not name it. Should 1.4b add it (one read-only operation
   over the tabs, conformance scenario 9)? We had proposed no.
   *Answer (2026-12-24, maintainer on #6): yes, 1.4b adds it. Sub-project 1
   lists it, and it reads the tabs 1.4b adds. It answers the values as
   stored; 1.5 adds what signers enter.* §5.8 designs it.
2. **WebP.** SP1 design §7 asks for WebP with a PNG fallback, and 1.4 design
   §2 gives the encoding to 1.4b. The spec file lists only `image/png` for
   `page_image`, the only pure-Rust WebP encoder (`image-webp`, MIT OR
   Apache-2.0, not in `Cargo.lock` yet) writes lossless files only, and lossy
   WebP needs a C library. We proposed PNG only now, with 1.5 adding WebP
   when it can measure the signing page against its budget.
   *Answer (2026-12-24, maintainer on #6): PNG only, as proposed.*
3. **New direct dependencies** of `apps/signxline`, all three already in
   `Cargo.lock` and under licences of the first bullet of "Approved
   licences": `rustix` (Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR
   MIT), features `process` (`setrlimit`, `set_parent_process_death_signal`,
   `getppid`) and `thread` (`set_no_new_privs`), so no `unsafe` code;
   `sha2` 0.11 (MIT OR Apache-2.0, already a workspace dependency of four
   crates) for the build ID of §9.2; and `png` (MIT OR Apache-2.0), today a test dependency of
   `signxline-pdf`, to encode page images in the worker. `deny.toml` does
   not change. Are they acceptable?
   *Answer (2026-12-24, maintainer on #6): accepted, with the features
   named.*
4. **The anchor error code.** No public page names the code for an anchor
   that is not found. Is a code of our own (`ANCHOR_STRING_NOT_FOUND`)
   right, or do you know a public source for one?
   *Answer (2026-12-24, maintainer on #6): use
   `ANCHOR_TAB_STRING_NOT_FOUND` with status `400`, not a code of our own.
   The auto-place page documents the error but not its code; the code
   appears in issues #6 and #8 of DocuSign's MIT-licensed
   `docusign/sample-app-emr-java`, where a DocuSign member explains it as
   the string not being in the document. D-0149 names them as the source,
   and the message is in our own words.* §6.4, §9.4 and §11.2 use it.
5. **Transformed fields.** (a) Fields that name types outside the 18
   (`EnvelopeID`, `SSN`, `ZIP5`, approve, decline, view, attachments) fail
   the document. Is that preferred to making them text tabs? (b) A field
   without a fragment becomes a `text` tab whatever its kind, as the public
   page says, so a plain check box becomes a text tab. Would you rather map
   such fields by their PDF kind (check box, radio group, list, sign here)?
   That would be a documented difference in the matrix. We proposed (a) yes
   and (b) follow the page.
   *Answer (2026-12-24, maintainer on #6): (a) yes, fail the document;
   (b) follow the page. As proposed.*
6. **Recipient of transformed tabs.** The public pdf-transform page says
   `assignTabsToRecipientId`, default 1; SP1 design §7 says the first
   signer. §7.3 uses the page and falls back to the design. Agreed?
   *Answer (2026-12-24, maintainer on #6): agreed, as proposed.*
7. **Platforms.** The server refuses to start outside Linux unless memory
   limits are switched off on purpose (§10.5). Agreed?
   *Answer (2026-12-24, maintainer on #6): agreed, as proposed.*
8. **`imageBytes`.** The spec file and the reference page call it "the
   number of image bytes", while the operation "returns images". §8.2 puts the base64 image there, bounded. Would you rather
   it held the image's length in bytes, with no image (the cheaper
   reading)?
   *Answer (2026-12-24, maintainer on #6): keep the base64 image, and keep
   it in D-0148 as an inference.*

## 19. Risks

| Risk | Effect | Answer |
|---|---|---|
| Process start per request is slow under load | Page images lag | Cache (§8.3), metrics (§10.6); a pool can replace it behind `Renderer` |
| `RLIMIT_AS` counts address space, not memory used | A file is refused below the real limit | Generous default, configurable; the child is single-threaded |
| DocuSign aligns `right` anchors differently | Right-aligned tabs sit one anchor-glyph off | One function in core; D-0146 |
| Default sizes differ from DocuSign's | Tabs look larger or smaller | D-0003; one table in core |
| A document change on a draft loses edits to later anchor matches | Surprise for a sender editing drafts | Documented in D-0146 and the matrix |
| Preparation of large envelopes passes the send budget | Sends fail | Documents prepared once are not prepared again; drafts prepare in the background; sends have their own slots |
| A large reply is held by the parent | Memory of the API or worker process | Every reply has a cap of §10.2 (at most 16 MiB of JSON, or a rewritten file or image), times the slots |
| A hostile file finds a hole in the child | Code runs as the server's user in a process without privileges to gain | No new privileges, no file writes, limits; seccomp is a later step (§2) |
