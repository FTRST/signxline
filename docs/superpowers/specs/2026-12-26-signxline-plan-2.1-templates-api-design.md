# signxline — Plan 2.1 Design: Templates API

- **Status:** Agreed. The maintainer answered §10 on #11 on 2026-12-27: D-0210
  to D-0219 stand, with the conditions recorded in §2.1, §4, §5 and §7. §4 to
  §7 give the rules; §11 is the next pass: the migration, every query that
  reads `envelope`, each operation's fields and errors, the order of work and
  the tests.
- **Item:** [Plan 2.1](../../paths/plan-2.1-templates-api.md), issue
  [#11](https://github.com/occupysaas/signxline/issues/11)
- **Parent:** [roadmap](2026-11-06-signxline-roadmap-design.md) §3.6 and §7.2;
  [breakdown](2026-11-06-signxline-breakdown-estimates.md) §3
- **Beside it:** [Plan 2.2](2026-12-26-signxline-plan-2.2-template-format-design.md)
  (merged) and [Plan 2.5](2026-12-26-signxline-plan-2.5-workflow-features-design.md)
  (merged, #101)
- **Sources:** the code of `main` at `db89909`, and from Task 6 on at
  `fa39aea` (merged in, with Plan 3.5); DocuSign's MIT-licensed
  `esignature.rest.swagger-v2.1.json` at commit
  `858a3ae59b0edbc8beea4fa3a6d7fe803833dd68` (the file of `api/README.md`); the
  public pages below, read 2026-12-26; the MIT-licensed example programs at
  the commits of `tests/conformance/pins.toml`; `src/model/Text.js` of the
  MIT-licensed `docusign-esign-node-client` at tag `v8.5.0`. No DocuSign
  account or service was looked at.
  - `/docs/esign-rest-api/esign101/concepts/templates/`, with `creating/`,
    `composite/` and `sharing/`
  - `/docs/esign-rest-api/how-to/set-template-tab-values/`
  - `/docs/esign-rest-api/reference/templates/templates/`
  - `/docs/esign-rest-api/esign101/error-codes/troubleshooting-common-errors/`
- **Decision IDs:** D-0210 to D-0219.
- **How this was written:** drafted with Claude (Fable 5.2) against the code
  and the sources above; the pull request says so.

## 1. Purpose

Someone stores a contract once, with the places to sign and the people as
roles: "buyer", "seller". Each time it is used, a request names the people for
the roles, and an ordinary envelope comes out. A request can also put several
stored templates and its own documents together into one envelope.

### 1.1 Done when

1. A template can be created, read, listed, changed and deleted through the
   API, with its documents, recipients, tabs and custom fields.
2. `POST /envelopes` with `templateId` and `templateRoles` makes an envelope
   from a stored template, as a draft or sent.
3. Tabs sent with a role set the values of the template's tabs.
4. `POST /envelopes` with `compositeTemplates` makes an envelope from stored
   templates, inline templates and documents of the request.
5. Tests of our own send the requests of these four example programs, as each
   of the four languages builds them, and the envelopes can be signed:
   "Create a template", "Use a template", "Add a document to a template" and
   "Set template tab values". Running the programs themselves is Plan 2.6.

### 1.2 Out of scope

- The native template format (Plan 2.2): §8.
- The console and its views (Plan 2.3), reflowed signing (2.4), workflow,
  notification, visibility and bulk send on templates (they follow Plan 2.5).
- Sharing templates with users and groups, brands (3.3).
- Everything in §3.2.

### 1.3 What would make this a failure

- An envelope made from a template passes a check that the same envelope sent
  directly wouldn't pass.
- A template can be sent or signed as if it were an envelope, or shows up in a
  list of envelopes.
- A person or a place to sign is left out and nobody is told, other than where
  the documentation says so (§5.1).
- A user sees or uses a template of another account or another user.

## 2. Approaches

### 2.1 Where a template is kept (D-0210)

The contract treats a template as an envelope that is not sent. Most of its 72
operations on templates mirror the operations of a draft: documents, recipients, tabs,
custom fields, pages, and also lock, notification, workflow and visibility.
The bodies are the same definitions (`envelopeDefinition`, `templateRecipients`,
`templateTabs`), and so are the answers (`recipients`, `tabs`,
`envelopeDocument`).

| | Approach | For | Against |
|---|---|---|---|
| A | Tables of their own: `template`, `template_document`, `template_recipient`, `template_tab` and so on | Old servers never see them. Nothing of the envelope code changes. | About 40 store methods twice more in each driver, and `recipients.rs`, `tabs.rs`, `documents.rs`, `custom_fields.rs` and `write.rs` (about 11,000 lines) a second time. Every later feature of envelopes has to be built again for templates. The two drift apart. |
| B | **A template is a row of `envelope` with a kind, and its documents, recipients, tabs and custom fields are rows of the same tables. Chosen.** | One way to write (`write.rs`, D-0137): the same checks, the same errors, the same audit chain. A template operation is a thin route onto the code of a draft. What Plan 2.5 builds for envelopes comes to templates with a route. | Old servers would take a template for a draft: the migration needs `-- oldest-server: this`, or two releases (§7). Every query on `envelope` must say which kind it means. |
| C | One row per template that holds its recipients, tabs and fields as JSON | Few store methods. One read gives a consistent template. | The code of a draft works on rows inside a transaction, so its rules for adding, changing and removing would be written again for JSON. A stored format that old servers can damage by writing it back. |

B is chosen because the rules of a draft are the largest part of the work, and
they are right already. What it costs is named in §7 and §10.

A template is never sent. The core refuses every action but adding, changing
and removing recipients and moving to and from the recycle bin on a template,
so that a route wired wrongly can't send one. The store's visibility check
takes the kind in the same statement as the account and the viewer: an
envelope operation given a template's ID finds nothing
(`ENVELOPE_DOES_NOT_EXIST`), and the reverse (`TEMPLATE_DOES_NOT_EXIST`,
D-0217).

Agreed with three conditions:

- The kind is a required argument of the store's checks, without a default, so
  that a check that forgets it doesn't compile.
- §11 lists every query that reads `envelope` without `VISIBLE` (signing,
  completion, Connect, the workflow and notice jobs, bulk send, lists and
  purging), and a test shows that each leaves a template alone.
- The core refuses to send a template, and a `CHECK` that works on both
  databases keeps a template from ever having a sent status if one can be
  written.

### 2.2 How an envelope is made from templates

| | Approach | |
|---|---|---|
| A | Copy the template's rows into a new envelope | Skips the checks of a create. A field that a create refuses could come in through a template. |
| B | **Turn the request and the templates it names into one plain envelope definition, then run the ordinary create on it. Chosen.** | One path: the refused fields, the limits, the conversion, the preparation, the audit and Connect are those of every envelope. |

The step that puts the definition together is a function without input or
output of its own: the request and the templates read go in, a definition
comes out, or an error. It lives in `signxline-core`. `POST /envelopes` calls
it before its first check, only when the body has `templateId` or
`compositeTemplates`. Document content of a template is read from its blob and
handed to the intake as if it had been sent. The envelope gets copies: it never
depends on a template afterwards.

## 3. Operations

### 3.1 Built

25 operations, each under `/restapi/v2.1/accounts/{accountId}`:

| Area | Operations |
|---|---|
| Templates | `Templates_PostTemplates`, `Templates_GetTemplates`, `Templates_GetTemplate`, `Templates_PutTemplate` |
| Documents | `Documents_GetTemplateDocuments`, `Documents_PutTemplateDocuments`, `Documents_DeleteTemplateDocuments`, `Documents_GetTemplateDocument`, `Documents_PutTemplateDocument` |
| Recipients | `Recipients_GetTemplateRecipients`, `Recipients_PostTemplateRecipients`, `Recipients_PutTemplateRecipients`, `Recipients_DeleteTemplateRecipients`, `Recipients_DeleteTemplateRecipient` |
| Tabs of a recipient | `Recipients_GetTemplateRecipientTabs`, `Recipients_PostTemplateRecipientTabs`, `Recipients_PutTemplateRecipientTabs`, `Recipients_DeleteTemplateRecipientTabs` |
| Tabs of a document | `Tabs_GetTemplateDocumentTabs` |
| Custom fields | `CustomFields_GetTemplateCustomFields`, `CustomFields_PostTemplateCustomFields`, `CustomFields_PutTemplateCustomFields`, `CustomFields_DeleteTemplateCustomFields` |
| Pages | `Pages_GetTemplatePageImages`, `Pages_GetTemplatePageImage` |
| Folders | `Folders_PutFolderById` also takes a template's ID (D-0212) |

On `Envelopes_PostEnvelopes`: `templateId`, `templateRoles` and
`compositeTemplates`, which are refused today.

Each template operation does what its envelope twin does on a draft, with the
same body, answer and errors, except where §4 says otherwise. That is the rule
for everything the documentation leaves open.

`Templates_GetTemplates` reads `search_text` (part of the name, in any case, at
most 48 characters), `count` and `start_position`, `order` and `order_by`
(`name`, `modified`, `used`), `folder_types` (only `recyclebin`, also as the
reference spells it, `recylebin`) and `include` (`recipients`, `documents`,
`custom_fields`). It ignores the other filters, so a list can hold more than
such a filter asks for, as the list of envelopes does.

As built: `count` is 2,000 when absent and 2,000 at most (the reference's
default limit), `start_position` counts from 0. The list is by name, byte by
byte, ascending, unless `order_by` and `order` (`asc`, `desc`) say otherwise,
then by ID. By `used`, a template never used comes last in either direction.
`search_text` matches part of the name, ASCII letters in any case, the text
taken as it is (`%` and `_` are no wildcards); other letters match only as
written, the same on both databases. Empty, it matches every name. A
`search_text` longer than 48 characters, an `order` or `order_by` the
reference doesn't list, a number that doesn't parse or a parameter given twice
is `INVALID_REQUEST_PARAMETER`. `folder_types` naming `recyclebin` or
`recylebin` lists the templates in the bin instead; its other values are
ignored. The answer is `envelopeTemplateResults` with `resultSetSize`,
`totalSetSize`, `startPosition`, `endPosition` and `envelopeTemplates`, each
item shaped as `Templates_GetTemplate` answers it, recipients and custom fields
only when `include` names them, and no tabs.

### 3.2 Not offered

These have no route and answer `RESOURCE_NOT_FOUND`, like every operation
outside the contract:

- Sharing with a group (`Templates_PutTemplatePart`, `Templates_DeleteTemplatePart`)
- Lock, notification, workflow, scheduled sending, delayed routing and
  document visibility of a template
- HTML definitions and previews, the edit view and the recipient preview
- Document fields, deleting and turning a page, tabs of one page
- Adding, changing and deleting tabs by document (the envelope has only the
  read as well)
- Favourites, automatic matching (`Templates_PutTemplates`,
  `TemplatesAutoMatch_PutTemplates`)
- Templates of an envelope that exists: `Templates_GetEnvelopeTemplates`,
  `Templates_PostEnvelopeTemplates` and the three by document. The audit event
  of a create names the templates it used, so the read can be built later.

## 4. A template

A template has a `templateId` (ours), a `name`, a `description`, an owner (the
user who created it), `emailSubject`, `emailBlurb`, documents, recipients with
their tabs, and custom fields. `created`, `lastModified` and `lastUsed` are
answered. `pageCount` is answered once the pages of all its documents are
known.

**Recipients are roles.** A recipient of a template needs a `roleName`, and no
two of one template have the same one, compared byte for byte. `name` and
`email` may be left out, each on its own. `templateRequired` is stored (§5.1).
Everything else is as on a draft: the three types, `routingOrder`,
`clientUserId`, `accessCode` (hashed), `note`, `emailNotification`, tabs on
signers only.

A recipient of an envelope keeps its `roleName` from now on, and it is
answered. Today the field is ignored.

**Not prepared.** A draft is prepared by a job: its anchors are looked for and
its form fields become tabs. A template isn't, because the document that an
anchor is looked for in may only come with the request that uses it (§6). Its
tabs are checked as a draft's are before its preparation. So a tab on a page
that the document doesn't have, or a PDF that can't be opened, is found when an
envelope is made, not when the template is stored (D-0218).

**Who.** Active API members see their own templates and admins see all.
Creating, using, editing or deleting one requires Send. A request supplying
documents also needs Upload. Copying stored documents needs no Upload right.
Shared access covers envelopes only. The console cannot open templates.
`shared` stays false (D-0216, D-0329).

**Deleting (D-0212).** The reference speaks of deleted templates and of a bin
they stay in, and says that a saved template can be purged with the update
method, without explaining how. No operation deletes one. `PUT
/folders/recyclebin` with the template's ID in `envelopeIds` deletes it, and a
move out of the bin brings it back. In the bin a template follows the rules of
a draft (D-0004): it can't be changed or used, lists leave it out, and it is
purged after `api.draft_retention_days`. `purgeState` on `Templates_PutTemplate`
is refused by name, so that nobody believes a template was purged.

**Creating and reading (as built, Task 4).** `Templates_PostTemplates` reads
the body as a draft's `envelopeDefinition` plus `name`, `description` and
`shared`, as JSON or as the first part of a multipart body, and answers `201`
with `templateSummary` (`templateId`, `name`, `uri`). Besides a draft's
refusals: `status` other than `created` is `INVALID_REQUEST_PARAMETER` (a
template is never sent), and `workflow`, `notification`, `eventNotification`
and `enforceSignerVisibility: true` are refused by name, since a template
doesn't offer them (§3.2) and ignoring them would change the envelopes made
from it. `Templates_GetTemplate` always answers the recipients (with their
`roleName`) and the custom fields; `include=documents` adds the documents
(the contract's `document`, whose `pages` is a count) and `include=tabs` each
signer's tabs, which is how the reference lists `include`. `owner` carries the
`userId` only; `pageCount` is left out, because a template isn't prepared and
its pages aren't counted.

**Changing.** `Templates_PutTemplate` changes `name`, `description`,
`emailSubject`, `emailBlurb` and `envelopeIdStamping`; `purgeState` is refused
by name (D-0212). Documents, recipients, tabs and custom fields change through
their own operations. A change of a template never changes an envelope that was
made from it.

**Changing (as built, Task 4).** `Templates_PutTemplate` answers `200` with
`templateUpdateSummary`, whose `envelopeId` is the template's ID. Each write attempt compares
the requested values with the row read in its transaction. Equal values are
unchanged. A change is audited as `update` with the names
of the fields (never their values), as a draft's is. Refused by name with
`NOT_IMPLEMENTED_IN_THIS_RELEASE`: `purgeState` (any non-empty value),
`shared: true`, `recipients`, `documents` and `customFields` (they change
through their own operations, and ignoring them would leave the sender
believing they changed), `workflow`, `notification` and
`enforceSignerVisibility: true` (`envelopeTemplate` has no
`eventNotification`). A `status` other than `created` is
`INVALID_REQUEST_PARAMETER`; other fields are ignored. A change of a template
in the recycle bin is `ENVELOPE_INVALID_STATUS`, as a draft's. Every written
change of a template, through any operation, writes its row's `changed_by`
and `changed_at` in the same transaction, so `lastModified` follows every
change. A template has no workflow: the write path doesn't read one for it,
since the store reads workflows of envelopes only.

**Recipients (as built, Task 4).** The five template recipient operations run
the envelope recipient code on a template, with the same answers and item
errors as on a draft. Each recipient added needs a role name that isn't blank
and that no other recipient of the template has, byte for byte (`Signer` and
`signer` are two roles); name and email may be left out. A missing or taken
role fails that item with `INVALID_REQUEST_PARAMETER`, and the other items
still apply. A change may rename a role under the same rule, checked against
the template as the earlier items of the same request left it, so two roles
can swap through a free name in one call. `templateRequired` is stored and
changed on a template's recipient only; on an envelope's it is ignored, as
before. The bodies are `templateRecipients`, whose fields are those of
`envelopeRecipients`, so they are read the same way. A template's ID given to
an envelope recipient operation is `ENVELOPE_DOES_NOT_EXIST`, and an envelope's
ID given to a template one is `TEMPLATE_DOES_NOT_EXIST`.

**Tabs (as built, Task 4).** The four operations on a template recipient's
tabs and `Tabs_GetTemplateDocumentTabs` run the envelope tab code on a
template, as on a draft: the same checks of each item, the same item errors,
the same `add_tabs`, `update_tabs` and `delete_tabs` audit events, and
`page_numbers` on the document read. Only a signer holds tabs (a carbon copy's
are refused with `INVALID_REQUEST_PARAMETER`), and a template in the recycle
bin takes no tab changes (`ENVELOPE_INVALID_STATUS`). The bodies are
`templateTabs`, whose fields are those of `envelopeRecipientTabs`. The ID
rules are those of the recipients above.

**Custom fields (as built, Task 4).** The four template custom field
operations run the envelope custom field code on a template, as on a draft:
the same checks of each field (`fieldId`, a name unique in the template
across both lists, at most 1000 bytes), the same item errors, and the
`add_custom_field`, `update_custom_field` and `delete_custom_field` audit
events. A template in the recycle bin takes no changes
(`ENVELOPE_INVALID_STATUS`). The bodies are `templateCustomFields`, whose
fields are those of `envelopeCustomFields`. The ID rules are those of the
recipients above.

**Documents (as built, Task 4).** The five template document operations run
the envelope document code on a template, as on a draft: the same checks of
each document, the same item errors, limits and `add_document`,
`replace_document` and `delete_document` audit events. The answers are
`templateDocumentsResult` (`templateId`, `templateDocuments`), and each
document's `uri` is under `/templates/{templateId}`. A template isn't prepared,
so its documents carry no `pages`. `Documents_GetTemplateDocument` gives one
document as it was stored; `combined`, `archive` and `certificate` are refused
by name with `NOT_IMPLEMENTED_IN_THIS_RELEASE`, because each needs a prepared
envelope (D-0218). `Documents_PutTemplateDocument` takes the contract's
`envelopeDefinition`, whose `documents` must list exactly the document of the
path, with its `documentBase64` (anything else is `INVALID_REQUEST_PARAMETER`,
and every error is the call's); a body of the content itself, as
`application/pdf` or `application/octet-stream`, is read as
`Documents_PutDocument` reads it. Both forms are our choice: the reference
gives the body type and an `is_envelope_definition` parameter without saying
what either does, and the parameter is ignored. A template in the recycle bin
takes no document changes (`ENVELOPE_INVALID_STATUS`). The ID rules are those
of the recipients above.

**Page images (as built, Task 4).** `Pages_GetTemplatePageImages` and
`Pages_GetTemplatePageImage` run the envelope page code on a template, with
the same parameters, limits, errors and image cache. A template is never
prepared, so a page read opens its document when first asked and keeps the
page list, as for a draft before its preparation; the list belongs to the
template's document blob, and `Documents_GetTemplateDocuments` still gives no
`pages` (D-0218). The `nextUri` and `previousUri` of a window are under
`/templates/{templateId}`. The ID rules are those of the recipients above.

**Recycle bin (as built, Task 4; D-0212).** `Folders_PutFolderById` reads each
ID of `envelopeIds` as an envelope or a template the caller may see, in one
transaction, and the core's folder rules decide each move: a template goes to
`recyclebin` and back as a draft does (to `inbox` or `sentitems` it returns to
`draft`; a move to `draft` is `INVALID_REQUEST_PARAMETER`). One call may name
both kinds. An ID neither kind finds is `ENVELOPE_DOES_NOT_EXIST`, since the
body names envelopes, and nothing moves. The answer's `envelopeSummary` of a
template has its `uri` under `/templates/`. In the bin a template is listed by
`folder_types=recyclebin` only, takes no changes (`ENVELOPE_INVALID_STATUS`)
and is purged as a draft. `GET /folders/{folderId}` still lists envelopes
only: templates are listed by `Templates_GetTemplates`.

## 5. An envelope from one template

`templateId` with `templateRoles`. The envelope takes the template's
documents, recipients, tabs, custom fields, `emailSubject` and `emailBlurb`.
An `emailSubject` or `emailBlurb` of the request that isn't empty replaces the
template's. Custom fields of the request are added; one with the name of a
template's field replaces its value.

`documents` and `recipients` beside `templateId` are refused with
`INVALID_REQUEST_PARAMETER`: the documentation gives composite templates for
that. `templateRoles` without `templateId` is refused the same way.

### 5.1 Roles (D-0213)

- A role of the request goes to the template's recipient with the same
  `roleName`, byte for byte. A role that the template doesn't have, and a role
  named twice, are `INVALID_REQUEST_PARAMETER` with the path.
- `name` and `email` come from the request where the template has none. Where
  both have one and they differ, the request is refused with
  `INVALID_USERNAME_FOR_RECIPIENT`, as the troubleshooting page says.
- `clientUserId`, `routingOrder`, `accessCode` and `emailNotification` of the
  role replace the template's when they are sent.
- Afterwards each recipient is looked at:

  | Name | Email | |
  |---|---|---|
  | yes | yes | A recipient of the envelope |
  | no | no | Left out with its tabs. If the template says `templateRequired`, `INVALID_USERNAME_FOR_RECIPIENT`. |
  | no | yes | `INVALID_USERNAME_FOR_RECIPIENT` |
  | yes | no | `INVALID_EMAIL_ADDRESS_FOR_RECIPIENT` |

  The second row is what the troubleshooting page says: a role without a name
  and an address "will be dropped if it is not set as required". The audit
  event of the create names the roles left out, the role that is required
  answers `INVALID_USERNAME_FOR_RECIPIENT`, and what remains still passes the
  ordinary checks for sending.
- The same holds for a draft. The query parameter `merge_roles_on_draft` is
  ignored: recipients without a name are never kept.

### 5.2 Tabs sent with a role (D-0214)

The documentation: tabs are matched by label, type and document; names of
roles and labels are compared with their case; a tab that matches none can be
added.

- An item matches the tabs of its role's recipient that are in the same list
  (`textTabs`, `checkboxTabs` and so on) and have the same `tabLabel`, byte for
  byte. If it has a `documentId`, only tabs on that document. It may match
  several: each is changed.
- A radio group matches by `groupName`, and each radio sent the radio with the
  same `value`.
- A matched tab is changed as `PUT …/recipients/{recipientId}/tabs` changes a
  tab of a draft: what is sent replaces what is stored.
- `signHereTabs`, `initialHereTabs`, `companyTabs`, `envelopeIdTabs` and
  `fullNameTabs` match only a tab at the same page, `xPosition` and
  `yPosition`, as the composite page says. Otherwise the item is a new tab.
- An item that matches nothing and has a place (a position or an anchor) is a
  new tab of that recipient, checked as any tab.
- An item that matches nothing and has a `tabLabel` but no place is
  `INVALID_REQUEST_PARAMETER` with its path: a label typed wrongly would
  otherwise lose its value without a word.
- An item with neither a label nor a place is left out and logged like an
  ignored field. The Node example sends one: it names the fields of its added
  text tab in a spelling that its SDK drops (`document_id`, `tab_label`,
  `x_position`), so only `value`, `font`, `width`, `height`, `bold`, `locked`
  and `required` arrive.
- A label that begins or ends with `*` is compared as it stands. Matching by
  pattern isn't built (D-0216).

### 5.3 As built (core)

`signxline_core::from_template` holds the step of §2.2: `template_ids` lists
the stored templates a request names (each once, at most 100), `resolve` takes
the request and those templates as JSON `envelopeDefinition`s and gives back a
plain definition, the roles left out, the paths of tab items left out and the
templates used. It reads and writes nothing. Choices made while building it,
ours where the documentation is silent:

- An address is compared without the case of its ASCII letters
  (`Bea@Example.com` is the template's `bea@example.com`); a name is compared
  byte for byte.
- On an in-person signer the role's `name` and `email` are the host's
  (`hostName`, `hostEmail`) and `inPersonSignerName` its `signerName`.
- A request custom field replaces the value of a template field with the same
  `name` in the same list (`textCustomFields` or `listCustomFields`); one of
  another list is added.
- A radio group that matches none is added when all its radios have a place.
  A radio that matches none in a matched group is added when it has a place,
  else `INVALID_REQUEST_PARAMETER` with its path.
- A place is `xPosition` with `yPosition`, or an `anchorString`. A tab of the
  five lists of §5.2 matches by `pageNumber`, `xPosition` and `yPosition` (and
  `documentId` if sent), compared as text, so `"100"` and `100` are equal.

## 6. An envelope from composite templates (D-0215)

Each item of `compositeTemplates` is put together on its own, then the items
are joined in their order.

**Inside one item**

- Its templates are applied by `sequence`, from the lowest: `serverTemplates`
  name stored templates, `inlineTemplates` carry `recipients`, `documents`,
  `customFields` and `envelope`. `sequence` is a whole number from 1. Without
  one, or with another value, `INVALID_REQUEST_PARAMETER`. Of two with the same
  number, a server template comes first, then the order in the request.
- **Documents.** If the item has `document`, that is its only document. Else
  the documents are those of the first template in sequence that has any. A
  `document` takes the place of a server template's document: its tabs go onto
  it before later overlays. So with `document`, a server template of the item may have one document
  at most; more is `INVALID_REQUEST_PARAMETER`, since the tabs of the others
  would be lost.
- **Recipients.** A recipient of a later template with the `roleName` of one
  already there changes it: what is sent replaces what is there, as the
  composite page says, and its tabs follow §5.2. One without a `roleName`, or
  with a new one, is added.
- `emailSubject` and `emailBlurb` of an inline template's `envelope`, and
  custom fields, replace earlier ones.

**Joined**

- Documents get new `documentId`s from 1, in the order of the items, and
  recipients new `recipientId`s from 1 in the order they first appear. The
  documentation says that these IDs change. Document IDs may repeat only
  between items. Tabs follow their document. The document keeps its
  `transformPdfFields` and its assignment follows the joined recipient.
  D-0215 covers missing, ambiguous and omitted recipients. Stored custom
  fields get new IDs. Count documents, recipients and tabs against create
  limits during composition, before joining.
- The rule of §5.1 for names and addresses is applied.
- Recipients of the same type with the same `name`, `email` and
  `routingOrder` become one, with all their tabs, as the composite page says.
  In-person signers must also match on `signerName` and `signerEmail`.
  Renumbered `excludedDocuments` are united across items and must agree
  within one item (D-0215). For other fields, the one that has a value gives it. Two different values
  of `clientUserId`, `accessCode`, `note` or `emailNotification` are
  `INVALID_REQUEST_PARAMETER`.
- An `emailSubject` and `emailBlurb` at the top of the request, if not empty,
  are the envelope's. Else the last ones applied are.
- `customFields` at the top of the request are ignored and logged, as the
  documentation says. `documents` and `recipients` at the top beside
  `compositeTemplates` are `INVALID_REQUEST_PARAMETER`.

**Documents in a multipart request.** A part names its item with
`compositeTemplateId` in its `Content-Disposition`, beside `documentId`.
Without it, the `documentId` must fit exactly one `document` of the request.

The result is one definition. From here on it is an ordinary create, with
`status` `created` or `sent`.

### 6.1 As built (core)

`from_template::resolve` takes `compositeTemplates` too, and its result now
lists for each document where it comes from (`DocumentSource`: a stored
template's document by its ID, or a document of the request by item,
`compositeTemplateId` and the `documentId` sent), so that the caller can find
the content of each. Choices made while building it, ours where the
documentation is silent:

- `sequence` is taken as a number or as text of digits; `"0"`, a negative or a
  fraction is `INVALID_REQUEST_PARAMETER` with its path.
- An item's tabs that name a document the item doesn't have are
  `INVALID_REQUEST_PARAMETER` (`compositeTemplates[i].documentId`); a tab that
  names none goes onto the item's document when it has exactly one.
  `excludedDocuments` of a recipient follow the renumbering too, and a tab's
  own `recipientId`, when it has one, follows its recipient's new ID.
- A later template's recipient whose `roleName` is in another recipient list
  (a signer's role sent as a carbon copy) is `INVALID_REQUEST_PARAMETER` with
  its path: changing the kind of a recipient is not offered.
- For joining, a recipient without `routingOrder` is at 1; addresses compare
  without ASCII case, as in §5.3.
- A server template's `emailSubject` and `emailBlurb` count as applied, like
  an inline template's `envelope`.
- `templateId` and `templateRoles` beside `compositeTemplates` are
  `INVALID_REQUEST_PARAMETER`; `pdfMetaDataTemplateSequence` on an item is
  `INVALID_REQUEST_PARAMETER` with its path (refused by name, D-0216).
- Recipient lists other than the four of `RECIPIENT_LISTS` are passed on as
  sent, so the create refuses them by name as it does today.
- A role left out in several items is named once in the audit event.

### 6.2 As built (API)

`POST /envelopes` hands a JSON body with `templateId` or `compositeTemplates`
to `from_templates::resolve_request` before its first check. Each stored
template is read, in one transaction, as the caller sees it (owner and admins,
spec §4) and turned into an `envelopeDefinition`: its subject and blurb, its
documents (`documentId`, `name`, `fileExtension`, `order`), its recipients
with their tabs and its custom fields. After `resolve`, the stored sizes of
the template documents are counted against `api.document_max_bytes` each and
`api.envelope_max_bytes` together, before any is read (over either is `413`
`REQUEST_TOO_LARGE`, as the intake answers): a short request can name one
large template in a thousand composite items. Then the content of each
template document is read from its blob and put into the definition as
`documentBase64`, and the ordinary create runs on the result. The create's
audit event gets `template_ids` (comma-separated) and `roles_left_out` (a JSON
list). The create writes `lastUsed` in its transaction only for templates still
outside the bin.
`INVALID_USERNAME_FOR_RECIPIENT` (listed on the troubleshooting page) joins
`ALL_CODES`. Choices made while building it, ours where the documentation is
silent:

- A template in the recycle bin is not used: `TEMPLATE_DOES_NOT_EXIST`, as for
  a template the caller can't see. An envelope's ID given as `templateId` is
  the same.
- A template recipient's access code is stored hashed, so it can't be sent
  again: `resolve` gets a token in its place, made for this request only, and
  the create stores the template's hash for it. A role's own `accessCode`
  replaces it. Two template recipients with the same code still differ (each
  hash has its own salt), so joining them (§6) is refused.
- `INVALID_USERNAME_FOR_RECIPIENT` and `INVALID_EMAIL_ADDRESS_FOR_RECIPIENT`
  name the `recipientId` of the template recipient with the role, never the
  role's name, as the other recipient errors name an ID.
- In a multipart body, a part names a composite item's document by the
  `documentId` it was sent with and, as a parameter of its own
  `Content-Disposition` beside `documentId`, the item's
  `compositeTemplateId` (its name in any case). With it, the part is that
  item's document with that ID; without it, the `documentId` must fit
  exactly one document sent in the request. A part that fits none or more
  than one, an empty or twice-given `compositeTemplateId`, a document named
  twice, or a part naming a stored template's document (whose content the
  server already has) is `INVALID_REQUEST_PARAMETER`; a document no part or
  `documentBase64` gives is `NO_DOCUMENT_RECEIVED` with its new ID. The
  request's template is looked for before any part is read
  (`intake::PartNames`).
- A document converted when the template was made is handed in as its PDF, so
  the envelope keeps no original of it.
- The paths of tab items left out (§5.2) are logged at debug level, not counted
  with the ignored fields, whose names are fixed.
- The create reads all templates in one consistent snapshot. A later move
  to the bin or purge leaves the copy usable if its blobs are available.
  A missing blob row or object restarts resolution up to twice (D-0218).
  The create updates `lastUsed` once per template in ID order, skipping
  purged templates and those now in the bin.

With the account settings of Plan 3.5 (merged in at `fa39aea`), all our
choice, since the documentation is silent:

- A template gets no copies of the account's custom fields:
  `apply_to_templates` can only be false (Plan 3.5 §5.4), and a copy would
  carry the field's name and ID of that day into every envelope made later. An
  envelope made from a template gets them in the ordinary create, and a
  template field with an account field's name gives it its value. The account's
  IDs stay reserved, so the template's own fields keep clear of them.
- An access code format set for the account holds for a role's own
  `accessCode`, not for the token that stands for a template's stored code:
  that code was checked when it was set, and the token is not a code.
- A type of field the account turned off after a template got one stays on the
  template (what is there stays usable, D-0354), but an envelope made from it
  would add new fields of that type, so the create is refused with the error
  any other create gets (`ACCOUNT_LACKS_PERMISSIONS`).

## 7. Storage and upgrade

One migration, both drivers:

- `envelope.kind`, `envelope` or `template`, with `envelope` as the default,
  and `CHECK (kind IN ('envelope', 'template'))`
- `CHECK (kind <> 'template' OR status = 'created')`, which works on both
  databases and keeps a template from ever having a sent, delivered,
  completed, declined or voided status
- `recipient.template_required`, which may be empty; `recipient.role_name`
  already exists since `0018_bulk.sql` (added for bulk send), so no column for
  it is added here
- a table `template` with one row per template: `name`, `description`, who
  changed it last and when, and when it was last used. Using a template
  writes only `last_used_at` there, so two creates at once don't collide.
- the resolved document of an envelope made from a template (Plan 2.4 §7) is
  kept in document columns that Plan 2.4's migration adds (D-0249); this
  plan's migration adds none for it — the two specs agree that only one of the
  two migrations adds it.

The migration is `0027_templates.sql` (0019 went to Plan 3.5's account
settings and 0020 to 0026 to Plan 2.3's sending console, which merged first). Its first line is `-- oldest-server: this`, as
agreed. Migrations 0011 to 0018
on main already say `this` and came after v0.1.0-rc.2, so that upgrade stops all
servers anyway; templates in the same release cost no extra stop. A server
without this plan reads no kind: it would list a template as a draft and could
send it. The changelog's "Upgrade" section says that all servers stop for the
upgrade.

Limits of our own (D-0218): a request may name 1000 composite templates and
100 different stored templates. The envelope that comes out has the limits of
every envelope.

## 8. The native format (D-0219)

Plan 2.2's design leaves it to Plans 2.1 and 2.3 where the server takes a
native template. This plan doesn't take it: a template here holds documents as
an envelope does. The contract has no field for the values of a native
template's variables. The nearest are those of document generation
(`docGenFormFields`), a feature of its own. Until a plan builds that, a native
template is filled and rendered before it is uploaded, as
`apps/signxline/tests/templates.rs` does.

## 9. Decisions

| | Decision | Basis |
|---|---|---|
| D-0210 | A template is an envelope of another kind that can't be sent. Its parts are rows of the same tables, written through `write.rs`. | Ours (§2.1); agreed: the kind is a required argument of the store's checks, §11 lists every query without `VISIBLE`, a `CHECK` keeps a template from a sent status |
| D-0211 | 25 template operations (§3.1). Each behaves as its twin does on a draft. The list ignores filters it doesn't read; it is by name ascending by default, takes 2,000 at most, searches ASCII letters in any case and puts never-used templates last. | The contract; the rule is ours. The 2,000 is the reference's default limit |
| D-0212 | A template is deleted and restored through `PUT /folders/{folderId}`, and follows a draft's rules in the bin; `purgeState` on `Templates_PutTemplate` is refused by name. | Ours: the reference says a saved template can be purged with the update method and names no operation |
| D-0213 | Roles: matched by `roleName` with its case; a role without name and address is left out unless required; a mismatch is `INVALID_USERNAME_FOR_RECIPIENT`. | Documented (troubleshooting page); agreed as documented. Ours: unknown and repeated roles are refused; one `roleName` once per template |
| D-0214 | Tabs of a role: matched by list, label and document, five types by place; unmatched ones with a place are added. | Documented (composite page, how-to); agreed. Ours: a label without a match and without a place is an error; no label and no place is ignored and logged |
| D-0215 | Composite templates: sequence, one `document` per item, new IDs, equal recipients become one. | Documented (composite page). Ours: the order of equal sequences, one document per server template under `document`, conflicts when recipients are joined, which subject wins |
| D-0216 | Refused by name: `shared` true, `templateLocked` true on a recipient, `defaultRecipient` true, `pdfMetaDataTemplateSequence`, `allowRecipientRecursion` true, `passwordProtected` true and a non-blank `newPassword` (as built: the template-only fields audit of Task 6). A role of `templateRoles` and an inline template's recipient get a create recipient's checks before the template is filled, so a refused field isn't dropped with a role left out (as built). An inline template's `envelope` gets a create's checks, and the fields a create reads other than `emailSubject` and `emailBlurb` (`status`, `documents`, `recipients`, `customFields`, `notification`, `eventNotification`, `workflow`, `enforceSignerVisibility`, `allowReassign`, `envelopeIdStamping`) are refused there by name when not `null` (as built, API audit of Task 6). Ignored: `merge_roles_on_draft`, and `templateLocked` and `templateRequired` on tabs, as today. Labels with `*` aren't patterns. A zip of several templates isn't taken: a create reads JSON or multipart only. | Ours (D-0005) |
| D-0217 | `TEMPLATE_DOES_NOT_EXIST`, `404`, for a template that doesn't exist or that the caller may not see. In a create it is the same answer, without naming which template is missing (as built). | Ours: the public pages list no code. Our own codes: D-0006 |
| D-0218 | A template isn't prepared. An envelope gets copies of its documents. Limits of §7. Its documents are read one by one as stored: `combined`, `archive` and `certificate` are refused by name. Its page images are rendered when asked, as a draft's before preparation. | Ours |
| D-0219 | No native templates in this plan. | Ours (§8) |

## 10. Answers from the maintainer (2026-12-27, #11)

1. **D-0210:** approach B as written, with three conditions: the kind is a
   required argument of the store's checks, without a default; §11 covers the
   queries that don't go through `VISIBLE` and a test shows each leaves a
   template alone; the core refuses to send a template, and a `CHECK` that
   works on both databases keeps a template from a sent status if one can be
   written.
2. **The upgrade:** `-- oldest-server: this` in one release, with a note in the
   changelog's "Upgrade" section.
3. **D-0212:** yes, with a correction: the Templates reference says a saved
   template can be purged with the update method (without explaining how), so
   cite that sentence in the decision and refuse `purgeState` on
   `Templates_PutTemplate` by name.
4. **D-0213:** leave the unfilled role out, as documented; keep the audit event
   naming the roles left out and the error when the role is required; what
   remains passes the ordinary checks for sending.
5. **D-0214:** ignore and log the item without label and place; the published
   Node example has to work; a label that matches nothing and has no place
   stays an error.

Two notes with the answers: Plan 2.5 has merged (#101), so `write.rs` and the
store have settled there, and the branch was rebased onto `main` at `db89909`;
Plan 2.3 (the console) is being built and adds an edit revision to `envelope`,
counted in the same update path, so expect a small conflict there and take the
migration number at merge time.

## 11. Next pass

- The migration in both drivers: `envelope.kind` with a `CHECK` on the status
  of a template (§2.1), `recipient.role_name` and `recipient.template_required`,
  the `template` table; `-- oldest-server: this`; the changelog "Upgrade" note.
- Every query that reads `envelope` without `VISIBLE`, with the kind it means.
  Each store method takes the kind (`EnvelopeKind`) as a required argument, and
  a test shows that each query leaves a template alone. The queries, from the
  code of `main` at `db89909` (same functions in `sqlite/` and `postgres/`):

  | Area | File | Functions |
  |---|---|---|
  | Signing | `signing.rs` | `hold_session` (three statements), `may_fill_in`, `open_signing_link`, `open_recipient_view`, `hand_over`, `session_for_redirect`, `recipients_with_lost_codes`, `insert_adopted_signature`, `mail_place`, `invited_recipients` |
  | Completion | `completion.rs` | `envelope_account`, `completion_candidates` |
  | Connect | `connect.rs` | the sender subquery of `config_row`, `insert_event_notification`, `get_event_notification`, `insert_connect_snapshot`, `get_connect_snapshot`, `append_delivery` |
  | Workflow and notice jobs | `workflow.rs` | `notice_cursor`, `save_notice` (two statements), `lock_due`, `allocate_due`, `save_due`, `take_due`, `scan_due`, `load_steps`, `save_steps`, `workflow_at`, `put_workflow`, `read_access` |
  | Lists | `mod.rs` | `push_list_where` (used by `list_envelopes`, its count and search): templates are left out of envelope lists and lists of templates filter by kind |
  | Purging | `mod.rs` | `purge_draft` for both kinds of draft in the bin (D-0212) |
  | Envelope writes | `mod.rs` | `insert_envelope` writes the kind; `versioned_envelope` takes the kind beside the account and viewer check; `update_with_policy` refuses a status change on a template |
  | Bulk send | `bulk.rs` | writes envelopes through the envelope methods above; its calls pass the kind |
- Each operation: fields read, refused and ignored, compared with the
  definitions of `api/esignature.yaml`; its errors.

  The contract names each operation, its query parameters and its body
  definition as follows (pinned `esignature.rest.swagger-v2.1.json`):

  | Operation | Method and path | Query parameters | Body definition |
  |---|---|---|---|
  | `Templates_PostTemplates` | POST `/v2.1/accounts/{accountId}/templates` | — | `envelopeTemplate` |
  | `Templates_GetTemplates` | GET `/v2.1/accounts/{accountId}/templates` | `count`, `created_from_date`, `created_to_date`, `folder_ids`, `folder_types`, `from_date`, `include`, `is_deleted_template_only`, `is_download`, `link_configuration_id`, `modified_from_date`, `modified_to_date`, `order`, `order_by`, `search_fields`, `search_text`, `shared_by_me`, `start_position`, `template_ids`, `to_date`, `used_from_date`, `used_to_date`, `user_filter`, `user_id` | — |
  | `Templates_GetTemplate` | GET `/v2.1/accounts/{accountId}/templates/{templateId}` | `include` | — |
  | `Templates_PutTemplate` | PUT `/v2.1/accounts/{accountId}/templates/{templateId}` | — | `envelopeTemplate` |
  | `Documents_GetTemplateDocuments` | GET `/v2.1/accounts/{accountId}/templates/{templateId}/documents` | `include_agreement_type`, `include_is_edited`, `include_tabs` | — |
  | `Documents_PutTemplateDocuments` | PUT `/v2.1/accounts/{accountId}/templates/{templateId}/documents` | — | `envelopeDefinition` |
  | `Documents_DeleteTemplateDocuments` | DELETE `/v2.1/accounts/{accountId}/templates/{templateId}/documents` | — | `envelopeDefinition` |
  | `Documents_GetTemplateDocument` | GET `/v2.1/accounts/{accountId}/templates/{templateId}/documents/{documentId}` | `encrypt`, `file_type`, `show_changes` | — |
  | `Documents_PutTemplateDocument` | PUT `/v2.1/accounts/{accountId}/templates/{templateId}/documents/{documentId}` | `is_envelope_definition` | `envelopeDefinition` |
  | `Recipients_GetTemplateRecipients` | GET `/v2.1/accounts/{accountId}/templates/{templateId}/recipients` | `include_anchor_tab_locations`, `include_extended`, `include_tabs` | — |
  | `Recipients_PostTemplateRecipients` | POST `/v2.1/accounts/{accountId}/templates/{templateId}/recipients` | `resend_envelope` | `templateRecipients` |
  | `Recipients_PutTemplateRecipients` | PUT `/v2.1/accounts/{accountId}/templates/{templateId}/recipients` | `resend_envelope` | `templateRecipients` |
  | `Recipients_DeleteTemplateRecipients` | DELETE `/v2.1/accounts/{accountId}/templates/{templateId}/recipients` | — | `templateRecipients` |
  | `Recipients_DeleteTemplateRecipient` | DELETE `/v2.1/accounts/{accountId}/templates/{templateId}/recipients/{recipientId}` | — | `templateRecipients` |
  | `Recipients_GetTemplateRecipientTabs` | GET `/v2.1/accounts/{accountId}/templates/{templateId}/recipients/{recipientId}/tabs` | `include_anchor_tab_locations`, `include_metadata` | — |
  | `Recipients_PostTemplateRecipientTabs` | POST `/v2.1/accounts/{accountId}/templates/{templateId}/recipients/{recipientId}/tabs` | — | `templateTabs` |
  | `Recipients_PutTemplateRecipientTabs` | PUT `/v2.1/accounts/{accountId}/templates/{templateId}/recipients/{recipientId}/tabs` | — | `templateTabs` |
  | `Recipients_DeleteTemplateRecipientTabs` | DELETE `/v2.1/accounts/{accountId}/templates/{templateId}/recipients/{recipientId}/tabs` | — | `templateTabs` |
  | `Tabs_GetTemplateDocumentTabs` | GET `/v2.1/accounts/{accountId}/templates/{templateId}/documents/{documentId}/tabs` | `page_numbers` | — |
  | `CustomFields_GetTemplateCustomFields` | GET `/v2.1/accounts/{accountId}/templates/{templateId}/custom_fields` | — | — |
  | `CustomFields_PostTemplateCustomFields` | POST `/v2.1/accounts/{accountId}/templates/{templateId}/custom_fields` | — | `templateCustomFields` |
  | `CustomFields_PutTemplateCustomFields` | PUT `/v2.1/accounts/{accountId}/templates/{templateId}/custom_fields` | — | `templateCustomFields` |
  | `CustomFields_DeleteTemplateCustomFields` | DELETE `/v2.1/accounts/{accountId}/templates/{templateId}/custom_fields` | — | `templateCustomFields` |
  | `Pages_GetTemplatePageImages` | GET `/v2.1/accounts/{accountId}/templates/{templateId}/documents/{documentId}/pages` | `count`, `dpi`, `max_height`, `max_width`, `nocache`, `show_changes`, `start_position` | — |
  | `Pages_GetTemplatePageImage` | GET `/v2.1/accounts/{accountId}/templates/{templateId}/documents/{documentId}/pages/{pageNumber}/page_image` | `dpi`, `max_height`, `max_width`, `show_changes` | — |
  | `Folders_PutFolderById` | PUT `/v2.1/accounts/{accountId}/folders/{folderId}` | — | `foldersRequest` |

  For each operation the full spec lists, field by field, what is read, what
  is refused by name and what is ignored and logged: the rules of §4 to §6 and
  D-0216, compared with these definitions and with the operations' envelope
  twins.

### Order of work

1. Migration in both drivers: `envelope.kind` and its two `CHECK`s,
   `recipient.template_required`, the `template` table; `-- oldest-server: this`;
   the changelog "Upgrade" note. `storetest` cases for the default, the kinds
   and a template that cannot leave `created`.
2. Store: `EnvelopeKind` in the checks and in the methods of the §11 table; the
   list filter and purging. `storetest` for every method with the wrong kind,
   and one test per area that leaves a template alone.
3. Core: the kind on the envelope model; the core refuses to send or sign a
   template; a template's recipients carry `roleName` (unique per template,
   byte for byte) and `templateRequired`; no preparation of a template; the
   template table row written on create and its `last_used_at` on use.
4. API: the 25 operations in `api/operations.yaml` (`make api`, `make api-check`,
   `contract_names.rs`), a thin handler per operation onto the draft code, the
   list's filters and `include`, the folders bin (D-0212), `TEMPLATE_DOES_NOT_EXIST`.
5. Envelope create from templates: the core function of §2.2; `templateId` with
   `templateRoles`; `compositeTemplates`; the rules of §5.1, §5.2 and §6; the
   limits of §7.
6. Docs: `docs/compat/decisions.md` entries with sources, the matrix rows, the
   changelog "Upgrade" note.

### Tests

- The requests of the four example programs as each of the four languages
  builds them ("Create a template", "Use a template", "Add a document to a
  template", "Set template tab values"), and the envelopes can be signed.
- Every store method with the wrong kind; a template is not sent, signed,
  listed, completed, purged by another operation, or touched by Connect,
  workflow, notice, bulk send or lists.
- Each row of the §5.1 table; each rule of §5.2 and §6; the limits of §7; the
  `purgeState` refusal and the bin of D-0212.
- Each operation's errors; `TEMPLATE_DOES_NOT_EXIST` for a missing template and
  one the caller may not see; `ENVELOPE_DOES_NOT_EXIST` for a template ID given
  to an envelope operation.
- `make test-pg` for the store (both databases), `make test-convert` where
  conversion is touched, `make api-check` after the contract change.
- The order of work, and the tests: every store method with the wrong kind, the
  four examples' requests, each row of §5.1 and each rule of §5.2 and §6.
- `docs/compat/decisions.md` entries with their sources, and the matrix.
