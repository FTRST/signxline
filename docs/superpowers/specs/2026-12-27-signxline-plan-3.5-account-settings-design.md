# signxline — Plan 3.5 Design for account settings

Proposed 2026-12-27 for [issue
#21](https://github.com/occupysaas/signxline/issues/21). The work lands in one pull
request. [Brief](../../paths/plan-3.5-account-settings.md),
[roadmap](2026-11-06-signxline-roadmap-design.md) §7.3,
[breakdown](2026-11-06-signxline-breakdown-estimates.md) §4.

## 1. Purpose

An account admin can read and change how the account behaves: the date a signer sees,
default reminders and expiry, the envelope ID stamp, access codes, bulk sending,
embedded signing, field types, password rules and the custom fields that every new
envelope gets.

One rule leads this design: **the API never says that a setting is on when it does
nothing.** A property is enforced, or it is a fixed fact about this server, or the
answer leaves it out and a request to change it is refused. No property is merely
stored.

Out of scope: sign-up (3.6), users, groups and permission profiles (3.2), brands
(3.3), SMS (3.4), templates (2.1) and any settings page in the console.

## 2. Contract and evidence

Names come from the published MIT file `esignature.rest.swagger-v2.1.json` at commit
`858a3ae59b0edbc8beea4fa3a6d7fe803833dd68`. The local copy has the SHA-256 that
[api/README](../../../api/README.md) gives. "The spec file" below means this file.
These public pages were read on 2026-12-27, under
`https://developers.docusign.com/docs/esign-rest-api/`:

- `reference/accounts/accounts/updatesettings/` and `…/listsettings/` (the first
  part of each; the property texts were read in the spec file)
- `reference/accounts/accountpasswordrules/update/`
- `reference/accounts/accountcustomfields/create/`
- `reference/accounts/accounttabsettings/update/`
- `reference/envelopes/envelopecustomfields/create/`
- `esign101/error-codes/` and `…/troubleshooting-common-errors/`

No DocuSign account, web app, signing page or email was observed. Where the text
says "we", the sources are silent and the rule is ours (§11).

### 2.1 Operations in scope

All paths are below `/restapi/v2.1/accounts/{accountId}`. "Member" is any caller that
passes `guard.rs::Caller`: a token with `signature` and a membership of the account.
"Admin" also needs `caller.viewer.admin`. Anyone else gets `403`
`USER_LACKS_PERMISSIONS` before the body is read, as in `connect.rs::admin_only` and
`disclosure.rs::put_disclosure`.

| Operation | Method and path | Who | Answer |
|---|---|---|---|
| `Settings_GetSettings` | GET `/settings` | member | 200, `accountSettingsInformation` |
| `Settings_PutSettings` | PUT `/settings` | admin | 200 without a body, as the spec file has it |
| `AccountPasswordRules_GetAccountPasswordRules` | GET `/settings/password_rules` | member | 200, `accountPasswordRules` |
| `AccountPasswordRules_PutAccountPasswordRules` | PUT `/settings/password_rules` | admin | 200, `accountPasswordRules` |
| `TabSettings_GetTabSettings` | GET `/settings/tabs` | member | 200, `tabAccountSettings` |
| `TabSettings_PutSettings` | PUT `/settings/tabs` | admin | 200, `tabAccountSettings` |
| `AccountCustomFields_GetAccountCustomFields` | GET `/custom_fields` | member | 200, `AccountCustomFields` |
| `AccountCustomFields_PostAccountCustomFields` | POST `/custom_fields` | admin | 201, `AccountCustomFields` |
| `AccountCustomFields_PutAccountCustomFields` | PUT `/custom_fields/{customFieldId}` | admin | 200, `AccountCustomFields` |
| `AccountCustomFields_DeleteAccountCustomFields` | DELETE `/custom_fields/{customFieldId}` | admin | 200 without a body |

Members may read because senders need the field types and custom fields, and none of
these answers holds a secret. The password page says that only an admin may change
the rules. The other pages say it for single settings; we ask for it on every write.

`Accounts_GetAccount` is selected already. It gains `include_account_settings`: with
`true` its `accountSettings` is the answer of `Settings_GetSettings`. The spec file
documents this parameter, and today it is ignored (`account.rs::get_account`).
`include_trial_eligibility` stays ignored.

### 2.2 Operations of the area that stay out

| Operations | Why |
|---|---|
| `NotificationDefaults_{Get,Put}NotificationDefaults` | Which emails a user gets, not reminders or expiry. We can't turn single emails off. They stay refused as Plan 2.5 left them (`routes.rs`). |
| `PasswordRules_GetPasswordRules` (`/current_user/password_rules`) | It serves a page where users change their password. There is none. Plan 3.2 can add it. |
| `BCCEmailArchive_*`, `ENoteConfiguration_*`, `Watermark_*`, `WatermarkPreview_*`, `EnvelopePurgeConfiguration_*` | Features that aren't built. |
| `Tabs_{Get,Post}TabDefinitions`, `Tab_{Get,Put,Delete}CustomTab` | Saved custom fields for the page editor, not tab settings. |
| `ConsumerDisclosure_*`, `AuditEvents_GetAuditEvents` | Built in Plan 1.3 (§7). |
| `PermissionProfiles_*`, `UserSettings_*`, `UserCustomSettings_*` | Plan 3.2. |
| `Accounts_DeleteAccount`, `Accounts_GetProvisioning` | Plan 3.6, if at all. |

Absent operations keep answering `RESOURCE_NOT_FOUND`.

### 2.3 What enters the contract

Add the ten operations to `api/operations.yaml` with their reference pages and run
`make api`. Two generated files grow, because `accountSettingsInformation` alone has
865 properties, 401 of which end in `Metadata`. Add `RequestBody` types and their
rows in the tests of `names.rs`. Every body takes the small body limit
(`routes.rs::SMALL_BODY_LIMIT`).

## 3. The settings object

### 3.1 Four classes

| Class | GET | PUT with the value GET shows | PUT with another value |
|---|---|---|---|
| Enforced | current value, `rights` `editable` for an admin | accepted, nothing happens | checked, stored, works at once |
| Fixed | the constant or derived value, `rights` `read_only` | accepted, nothing happens | `400` `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it |
| Not offered: every other property of the spec file | left out | cannot arise | the same refusal, whatever the value |
| Not in the spec file | left out | cannot arise | ignored, as everywhere (D-0005) |

- `null` counts as not sent. `…Metadata` objects in a request are ignored. So a client
  may send back the whole answer of a GET, and nothing changes.
- A refusal is for the whole call: nothing is stored. It names the first property in
  the order of the spec file. The names are ours, from `contract_names.rs`, never the
  caller's text.
- "Not offered" is refused even for `false`. For many properties `false` would also
  be a lie: a client that turns off something we always do must hear about it.
- GET answers the matching `…Metadata` object (`settingsMetadata`) wherever the spec
  file has one, with `rights` and, for a list of values, `options`. A caller who is
  no admin sees `read_only` everywhere. `uiHint`, `uiOrder`, `uiType` and
  `is21CFRPart11` are left out.

### 3.2 Enforced settings

Paths are in `crates/signxline-api/src` unless another crate is named.

| Property | Default (today's behaviour) | What it changes, and where |
|---|---|---|
| `signDateFormat` | `MM/dd/yyyy`, or what the operator set | How a date-signed field shows and prints. It is the column `account.date_format`, read by `write.rs` for the signing page and by `complete.rs::date`. Accepted: `MM/dd/yyyy`, `MM-dd-yyyy`, `dd-MM-yyyy`, `dd.MM.yyyy`, `yyyy-MM-dd`, `yyyy/MM/dd`. |
| `accountNotification.expirations.expireEnabled`, `expireAfter`, `expireWarn` | `expireAfter` is `api.default_expiry_days` (120), enabled unless that is 0, no warning | The expiry of each envelope that doesn't set its own. In `notices.rs::{resolve_notification,effective,start_clocks}`. |
| `accountNotification.reminders.reminderEnabled`, `reminderDelay`, `reminderFrequency` | `false`, `0`, `0` | The reminders of envelopes that take the account's defaults. Same places. |
| `envelopeStampingDefaultValue` | `false` | The value of `envelopeIdStamping` when a create leaves it out. In `envelopes.rs::check_definition`. |
| `accessCodeFormat.formatRequired`, `minimumLength`, `letterRequired`, `numberRequired`, `specialCharacterRequired` | `false`, `0`, `false`, `false`, `false` | Which access codes a sender may set. Checked before `envelopes.rs::hash_access_code`, for a create and for `recipients.rs`. |
| `allowBulkSend` | `true` | When `false`, `bulk.rs::submit` refuses both the test and the send of a list. |
| `inSessionEnabled` | `true` | When `false`, nobody can add or send to embedded recipients. In `envelopes.rs`, `recipients.rs` and `bulk.rs`. |
| Six switches in `tabAccountSettings` | `true` | Which field types can be added (§6). |

**Dates.** The spec file lists 18 formats. We take the six that `complete.rs::date`
prints now. All have ten characters, so a change can't make a date too long for its
field on an envelope that is out. The other twelve are refused with
`NOT_IMPLEMENTED_IN_THIS_RELEASE`. An operator can set others, such as `dd/MM/yyyy`,
with `signxline account set`. GET shows what is stored, and sending it back is
accepted. A change counts for everyone who signs after it, as the command does today.
The time zone has no documented property that says "for signing dates", and the
documented values are names of a list we don't have. It stays with the command, and
`timezoneOffsetAPI` and `timezoneOffsetUI` are not offered.

**Notification.** The spec file says of an envelope's `expirations.expireEnabled`
that without `true` the account's default counts. So:

- Without a `notification` on the envelope, and with `useAccountDefaults` `true`, the
  envelope takes all of the account's defaults, reminders included.
- With a `notification` and `useAccountDefaults` `false`, reminders are as sent. The
  expiry is the envelope's own if `expireEnabled` is `true`, else the account's,
  with its warning.
- The bounds are those of D-0252: 1–3650 days for an enabled expiry, 0–3650 for the
  others, the warning shorter than the lifetime. The result after merging has to pass.
- `expireEnabled` `false` on the account means that its envelopes don't expire by
  default. While an account hasn't set its expiry, the operator's
  `api.default_expiry_days` counts, also after the operator changes it.
- A draft follows the account until it is sent. The send stores the values (D-0252),
  so a later change never touches an envelope that is out. A later `PUT` of its
  reminders alone keeps the expiry it was sent with. Only a `PUT` with
  `useAccountDefaults` `true` asks for the account's values of that day.
- A `notification` that gives nothing, such as `{}`, means the account's defaults on a
  draft and the values it was sent with on an envelope that is out.
- `userOverrideEnabled` is fixed at `true`. `smartReminderEnabled` and
  `maximumReminderCount` are refused if they ask for something, as on an envelope.

`resolve_notification` gets the defaults while the body is parsed today. It must keep
"not sent" apart from "off", and apply the defaults inside the transaction. The
`default` argument in `envelopes.rs::{create_envelope,put_envelope,dispatch_child}`
goes away.

**Access codes.** With `formatRequired` `true`, a code needs at least `minimumLength`
characters (0 to 50) and at most 50, as codes are documented, a letter, a digit
0–9 and a special character where asked. A special character is neither a letter, a
digit nor white space. As documented, the code can't hold `<`, `>`, `&` or `#`. A bad
code is `INVALID_REQUEST_PARAMETER` on that recipient, or on the create. The
message names the field, never the code or what it lacks. Stored codes stay valid:
only their hashes are kept, and signers hold them already. `[omitted]` in a `PUT`
keeps the stored code (D-0134) and isn't checked. The other four values do nothing
while `formatRequired` is `false`; this is what the property says.

**Bulk sending off.** The refusal is `400` `ACCOUNT_LACKS_PERMISSIONS`, documented for
an account without the feature or setting. Lists can still be read, changed and
deleted. Copies that were accepted before go out: a batch cut in half would be worse.

**Embedded signing off.** A new `clientUserId`, by a create, `POST …/recipients` or a
change, is `ACCOUNT_LACKS_PERMISSIONS`; on a list it is that item's error. So is the
send of an older draft that has one. Envelopes that are out keep working, views
included: their embedded signers get no email, and would be stuck. In-person signing
has no `clientUserId` and isn't touched.

### 3.3 Fixed settings

These say what the server does today. Each is true, and none can be changed.

| Value | Properties |
|---|---|
| `true` | `usesAPI`, `enableSequentialSigningAPI`, `allowEnvelopeCustomFields`, `allowReminders`, `allowScheduledSending`, `allowDelayedRouting`, `allowAdvancedRecipientRoutingConditional`, `specifyDocumentVisibility`, `inPersonSigningEnabled`, `sendToCertifiedDeliveryEnabled`, `envelopeIntegrationEnabled`, `allowDataDownload`, `requireDeclineReason`, `enableEnvelopeStampingByAccountAdmin` |
| `false` | `attachCompletedEnvelope`, `require21CFRpt11Compliance`, `singleSignOnEnabled`, `signTimeShowAmPm` |
| other constants | `signTimeFormat` `none`, `documentConversionRestrictions` `no_restrictions` |
| derived | `accountName` from the account; `signingSessionTimeout` from `ApiState::session_idle` in minutes; `bulkSendMaxCopiesInBatch` (1000, `bulk.rs::MAX_COPIES`); `bulkSendMaxUnprocessedEnvelopesCount` (2000, `bulk.rs::LIMIT`) |

Three deserve a word:

- `requireDeclineReason`: `finish.rs::decline` in `signxline-signing` refuses an empty
  reason, always. Making it optional would change the signing page for no gain to
  signers.
- `allowDataDownload`: turning it off would close `GET …/form_data`, but the same
  values are in the tabs of each recipient. The switch would promise more than it does.
- `singleSignOnEnabled`: Plan 3.1 takes this one over.

The two `bulkSendMax…` properties have no description in the spec file. We read them
by their names.

### 3.4 Not offered, by group

| Group | Examples | Note |
|---|---|---|
| Features that aren't built | identity checks (`idCheck…`, `allowIDV…`), payments, notaries, PowerForms, comments, markup, `waterMarkEnabled`, supplemental documents, agents, editors, certificates of signers, `allowServerTemplates`, brands, signing groups, SMS | The plan that builds one moves it. |
| Retention | `documentRetention`, `documentRetentionPurgeTabs`, `draftEnvelopeRetention`, `recycleBinEnvelopeRetention` | Refused with care: an admin who sets a deletion date relies on it. |
| Consent | `useConsumerDisclosure`, `useConsumerDisclosureWithinAccount`, `consumerDisclosureFrequency`, `allowCDWithdraw` | The disclosure of a language decides (D-0138). |
| How signers sign | `disableUploadSignature`, `disableStyleSignature`, `signerMustHaveAccount`, `signerLoginRequirements` | |
| Sign-in | `sessionTimeout`, `disableMultipleSessions`, `rsaVerid…` | A sign-in lasts eight hours, with no idle limit. `rsaVeridPassword` is a secret and is never stored or logged. |
| Defaults of fields | `sendingTagsFont…`, `dataPopulationScope`, `anchorPopulationScope` | |
| Billing, plan, support and user interface | `accountUISettings`, `enable…` flags without a description, properties reserved for DocuSign | |

## 4. Password rules

### 4.1 Where passwords are set

Today only the operator sets one, in two places of `apps/signxline`:

- `admin.rs::create_user_with_password`, for `signxline user create --password-stdin`
- `seed.rs::apply_seed`, for a new user and for a changed password

No page and no API operation sets, changes or resets one. Both places hash with
`admin.rs::hash_password`. The rules become a function in `signxline-core`, called in
both places. Plan 3.2 must call it wherever it lets anyone set a password.

### 4.2 Which rules

| Property | Class and default |
|---|---|
| `passwordStrengthType` | enforced, `basic`. `basic` is 6 characters. `medium` is 7 with an upper case letter, a lower case letter and a digit or special character. `strong` is 9 with an upper case letter, a lower case letter, a digit and a special character. `custom` uses the values below. |
| `minimumPasswordLength` | enforced, `6`; 6 to 15 |
| `passwordIncludeUpperCase`, `passwordIncludeLowerCase`, `passwordIncludeDigit`, `passwordIncludeSpecialCharacter`, `passwordIncludeDigitOrSpecialCharacter` | enforced, `false` |
| `expirePassword`, `minimumPasswordAgeDays`, `questionsRequired` | fixed: `false`, `0`, `0` |
| `expirePasswordDays`, `lockoutDurationMinutes`, `lockoutDurationType` | not offered: left out, refused |

- With `basic`, `medium` or `strong`, GET shows the values that the type stands for. A
  PUT that changes a single value needs `custom`, sent with it or stored. It starts
  from the values in force. A contradiction, such as `basic` with length 12, is
  `INVALID_REQUEST_PARAMETER`.
- The spec file notes at the two rules on special characters that a password can't
  hold `<`, `>` or spaces. We apply this only while one of the two is on, as it is with
  `medium` and `strong`. So a long phrase with spaces stays possible under `basic`.
- Length counts characters. The limit of 1024 bytes stays (`login.rs`).
- GET answers the `…Metadata` objects with their documented bounds:
  `minimumPasswordLengthMetadata` 6 and 15, and the four types in
  `passwordStrengthTypeMetadata`.
- **Expiry is refused.** Users can't change their password, so an expired one would
  shut them out until the operator helps.
- **Lockout isn't offered.** The documentation has a lockout after three failures.
  D-0128 explains why we limit the rate instead: anyone who knows an address could
  keep its owner out. We say nothing about lockout rather than show `2` minutes that
  don't exist.

### 4.3 Which account's rules

A user can belong to several accounts. A new password must pass the rules of every
account that the user belongs to when the command ends, with memberships that the
same command adds. A user without an account gets the default rules. In a seed the
check comes after the memberships, before the commit, so one bad password writes
nothing. The error names the user and the rule, never the password.

**This changes today's behaviour in one point:** the operator can set a password of
one to five characters now, and can't after this plan. The documentation gives 6 as
the default, and showing 6 without enforcing it would break the rule of §1.

### 4.4 Existing passwords

They stay valid. We hold only hashes and can't check them. Stricter rules count for
the next password that is set. Signing in checks no rules, and changing the rules
ends no session or token. A seed that runs again with the same password finds it
unchanged (`verify_password`) and doesn't check it, so it stays repeatable. Someone
who joins a stricter account later keeps the password.

## 5. Account custom fields

### 5.1 The fields

- Kinds: `text` (also when `customFieldType` is missing) and `list`. The kind can't
  change: another one is `INVALID_REQUEST_PARAMETER`.
- `name` is required, unique in the account across both kinds, and has at most 1000
  bytes, as on an envelope (D-0135). `mailingListId` in any case is refused, because
  bulk sending uses that name and an ordinary send refuses it
  (`envelopes.rs::require_ordinary_send`).
- `value` is the default for new envelopes. A text has at most 100 characters.
- A list has at least one item, no item twice, at most 100 characters each and 2000
  together. Its `value` is empty or one of the items. `listItems` on a text field that
  aren't empty are refused.
- An account has at most 100 fields (our limit).
- `fieldId` is ours: a number from 1,000,000,000 up, counted per account and never
  used again. A `fieldId` in a POST is ignored. In a PUT the path decides, and a
  different one in the body is refused. The range fits `CALLER_ID_MAX` (2,147,483,647)
  and keeps clear of the small numbers that clients choose on an envelope.
- An unknown ID is `CUSTOM_FIELD_DOES_NOT_EXIST`.
- PUT changes what is sent and keeps the rest.
- POST and PUT answer with the one field of the request, in its list, as D-0006 does
  for envelopes. The page doesn't say whether the answer holds all fields. With all of
  them a client could not tell which one it made.
- `configurationType` and `errorDetails` are ignored.

### 5.2 What a new envelope gets

The spec file says that such a field is available for all new envelopes. We copy
every account field into each envelope that `POST /envelopes` creates, drafts too,
with its ID, name, kind, `show`, `required`, items and default value.

The sender sets a value by sending the field in `customFields`:

- An item with the account field's `fieldId` sets that field. The name may be missing;
  another name is `INVALID_REQUEST_PARAMETER`.
- Else an item with the same name and the same kind sets it, and keeps the `fieldId`
  the sender gave, if any.
- An item without a `value` leaves the account's. Two items for one field are
  `INVALID_REQUEST_PARAMETER`.
- The same name with the other kind is `INVALID_REQUEST_PARAMETER`, as names are
  unique in an envelope.
- For a field set in this way the account decides `show`, `required` and the items.
- The value of a list has to be one of its items, or empty.
- Other items stay the envelope's own, as today.

After that the copy is an ordinary field of the envelope, and the operations of D-0135
work on it. Our own numbers for the envelope's other fields skip the account's range,
so they still start at 1. Copies count towards the 1000 fields of an envelope.

An account without fields behaves exactly as today.

### 5.3 Required fields

The spec file says that senders must fill a required field before they can send. At the
send, each account field that is `required` at that moment needs a field of its name and
kind in the envelope with a value that isn't blank, and for a list one of the account's items, also when the
sender has changed those of the envelope. Else the send is `ENVELOPE_IS_INCOMPLETE`, and
the message names the `fieldId`.

- The check runs for a create with `sent`, for the send of a draft, for a scheduled
  send when it is armed, and for each copy of a bulk send, in the test and at
  dispatch. It sits beside `require_ordinary_send`. For a bulk copy the values of the
  copy count.
- A draft older than the field has no copy. Its sender adds the field by name first.
- After the send, a change or deletion that would empty a field that the account requires
  at that moment fails on that item with `INVALID_REQUEST_PARAMETER`. What was required
  at the send isn't kept: once the account no longer requires or has the field, its value
  is the sender's data (§5.4), and the audit events show each change.
- `required` on a field that only the envelope has stays stored without effect, as
  today. Enforcing it would break clients that send it now. The matrix says so.
- `show` is stored and answered. The certificate doesn't list custom fields. The
  matrix says this too.

### 5.4 Change and deletion

Changes count for envelopes that are created later. Deleting a field leaves the copies
in envelopes alone: they are the sender's data by then. There is no templates API yet.
`apply_to_templates=true` is `NOT_IMPLEMENTED_IN_THIS_RELEASE` on all three writes;
`false`, empty or missing is fine. Plan 2.1 implements it.

## 6. Tab settings

`GET` and `PUT /settings/tabs` and `tabAccountSettings` inside `/settings` are the same
data and the same code. The classes of §3.1 count here too.

| Class | Properties |
|---|---|
| Enforced, default `true` | `textTabsEnabled` (`textTabs`), `checkboxTabsEnabled` (`checkboxTabs`), `radioTabsEnabled` (`radioGroupTabs`), `listTabsEnabled` (`listTabs`), `noteTabsEnabled` (`noteTabs`), `numericalTabsEnabled` (`numericalTabs`) |
| Fixed `true` | `tabDataLabelEnabled`, `tabLockingEnabled`, `dataFieldSizeEnabled` |
| Fixed `false`: we refuse these fields (`tabs/mod.rs` in `signxline-core`, D-0145), or don't have the feature. `tabOrder` is stored, but the signing page doesn't follow it. | `allowTabOrder`, `approveDeclineTabsEnabled`, `calculatedFieldsEnabled`, `dataFieldRegexEnabled`, `drawTabsEnabled`, `prefillTabsEnabled`, `savingCustomTabsEnabled`, `sharedCustomTabsEnabled` |
| Not offered: reserved, without a description, or see below | `tabTextFormattingEnabled`, `firstLastEmailTabsEnabled`, `senderToChangeTabAssignmentsEnabled`, `tabLocationEnabled`, `tabScaleEnabled`, `uriTabsEnabled`, `enableTabAgreementDetails` |

A switch covers exactly the list in brackets. Number, email and date fields have types
of their own and no switch. Signatures, initials, names and the signing date can't be
turned off.

- **Adding.** A field of a type that is off is `ACCOUNT_LACKS_PERMISSIONS`: the whole
  call on a create, the item on `POST …/tabs` and in recipients. The check sits in
  `tabs.rs::plan`, after the fields that the recipient holds already are left out. So a
  client can send back what it read. `EnvelopeTabs` carries the switches.
- **Form fields of a PDF.** `transformPdfFields` makes fields as well. One of a type
  that is off fails the document with the same error, as a type we don't offer does
  now (`map_fields` in `tabs/transform.rs`, called in `prepare.rs`). Leaving the field
  out would change what the signer is asked.
- **Existing fields** can be changed, moved, deleted, sent and filled. The switch is
  about adding.
- `tabTextFormattingEnabled` isn't offered: colour, italic and underline are ignored.
- The metadata names are the spec file's own: `checkBoxTabsMetadata`,
  `calculatedFieldsMetadata`, `textTabsMetadata` and so on, without `Enabled`.

## 7. Envelope audit events

Nothing is left to build. The spec file has one path with "audit" in it, `GET
/v2.1/accounts/{accountId}/envelopes/{envelopeId}/audit_events`, with the operation
`AuditEvents_GetAuditEvents` and the definitions `envelopeAuditEventResponse` and
`envelopeAuditEvent`.

| Contract | Code |
|---|---|
| The operation and its path | `routes.rs::ROUTES` has it, served by `audit.rs::get_audit_events` |
| `auditEvents[].eventFields[]` with `name` and `value` | `audit.rs::{AuditEventsResponse,AuditEventResponse,NameValue}` |
| `originalValue`, `errorDetails` of `nameValue` | Left out: we have nothing to say there |
| `locale`, 13 languages | Ignored. Messages are English, our own text. |

The events, their fields and the chain are D-0137. Later plans add actions, and
`audit.rs::message` shows an action without a sentence by its name. This plan changes
none of it. It adds one row to the matrix, that `locale` is ignored.

## 8. Requests, writers and records

- **Partial updates.** The settings page says that a PUT needs only the properties that
  change. We do the same for password rules, tab settings and one custom field, whose
  pages are silent but mark every field as optional. Nested objects merge as well. An
  empty body or `{}` changes nothing and is `200`.
- **Types.** Booleans are `true`, `false` or these words as text in any case; numbers
  are integers or their digits (`json.rs::{de_str_or_bool,de_str_or_num}`). Another
  type is `INVALID_REQUEST_BODY` with the path. A value out of range or outside a list
  is `INVALID_REQUEST_PARAMETER` with the path. Values of a list match exactly.
  Answers are strings, as the contract types them.
- **Names** match in any case, and a name with two values is refused (D-0180).
- **All or nothing.** The merged result is checked as a whole, then stored in one
  transaction.
- **Two writers.** A write locks the account's row, reads, merges, checks and writes.
  PostgreSQL uses `FOR NO KEY UPDATE`, which doesn't block the foreign keys of new
  envelopes. SQLite has `BEGIN IMMEDIATE` already. Two admins who change different
  properties both succeed. For the same property the last one wins. The contract has
  no version to compare, so we add none.
- **Readers.** An operation reads the settings in the transaction that uses them, not
  from `Caller::account`, which was read earlier and which a worker may hold for long.
  The access code check reads them in a short transaction before hashing, as no
  transaction is open then. A change counts for operations that read after its commit.
- **Damaged data.** Stored settings that don't parse are a `500`, logged without their
  values. They never fall back to the defaults, because that could turn a rule off.
- **Record.** Each write that changes something adds a row to `account_change` in the
  same transaction: who, when, from which address, and for each property the old and
  the new value. The date format set by `signxline account set` is recorded too, with
  no user. A write that changes nothing adds none. None of these values is a secret.
  The table is append-only, with triggers like those of `audit_event`. The contract has
  no operation to read it, so the operator reads it in the database. A log line names
  the account, the user and the properties, not the values.

## 9. Data model and upgrade

### 9.1 Storage

`account.settings` exists since migration 0001 (`TEXT` on SQLite, `JSONB` on
PostgreSQL). It is `{}` for every account that `admin.rs` or `seed.rs` makes, and no
code reads it. We use it:

```json
{"version": 1, "settings": {}, "notification": {}, "accessCode": {}, "tabs": {}, "password": {}}
```

It holds only what an admin has set. What is missing has its default, so `{}` is
today's behaviour and no account needs a change. `date_format` stays in its own column.
A seed file with a `date_format` puts the operator's value back over an admin's on each
run; this is intended, and the changelog says it.

`Tx::upsert_account` writes the whole column on a conflict, and a seed that renames an
account uses it. Take `settings` out of that update and add `Tx::lock_account_settings`
and `Tx::set_account_settings`. Else a rename could undo an admin's change.

### 9.2 One migration

- `account_custom_field`: `account_id`, `field_id`, `kind`, `name`, `value`, `show`,
  `required`, `list_items`. Key (`account_id`, `field_id`), unique (`account_id`,
  `name`). The columns are those of `custom_field` in 0004.
- `account.next_custom_field_id`, a number with the default 1000000000.
- `account_change`: `account_id`, `seq`, `at`, `actor_user_id`, `actor_name`,
  `client_ip`, `action`, `details`. Key (`account_id`, `seq`), and the triggers that
  refuse an update, a delete and, on SQLite, a replace. `seq` is given out under the
  lock on the account.

It takes its number at the merge, the same in both folders. `main` ends at 0018. The
branch `plan-2.3-sending-console` holds provisional numbers from 0019 on, so whoever
merges later renames.

### 9.3 Old servers

The first line is `-- oldest-server: NNNN` with the latest migration on `main` at the
merge. New tables and a column with a default don't disturb an older server: its
`INSERT INTO account` names its columns. It reads `settings` as JSON of any shape. The
six date formats are ones it can print, which is one more reason for only six.

But an older server **ignores** the new settings, and creates envelopes without the
account's custom fields. That is today's behaviour, so nothing breaks before the first
change. An older `signxline seed` that renames an account can also write old settings
back. The changelog therefore says: replace all servers and workers first, then change
settings. After going back to an old version the settings have no effect, but they are
kept.

## 10. Tests

Each test that touches the store runs on SQLite and on PostgreSQL. None measures time;
expiry and reminders use the injected clock.

| Test | What it proves |
|---|---|
| `storetest/account_settings.rs` | Merge under the lock; two writers of different properties both persist; a rename keeps the settings; `account_change` refuses changes; field IDs aren't used again |
| `account_settings.rs::defaults_are_todays` | With `{}`, GET shows §3.2 and §3.3 and the older tests pass unchanged |
| `…::every_property_has_a_class` | Walks all properties of the contract: each is enforced, fixed or refused, and a refused one stores nothing |
| `…::an_echo_changes_nothing` | PUT of a whole GET is 200 without a record, also with an operator's `dd/MM/yyyy` |
| `…::fixed_settings_refuse_another_value` | The error names the property; valid ones in the same body aren't stored |
| `…::wrong_types_and_ranges` | Text booleans, numbers, bounds, paths in errors |
| `…::only_admins_write` | 403 before the body is read; members read `read_only` metadata; another account's member gets nothing |
| `…::account_with_settings` | `include_account_settings` in any form |
| `…::changes_are_recorded` | One row with old and new values; none after a refusal |
| `notification_policy.rs` | Account expiry, warning and reminders on new envelopes; the envelope's own values win; drafts follow; sent envelopes keep theirs; an unset account follows the operator |
| `signxline-signing/tests/finish.rs` | Page and PDF show the new date format, also on an envelope that was out before |
| `drafts.rs`, `envelopes.rs` | Stamping follows the default; an explicit `false` wins |
| `recipients.rs` | Access code format on create, add and change; `[omitted]` passes; no code in an error or a log |
| `bulk_send.rs` | Off: test and send refused, accepted copies still go out |
| `views.rs` | Embedded off: adding and sending refused, a view of a sent envelope still works |
| `tabs.rs`, `prepare.rs` | Each of the six switches on every path that adds; an echo passes; a PDF form field of a type that is off fails the document |
| `account_custom_fields.rs` | Limits, IDs, kinds, lists, deletion; copies in drafts and sent envelopes; matching by ID and by name; required at each kind of send; own numbers start at 1; `apply_to_templates` |
| `signxline-core` unit tests for passwords | The four types, each rule, characters outside ASCII |
| `apps/signxline/tests/{cli,seed}.rs` | Both places enforce; the strictest account wins; a failed seed writes nothing; a repeated seed with an old short password passes; that user can still sign in |
| `names.rs`, `http.rs` | Names in any case; routes match the contract |

### Client scenarios

We searched the four pinned example repositories (`tests/conformance/pins.toml`). None
calls a settings, tab settings, password rules or account custom fields operation. So
no scenario belongs to this plan alone. These must stay green:

- 12, envelope custom field data: with and without account custom fields.
- 10, set tab values: all types on by default.
- 1, 2 and 11, embedded signing, signing by email and access codes: the defaults.
- The launchers read `status21CFRPart11` from `Accounts_GetAccount`. We still leave
  it out, and they then offer the ordinary examples. No permitted source lists its
  values.

To test the SDKs against the new operations, the harness of Plan 1.8 gets one small
check per language: read the settings, send them back, change `signDateFormat`, read it
again. This is our code against the MIT SDK, and the report calls it ours, not a
DocuSign example.

## 11. Proposed decisions

These go into `docs/compat/decisions.md`. Each has the basis "signxline's own choice"
except where it names a source. D-0357 to D-0359 stay free.

- **D-0350 Classes of settings.** Enforced, fixed or not offered (§3.1). An equal value
  is always accepted. Everything that would have no effect is refused by name. Rationale:
  an admin relies on what the server confirms. This is stricter than D-0005, which
  still covers names that the contract doesn't have.
- **D-0351 Enforced settings.** The list, defaults and moments of §3.2. Expiry follows
  the spec file's text for `expirations.expireEnabled`; this extends D-0252 with
  defaults per account. Six date formats. A feature that is off answers
  `ACCOUNT_LACKS_PERMISSIONS`, from the page on common errors. What is out keeps
  working, because signers must not be stranded.
- **D-0352 Password rules.** Types, bounds and defaults from the spec file and the
  update page. Checked when a password is set, against every account of the user. No
  expiry without a way to change a password; no lockout, for the reason in D-0128.
- **D-0353 Account custom fields.** Copied into each new envelope; matched by ID, then
  by name; IDs from 1,000,000,000; 100 per account. The spec file gives the lengths and
  says that required fields must be filled before the send. We enforce that for
  account fields only. This extends D-0135.
- **D-0354 Tab settings.** Six switches that stop adding, also through
  `transformPdfFields`. Fields that exist stay usable. This extends D-0145 and D-0147.
- **D-0355 Changing settings.** Admins write and members read. Partial updates, a lock
  on the account, the last writer wins per property, one record per change in
  `account_change`. The page on password rules asks for an admin; the settings page
  documents partial updates.
- **D-0356 Audit events.** Complete since Plan 1.3 (§7). `locale` is ignored.

Correct the matrix rows for form data (`allowDataDownload` is now shown), custom fields
and tabs, and add rows for the ten operations.

## 12. Overlap with parallel work

- **Plan 2.3, console** (branch, not merged). It changes `envelopes.rs`, `notices.rs`,
  `tabs.rs`, `write.rs` and `recipients.rs`. Its `console/edit.rs` and
  `console/read.rs` use `api.default_expiry_days` directly, and `console/mod.rs` hashes
  access codes. Whoever merges second makes these use the account's defaults, the code
  format and the switches. Its new drafts need the custom field copies. Put each check
  in one function, so that this is a change of calls. Its change to `IntegrationKey`
  doesn't meet ours. Its design leaves an idle limit for the console to this plan; we
  don't add one (§13).
- **PR #104** changes `envelopes.rs`, `tabs.rs`, `write.rs`, `prepare.rs`,
  `recipients.rs` and `complete.rs`. We expect it to merge first, and rebase. Our
  changes there are small: one more input to `plan`, `map_fields` and the send checks.
- **Plan 3.2** brings users who set passwords, and permission profiles. It has to call
  the password function, and replaces our single `admin_only` check.
- **Plan 2.1** implements `apply_to_templates` and the copies for envelopes made from
  templates.

## 13. Choices for the maintainer

None blocks the work. We go on as written unless told otherwise.

1. Settings without effect are refused, not stored. A client that sends its full
   DocuSign settings object gets an error that names the first one.
2. The operator can no longer set a password under six characters.
3. No password expiry and no lockout (§4.2).
4. Every account custom field is copied into each new envelope, and a required one can
   stop sends of clients that don't know it.
5. Turning a feature off never stops envelopes that are out.
6. Only six of the 18 documented date formats, and no time zone through the API.
7. A PDF whose form has a field type that is off can't be converted, rather than
   losing the field.
8. `account_change` has no reader in the API or the command line yet.
9. No idle limit for sign-ins or the console. The eight hours stay.

## 14. Order of work

1. Contract, routes and the classes with GET, before anything is enforced.
2. Migration, store methods and store tests; `account_change`.
3. PUT of the settings: merge, checks, lock, record; `include_account_settings`.
4. Notification defaults.
5. Date format, stamping default, access code format.
6. Bulk sending and embedded signing switches.
7. Tab settings, with the PDF conversion.
8. Password rules in the core, the command line and the seed.
9. Account custom fields: operations, copies, required fields.
10. SDK checks, decisions, matrix, changelog and README.

Until the last task no enforced property may be shown as `editable` before its effect
exists: tasks 4 to 8 each move their properties from fixed to enforced.
