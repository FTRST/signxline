# signxline — Plan 2.5 Design for workflow features

Proposed 2026-12-26 for [issue
#15](https://github.com/occupysaas/signxline/issues/15). The work lands in one pull
request. [Brief](../../paths/plan-2.5-workflow-features.md),
[roadmap](2026-11-06-signxline-roadmap-design.md) §7.2,
[breakdown](2026-11-06-signxline-breakdown-estimates.md) §3.

## 1. Purpose

A sender can schedule a send, remind recipients, set an expiry, hold a routing order,
choose its signer from earlier answers, arrange a hosted signature, limit which
documents each recipient sees and send separate copies from a list. Each copy follows
the ordinary signing and sealing process.

This builds on sub-project 1 alone. Use the existing server, queue, stores and
libraries. Defer the console, templates, shared access, new permission profiles,
branding, signing groups, SMS, notaries, account settings UI and legacy bulk import.

## 2. Contract and evidence

The operation inventory uses the published MIT eSignature
`esignature.rest.swagger-v2.1.json` at `858a3ae59b0edbc8beea4fa3a6d7fe803833dd68`.
The local cached copy matches the digest in [api/README](../../../api/README.md).
Operation names refer to its operationId and description. Dotted names refer to
definition properties. Where the text says “we”, or specifies a rule without
attributing it to a field or operation, it proposes signxline behaviour under §10.
Sections 4–8 also use the public pages reviewed on 2026-12-26 under
https://developers.docusign.com/docs/esign-rest-api/. Section 11 records client
inputs separately. No live service was observed.

`api/operations.yaml` selects operations. Generated `api/esignature.yaml` includes
reachable definitions even for unused fields and drops descriptions. In
`crates/signxline-api/src` (API below), generated `contract_names.rs` and
`names.rs::canonical` recognise names in any case. Support depends on
`fields.rs::{check_fields_of,check_update_fields_of,check_recipients_fields_of}`,
models and handlers. See [matrix](../../compat/matrix.md) and
[decisions](../../compat/decisions.md) D-0005 and D-0180.

Use `Envelopes_PostEnvelopes`, `Envelopes_GetEnvelope` and `Envelopes_PutEnvelope`
for creation, inspection and update below. Braces expand each verb into a separate
exact operationId. “Absent” means outside the selected operations. “Refused” means a
request for the feature gets `NOT_IMPLEMENTED_IN_THIS_RELEASE`.

| Feature | Operations and wire fields to implement | Today |
|---|---|---|
| Reminders and expiry | `Notification_{Get,Put}EnvelopesEnvelopeIdNotification`, `notification.useAccountDefaults`, `reminders.reminderEnabled`, `reminderDelay`, `reminderFrequency`, `expirations.expireEnabled`, `expireAfter`, `expireWarn` | The operations are absent. The server ignores `notification`. `eventNotification` is Connect. |
| Shared workflow | `EnvelopeWorkflowDefinitionV2_{Get,Put,Delete}EnvelopeWorkflowDefinition`, `EnvelopeWorkflowStep_{Post,Get,Put,Delete}EnvelopeWorkflowStepDefinition`, `workflow.workflowSteps`, `currentWorkflowStepId`, `resumeDate`, `workflowStep.workflowStepId`, `status`, `triggeredDate`, `completedDate` | The operations are absent. The server refuses `workflow`. |
| Scheduled send | `EnvelopeWorkflowScheduledSending_{Get,Put,Delete}EnvelopeScheduledSendingDefinition`, `workflow.scheduledSending`, `scheduledSending.rules`, `status`, `resumeDate`, `envelopeDelayRule.delay` or `resumeDate` | The operations are absent. The server refuses workflow. |
| Delayed routing | `EnvelopeWorkflowDelayedRouting_{Get,Put,Delete}EnvelopeDelayedRoutingDefinition`, `workflowStep.delayedRouting`, `delayedRouting.rules`, `status`, `resumeDate`, same rule | The operations are absent. The server refuses workflow. |
| Conditional recipients | Shared workflow operations, `workflowStep.recipientRouting`, `recipientRouting.rules`, `recipientRules.conditionalRecipients`, `conditionalRecipientRule.recipientId`, `order`, `recipientGroup`, `conditions`, `conditionalRecipientRuleCondition.filters`, `recipientLabel`, `order` | The server refuses workflow. |
| Pause and resume | Shared operations and `Envelopes_PutEnvelope`, `workflow.workflowStatus`, `workflowStep.action`, `triggerOnItem`, `itemId` | Envelope operations refuse workflow. |
| In person | `Recipients_{Get,Post,Put,Delete}Recipients`, `Recipients_DeleteRecipient`, `recipients.inPersonSigners`, `inPersonSigner.inPersonSigningType`, `hostEmail`, `hostName`, `signerEmail`, `signerName`, `recipientId`, `routingOrder`, `tabs` | The recipient operations refuse the list even when null. `Views_PostEnvelopeRecipientView` exists for embedded recipients. |
| Visibility | `Recipients_{Get,Put}RecipientDocumentVisibility`, `Recipients_PutRecipientsDocumentVisibility`, `enforceSignerVisibility`, `excludedDocuments`, `documentVisibilityList.documentVisibility`, `documentVisibility.documentId`, `recipientId`, `visible` | The operations are absent. The server refuses active options. |
| Bulk lists | `BulkSendV2CRUD_GetBulkSendLists`, `BulkSendV2CRUD_{Post,Get,Put,Delete}BulkSendList`, `bulkSendingList.name`, `listId`, `bulkCopies`, `bulkSendingCopy.customFields`, `bulkSendingCopy.recipients`, `emailSubject`, `emailBlurb`, `bulkSendingCopyRecipient.roleName`, `bulkSendingCopyRecipient.recipientId`, `name`, `email`, `tabs` | The server refuses true `signer.isBulkRecipient` and ignores `bulkSendV2Recipient`. |
| Bulk execution | `BulkSendV2Test_PostBulkSendTestRequest`, `BulkSendV2Send_PostBulkSendRequest`, `BulkSendV2Batch_GetBulkSendBatchStatus`, `BulkSendV2Envelopes_GetBulkSendBatchEnvelopes`, `bulkSendRequest.envelopeOrTemplateId`, `batchName`, `bulkSendResponse.batchId` | The operations are absent. |

Add reference links and operations to the manifest and regenerate both outputs.
Register each JSON body in the API `names.rs` RequestBody tests. Keep wire booleans
and counts as strings where specified. Read numeric `itemId` too, as shown by
`Envelopes_PutEnvelope`. Ignore generated IDs,
timestamps and other read-only fields: clients send back what they read. Of the
progress fields accept pending steps, created recipients, the initial pause and an
explicit resume, and reject any other value. Return the resource named by each GET or PUT, 201 for step POST and 200
without a body for workflow DELETEs per their response schemas.

Use API `error.rs::ApiError::status` and fixed messages. Below “invalid” means 400
`INVALID_REQUEST_PARAMETER`, “wrong state” 400 `ENVELOPE_INVALID_STATUS`, “workflow
refusal” 400 `WORKFLOW_UPDATE_NOT_ALLOWED`, and “unsupported” 400
`NOT_IMPLEMENTED_IN_THIS_RELEASE` naming the field or operation. Malformed bodies
give `INVALID_REQUEST_BODY`. Refuse unsupported active options before any write,
including nested ones. Keep unrelated unknown fields under D-0005. Recognise the
deferred bulk actions, batch rename/list and notification defaults operations solely
to return unsupported. Leave unrelated absent routes outside the contract. Template
fields give unsupported. A GUID alone cannot identify a template, so use the missing
envelope error. Never silently drop authentication, timing or visibility.

## 3. One transition and one clock policy (D-0250, D-0251)

Paths below abbreviate `crates/signxline-<name>/src`. In core `envelope.rs::apply`,
extend the state with optional workflow data. `send` currently calls `route`
immediately. `lowest_pending_order` ignores copies and `route` activates every
created recipient up to that order. Split finding an order from releasing it. Before
each release, visit every uncompleted gate through that order, including the first.
Keep the whole blocked order created. Release intervening copies only below the gate.
Factor this check into every call to route, including corrections. Never use a
fictitious current order to indicate a hold. Require a gate to target an actual
acting order. Parallel actors all finish before the next order. Keep
`settle_delivered`, `all_acted` and `finalize` counting every acting slot, including
an unresolved one but excluding a skipped one. Never schedule completion with a
closed gate. Trailing copies still complete in `complete`. Match both stores’
`completion.rs::completion_candidates` to `all_acted`, including skips.

API `write.rs::{write_envelope_with,attempt,write_once}` must load rules, selected
identities, deadlines and grants with the same fresh state. Use store `sqlite/mod.rs`
and `postgres/mod.rs::update_envelope_if_version` for one winning version. Persist
ancillary rows, audit, mail, Connect and jobs in that transaction. Repeat the
decision on conflict with a fresh clock. Use the same logic for API
`envelopes.rs::commit_new`. Never publish effects from the rolled back trial. A retry
after uncertain commit reads durable progress first. Never retry a whole external
create on a guessed failure.

Follow API `envelopes.rs::send_once` for draft preparation outside the transaction.
Use API `prepare.rs::{compute,check_complete}` and
`complete.rs::{trial,run_trial,save_budget}` before accepting a send, including an
armed schedule, each child and relevant corrections. Trial currently projects
completion, builds files and reserves space from the largest file. Extend its inputs
to the real host facts and every possible selected identity. Keep the smallest
remaining budget. Preserve the existing charge for signed values. Bind replay to the
same version and plan. `write_once` currently tests `target.is_caller()`. Make trial
an explicit requirement of the operation so worker sends cannot bypass it. Extend
`write.rs::Change::authorized` to replay signer decisions with final answers and
allow only the exact due transition for a worker. Keep expensive work outside locks.
Recheck version, deadlines and authority at commit. After the last action use API
`jobs.rs::schedule_completion` and `complete.rs::{complete,rescue}`. No subsequent
timer can void a sealing envelope.

### Durable work

Both migrations use the same logical schema, with numbers assigned at merge. Use TEXT
for IDs like envelope.id, checked text states and versioned JSON documents in TEXT.
Use INTEGER for local recipient and document numbers, 64-bit INTEGER on SQLite and
BIGINT on PostgreSQL for counters and UTC Unix milliseconds like the job queue. Use
native booleans on PostgreSQL and checked integers on SQLite. Scope all lookups by
account. Envelope children reference the envelope with cascading delete. Key
recipient children by GUID. Remove them explicitly on replacement. An absent policy
row at version zero means legacy behaviour. Missing or malformed required rows on an
enabled envelope fail closed. Add an envelope policy version column defaulting to
zero to distinguish these cases.

- `workflow` keyed by envelope_id holds generation, definition, phase,
  current_step_id, manual_hold, schedule_ready, armed_at, send_due, released_at,
  expires_at, notification, failure_code, visibility_enabled. `workflow_step` keyed
  by envelope_id and step_id holds unique routing_order per envelope, rule, status,
  triggered_at, resume_at, completed_at, selected_rule_order and selected_label.
- `workflow_due` keyed by envelope_id, kind and subject (step ID, recipient GUID or
  envelope sentinel) holds generation, occurrence, due_at and retry_at. Index next
  eligible time and envelope ID. Keep progress in the owning rows. Insert a queue job
  with these identifiers and run_at in the same transaction. Include generation and
  occurrence in dedupe_key. Replace changed timers atomically. Preserve unrelated
  timers and never reuse a cancelled generation. A superseded job succeeds without
  work.
- Store
  `{sqlite,postgres}/mod.rs::{enqueue_job,claim_jobs_shared,complete_job,fail_job}`
  already provides a leased queue. Its active dedupe key stops protecting work after
  settlement. Compare the due row under lock and consume or advance it with the
  effect. Handle an early claim by leaving the row due at its original instant. Never
  depend on re-enqueueing the same running key.
- Register handlers in `apps/signxline/src/worker.rs::handlers`. Use
  `schedule_periodic` and `enqueue_periodic` for minute reconciliation plus one scan
  at startup. Page through overdue rows and pending bulk copies fairly. Recreate
  missing jobs, including exhausted transient attempts, with persisted backoff and
  alerts. Record permanent data failures once, hold access closed and expose the
  failure to the sender. Keep `schedule_cleanup` and `schedule_sweep` separate.
  Extend API `jobs.rs::{purge,sweep}` and both stores' `purge_draft` for dependent
  data. Jobs for purged IDs do nothing. Keep append-only audit.
- Use API `envelopes.rs::now_millis` with an injected UTC clock. Compare now >= due
  under lock. Durations are elapsed seconds. Persist absolute deadlines once. A
  backward jump delays future work and never reverses a transition. A forward jump
  drains overdue work, expiry first, without a burst of missed mail. Check expiry
  also on reads granting access, mail dispatch and writes, even with workers down.
  Commit a due void separately before returning a refusal. Clock skew between nodes
  can advance a real send early. Require synchronised hosts and alert on drift.
- Use `-- oldest-server: this` in both migrations. Stop **all** HTTP servers,
  schedulers and workers before migrating. Store `migrate.rs::{oldest_server,check}`
  supports the startup floor. CONTRIBUTING explains why readiness cannot stop a
  running worker. An old binary can expose documents and release gates. Mixed
  versions are unsafe even with additive tables. Refuse the rollout until drained.
  Restore the pre-upgrade backup for rollback before accepting traffic. After that,
  fix forward. Two current servers may race safely under the checks above. This
  applies to every feature.

### Effects and corrections

Audit configuration changes, arm, cancel, trigger, release, selection, handoff,
notification disposition, expiry and child creation with actor, time, stable IDs and
reason codes. Exclude filter values, credentials, raw lists and alternative addresses
from details. Use API `write.rs::append_audit`, core
`connect.rs::{events,net_events,between}` and API `connect.rs::enqueue`. Keep
recipient events before envelope events. Only actual status transitions emit existing
events. Emit no extra Connect event for editing, waiting, choosing, reminding,
hosting or batch progress. Keep normal certificate facts for actual participants and
the completion audit hash (matrix D-0161–D-0168). Failed, declined and voided
envelopes get no certificate. Strip workflow and schedule states from all Connect
payloads, including nested summaries and retries.

Draft edits through API `recipients.rs::{add,update,remove}` and document or tab
changes must validate references against the resulting whole draft. Reject dangling
IDs. Cancel a schedule before editing content. For recipient PUT preserve per-item
errors for independent failures. Validate the successful subset together. Roll back
the whole change with `RECIPIENT_UPDATE_FAILED` if its combined references would
break a rule. Except for §4 and §5 timing changes, after dispatch freeze workflow
structure, role membership, orders, visibility and referenced tabs. Reject changes to
delivered actors and bound conditional slots. Allow contact corrections to ordinary
unopened recipients after another trial. Rotate link and authentication versions,
invalidate sessions, views, downloads and queued mail, then invite only if active.
Keep existing correction rules on plain envelopes. Resend never advances a gate,
resets expiry or repeats a completed recipient. For resend alone with no eligible
recipient return wrong state.

Void, decline and deletion invalidate all pending work and grants together. Use core
`envelope.rs::{void_in_place,declined,move_to}`. Binning an open envelope voids it. A
binned draft schedules purge. Restore never rearms. Only an active actor may decline.
Preserve `ENVELOPE_CANNOT_VOID_INVALID_STATE` once everyone has acted. Return
`RECIPIENT_NOT_IN_SEQUENCE` for a waiting embedded recipient. Check during API
`views.rs::{find,now}` and again on redemption and each signing request. Issue no
token for a future identity.

## 4. Notifications (D-0252)

`notification.useAccountDefaults` defaults false and true overrides both objects.
`expirations.expireEnabled` false or absent uses account expiry.
`envelopeDefinition.expireEnabled` is unused. Ignore legacy top-level fields under
D-0005. The public Envelopes references `getnotificationsettings`,
`updatenotificationsettings` and `update` place expiry at a default of 120 days from
first send unless the account changes it or an enabled override applies. They allow a
short lag before voiding. They direct warnings to recipients and measure reminder
delay from receipt.

Use one installation setting for all accounts. It defaults to 120 days and can be
changed or disabled. Keep reminders off by default. Grandfather existing envelopes
without a deadline. Snapshot effective defaults on new send intent, even without a
notification object. Accept inline notification at create or draft update and
dedicated GET/PUT through the open phase. PUT replaces settings. GET returns
effective values and the defaults flag. Refuse smart reminders and maximum counts.

`reminders.reminderDelay` counts days from receipt and `reminderFrequency` counts
days between messages. Both default to zero. We use activation as receipt, one day as
86,400 seconds and zero frequency as one reminder. Zero delay uses the invitation as
the first occurrence. `reminderEnabled` defaults false. `expirations.expireAfter`
needs explicit enablement. `expireWarn` counts days before expiry and zero suppresses
warning. Require 1–3650 days for enabled expiry, 0–3650 for reminder intervals and
warning strictly below lifetime. Reject other values as invalid.

Interpret first send as actual dispatch, including a routing pause at its first
order. Store `notice_cursor(envelope_id, recipient_guid, activated_at, next_index,
warned_at, address_version)` keyed by the first two columns. Set reminder and warning
jobs only for active, unfinished email actors. A late activation inside the warning
period gets the warning with its invitation. At coincident times send one warning. On
policy change keep original anchors, skip past reminders, warn once if already inside
the window and expire immediately if due. Never extend an already expired send.
Address replacement restarts reminders for the new address only.

Add mail kinds through core `mail.rs::mails`, API `write.rs::queue_mails` and signing
`deliver.rs::{run,applies}`. Persist occurrence and generation with mail. Recheck
address, authority, status and deadline before SMTP. Use the ordinary invitation
challenge. Embedded recipients and copies get no reminders. Audit settlement via API
`mails.rs::record_mail`. SMTP can duplicate after uncertain delivery or race
cancellation. Links recheck access. Expiry uses system void with fixed reason
“Expired”, normal void notices and envelope-voided, never a synthetic completion.

## 5. Scheduling and routing

Use this table for create, get, list and update. The middle column is envelope
status. Step status and schedule status belong to their own resources.

| Phase | API status | What changes |
|---|---|---|
| Draft | `created` | Steps and schedules are pending. No clock runs. |
| Armed | `sent` | An initial pause or a started schedule blocks dispatch. Whole cancellation restores the draft. |
| Routing | `sent` | Dispatch starts expiry. At least one required actor has yet to open. |
| Waiting at an order | `sent` | A pause, delay or safety hold keeps the order unopened. |
| All required actors have opened | `delivered` | Remaining actions may still succeed or fail. |
| Sealing | `delivered` | All required actions succeeded. Only completion work remains. |
| Complete | `completed` | The sealed files are ready. |
| Declined | `declined` | A decline ends the whole route. |
| Voided | `voided` | Cancellation by void or expiry ends access. |

### 5.1 Scheduled sending (D-0253)

The pages `how-to/schedule-an-envelope` and
`esign101/concepts/recipients/scheduled-sending` establish the armed create response,
the 30-day horizon, countdown edits and the Connect omissions in §3. They also
describe scheduled bulk lists. Return unsupported for `scheduledSending.bulkListId`
in this plan.

Accept exactly one rule with either a positive delay or a resumeDate. Accept elapsed
[days.]hours:mm:ss with one or two hour digits. Use zoned ISO 8601 timestamps. For
schedules also interpret YYYY-MM-DD and MM/DD/YYYY as midnight UTC. Reject overflow,
ambiguous local times and malformed rules as invalid. Require a future schedule
within 30 days at write time. Apply the same duration ceiling to delays locally.
Return UTC deadlines and the applicable next resumeDate. Use stable IDs for
currentWorkflowStepId.

Record sent time and envelope-sent once at intent. Keep the prepared version in Sent
Items. Create no recipient grants, invitations or expiry until dispatch. Persist
manual_hold and schedule_ready separately. A due job consumes its timer and marks
readiness. Dispatch once both constraints clear, even if manual resume came first.
Mark the schedule completed at dispatch. Recheck generation, phase, time and sender
membership. Retry store failures. On permanent loss of authority restore the draft,
audit and notify the sender.

Return 404 RESOURCE_NOT_FOUND for absent workflow resources. Schedule PUT requires a
workflow. During countdown it replaces the timer without cancelling intent. Clear
readiness on replacement, even if only the manual hold remains. Accept a date one
minute ahead. Schedule DELETE works only in draft. During countdown it gives a
workflow refusal. Whole workflow DELETE cancels the countdown and removes the rules.
Whole replacement during countdown also resets intent per the definition operation.
Clear sent time and require a fresh send after either reset. Reset readiness, holds,
preparation and grants on cancellation. Recheck the schedule horizon at send. Use
workflow refusal instead of ENVELOPE_INVALID_STATUS for prohibited edits after
processing starts or ends, including schedule changes after dispatch.

### 5.2 Pause and delay (D-0254)

Accept workflow on a draft or at send. Allow at most one step per acting order. Its
action is pause_before and triggerOnItem is routing_order. Record triggeredDate on
entry and completedDate on release or skip. A pending step enters in_progress and
becomes paused if it waits. Mark it completed when settled. Report workflowStatus
paused during a hold and in_progress while routing. An initial paused workflow adds
the independent pre-dispatch hold described above.

Per `how-to/unpause-workflow`, accept envelope PUT with
`workflow.workflowStatus=in_progress` together with `resend_envelope=true`. Clear
only the current manual hold. Send a single invitation per newly active recipient.
Succeed even if another constraint still blocks dispatch. Allow resume alone. Refuse
resume outside a manual wait. A retry could reach another hold, so clients should
read the step first.

Per `esign101/concepts/recipients/delayed-routing`, start a relative delay when the
last actor at the preceding order finishes. Use dispatch for the first order.
Evaluate conditions first. Skip the delay only if no actor remains at that order.
Release immediately for a past absolute time. Expiry continues through every routing
hold. A decline cancels every remaining step.

A bare pause waits for resume. A delay substitutes a timer. Its status changes from
pending to started on entry and completed at release. Persist resumeDate on entry.
Permit definition PUT before processing and step PUT before its predecessor finishes
to add a future delay. Dedicated PUT can replace a running deadline. Measure a
replacement duration from edit time. Dedicated DELETE before entry leaves
pause_before in place. It becomes a manual pause unless it gates a condition. Refuse
deletion during countdown and edits to completed steps.

### 5.3 Conditional recipients (D-0255)

The page `how-to/use-conditional-recipients` makes pause_before the conditional gate
itself. It adds no manual wait. The ordinary placeholder has a name and dummy
address. Also allow an omitted address for this unresolved slot. Never contact it.
Preserve its numeric ID, GUID, order, tabs and visibility. Support one such email
signer per envelope without embedded identity, signing group or authentication
challenges.

Map each conditionalRecipientRule.recipientId to the slot. Require unique nonnegative
numeric rule orders including zero. Each recipientGroup has options with name, email,
roleName and unique recipientLabel. Reject duplicate identities within an order. Keep
alternatives private to sender reads. Bound the envelope to eight options and 32
conditions with up to eight filters each.

The guide requires all tests for a rule to succeed. Its conditions at orders 1 and 2
lead to different recipientLabels for opposite checkbox answers. Treat each distinct
target as an alternative. Require every condition for that target and every filter
within it. Require unique positive condition orders. Choose the smallest matching
rule order, then the earliest matching target by condition order. The guide does not
resolve competing matches.

Bind scope tabs to an earlier unconditional recipientId. Accept a client tabId and
tabLabel. Resolve an unknown client alias by unique label. Reject conflicting
resolutions, ambiguity, cycles and tabType mismatches. Persist the placed ID at
preparation. Compare checkbox equals against true or false, accepting strings and
booleans. A recorded unchecked box is false. Missing answers fail. Also support
selected for checkboxes, filled and exact equals for text and greaterThan,
greaterThanEquals, lessThan and lessThanEquals for checked decimal text.

Pass final answers from signing `finish.rs::{answers,decide}` into apply before
routing. Evaluate once at step entry. Persist the winning label and identity before
starting any delay. Key the choice by rule order and label. Recompute derived fields.
Release only after the delay. Retries reuse the decision.

On no match, audit and mail the sender once. Skip the slot and continue through
parallel peers and later orders. Exclude the slot from `complete.rs::queue`, grants
and mail. Skip its tabs in validation and its identity in certificate and Connect
facts. Never broaden visibility. If no signer would remain anywhere, hold instead and
tell the sender to void and recreate. Manual resume cannot resolve this hold. Trial
every selection and each completing skip separately before send. Reject an unsignable
outcome with PDF_VALIDATION_FAILED.

## 6. In-person signing (D-0256)

Default `inPersonSigningType` to inPersonSigner. The page
`how-to/send-envelope-to-in-person-signer` requires hostName, hostEmail and
signerName. It omits signerEmail and clientUserId. Allow an optional guest address,
including the host address. Limit each field to 100 characters. Validate supplied
addresses with INVALID_EMAIL_ADDRESS_FOR_RECIPIENT. Match both host fields exactly to
an active member profile using find_user_by_email and memberships_for_user. Give one
invalid response for all mismatches. Refuse notary, embedded clientUserId on this
type, and other authentication methods requiring separate integrations.

Use an acting signer row with the guest name. Represent absent email as empty text
(`recipient.email` is NOT NULL). Never address an empty value. Store
`hosted_signer(envelope_id, recipient_guid, host_user_id, host_name, host_email,
generation, handed_at, accepted_at)` keyed by envelope and GUID. Project as
inPersonSigners on read. Add role and host generation to signing sessions. Send
reminders, warnings and void or decline notices to the host. Queue the host
invitation for one minute after activation. This local grace period lets the next
request claim the view. A successful recipient view request atomically cancels the
pending invitation and revokes outstanding challenges. Already dispatched mail cannot
be recalled. Use a single-use mail challenge to that registered address and recheck
current membership and address. This proves mailbox access only. Give the host
session no document grant. Send completion links only to a guest with an address.
Without it the guest receives no mail.

For a recipient view trust the caller as for embedded signing. Match userName and
email to the exact host profile and the active slot. Honour recipientId if supplied.
Reject ambiguous matches. Issue a one-use URL opening the host session. Revalidate
the profile at redemption. Update signing `deliver.rs::applies` and API
`complete.rs::queue` to check the correct address for each kind. Both stores’
`signing.rs` must hash and compare that destination in the outbox, including
invitation history.

Extend signing `routes.rs::router`, `open.rs::open`, `session.rs::screen`,
`apps/signing-ui/src/api.ts` and `App.vue` screens. Host sees the guest identity,
confirms presence and hands over the device through a new session POST. Consume host
authority, rotate the secret and bind a guest session to this slot. Guest confirms
identity, passes any ordinary access code, accepts disclosure, continues, adopts and
signs or declines. Bind access code and disclosure to the guest generation. Only
guest Continue counts as delivered. Enforce every step server-side, including signing
`content.rs::go` and `finish.rs::decide`. A handoff replay cannot create a second
guest. End or Later clears browser state, revokes the session and shows a neutral
return screen. Disable on-device own-copy links. Lost or interrupted sessions require
a fresh host invitation or view. Resend revokes prior handoffs. Allow host or guest
correction before handoff only. Recheck host eligibility until finish. On loss block
access and require correction if still possible, else void.

Audit host confirmation and guest consent separately. Include host identity and
handoff time alongside guest signing facts in the certificate using API
`complete.rs::{prepare,certificate}`. Only the guest signs and counts for Connect.
Never assert independent identity verification.

## 7. Document visibility (D-0257)

Per `how-to/set-document-visibility`, `envelopeDefinition.enforceSignerVisibility`
and `signer.excludedDocuments` require feature enablement. Enable the capability for
all local accounts. Require the envelope flag to use restrictions. Both visibility
PUT descriptions prohibit hiding an assigned document. They say copies and certified
deliveries always see everything, while `excludedDocuments` allows explicit
exclusions for them at send. Honour those exclusions and refuse attempts to hide from
those roles via visibility PUT.

Compute after anchor expansion and tab placement. With enforcement off everyone sees
all. Otherwise signers, including guests, see documents with their own tabs and
documents with no recipient tabs. Copies and certified deliveries start with all. The
guide gives agents and editors the same default where supported. Subtract explicit
exclusions and false visible entries. True cannot override automatic denial. Reject
contradictory entries, hiding assigned tabs, unknown IDs, rights changes and empty
effective sets at send. Use `DOCUMENT_DOES_NOT_EXIST`, `UNKNOWN_ENVELOPE_RECIPIENT`
or invalid as applicable. PUT patches pairs atomically in draft only. GET returns
effective pairs. Recompute after draft changes and freeze at send intent. Store
`document_access(envelope_id, recipient_guid, document_id, explicit_visible,
excluded, allowed)` keyed by the first three columns with nullable override. Deny
missing pairs. Reject later edits that change the matrix. Compute permissions
synchronously.

Use one audience check before listing, loading bytes or computing counts. API
`guard.rs::Caller::from_request_parts` supplies membership and viewer. Preserve full
owner and account admin access within that viewer. A signing or download grant never
inherits it. `Writer::recipient` uses the sender as viewer. Check the grant first,
with its exact GUID, version and account, including read-only sessions. Unknown
envelope gives `ENVELOPE_DOES_NOT_EXIST`. Hidden and absent recipient resources both
give 404. Apply the same rule on retries and cached responses.

| Surface | Enforcement |
|---|---|
| REST and search | Restrict full reads to the authorised viewer. Apply scope before SQL filtering and pagination in API `list.rs::respond`. Cover includes, `documents.rs::{response_with_pages,add_certificate}`, tabs, form data, filenames, custom fields, page counts, base64 and `pages.rs::{get_page_image,get_page_images}`. Disable recipient-wide search. |
| Signing and embedded | Signing `content.rs::check_document` currently checks only membership in the envelope. Pass audience to `content`, `project`, `pages`, `image`, `text` and API `pages.rs::{page_image_of,document_text}`. Filter `session.rs::Visit::state` before `page_list_of`. Share visible hashes with `values.rs::fields_of` for save and finish. Filter before browser search, accessibility text or cache lookup. Guard signature images, values and finish against forged IDs. Mark responses private and no-store. |
| Completion | Keep full sealed originals, combined, combined with certificate, archive and certificate for the sender. For a recipient missing any document offer only individually sealed visible PDFs. Prevent `finish.rs::decide` issuing the own-copy cookie. Omit combined, archive, certificate and own-copy, including their names and links. Deny direct guesses. Never cut a sealed PDF. |
| Downloads and mail | Signing `download.rs::{visit,look,file}` and API `download.rs::{session_file,serve}` must recheck before resolving archive or combined. Today sealed combined includes the certificate. Restrict metadata as well. Use links only. Mail `message.rs::to_email` builds plain and HTML alternatives. Include no attachments or document names. Disable attachments for restricted audiences if later introduced. |
| Connect | For enforced envelopes emit minimal event metadata to both account and envelope receivers. Suppress summaries, tabs, documents and certificate at API `connect.rs::enqueue` before snapshot, in connect `deliver.rs` before fetching files and in `payload.rs::body` on retry. Persist restriction on deliveries and signal omissions. Suppress unresolved alternatives on unrestricted workflows too. |

Keep full evidence for verification in API `complete.rs::{files,verify}`. The sender
controls document contents and free text. Visibility cannot redact secrets repeated
in a visible PDF or subject. Do not merge values from hidden documents into visible
tabs. Reject cross-document dependencies where access differs.

## 8. Bulk send v2 (D-0258)

D-0258 replaces the snapshot below with a frozen source draft and stored copies.

`BulkSendV2CRUD_GetBulkSendLists` scopes lists to the current user. Use account plus
owner for all list and batch operations, even for admins. POST issues a UUID, PUT
replaces, DELETE returns remaining summaries. `bulkSendingCopyRecipient.roleName`
prohibits mixing role and ID mapping. Accept ordinary email signer and copy rows by
unique roleName or numeric recipientId, exactly once for every source recipient.
Require names and addresses on copies. Fold ASCII case for roles and reject
collisions. Accept draft placeholders lacking real names or addresses. Block ordinary
send for unresolved placeholders and linked bulk drafts. Permit subject and body
overrides and unique existing editable text `bulkSendingCopyTab.tabLabel` with
`initialValue`. Reject inherited credentials, embedded IDs, hosted signers,
conditional slots, scheduled lists, template roles, template merges or per-copy
webhooks. Reject these and legacy bulk flags as unsupported. Replace all draft
placeholders with validated identities. Never send the source.

The pages `how-to/bulk-send-envelopes`, `esign101/concepts/envelopes/bulk-send` and
the BulkSend reference establish the role-based draft flow in §11 and the copy
limits. Keep API `custom_fields.rs::add_custom_fields`. Validate mailingListId
against the chosen list when present. Apply each copy’s customFields by existing
envelope field name and value. Reject unknown names, duplicate overrides and changes
to mailingListId. Cap lists at 1,000 copies and account queues at 2,000 copies. Count
copies independently of recipient count. Bound list JSON to 4 MiB within existing
request limits. Reject oversize bytes with 413 `REQUEST_TOO_LARGE`. Use 400
`BULK_SEND_MAX_COPIES_EXCEEDED`, `BULK_SEND_RECIPIENT_IDS_MUST_BE_UNIQUE` and
`BULK_SEND_EMAIL_ADDRESS_NOT_VALID` from the list creation error table. Use send
operation errors `BULK_SEND_ENVELOPE_NOT_FOUND`, `BULK_SEND_LIST_NOT_FOUND` for
absent or inaccessible IDs, `BULK_SEND_ENVELOPE_NOT_IN_SENDABLE_STATE` for
non-drafts, `BULK_SEND_ENVELOPE_LIST_CONTAINS_NO_COPIES`,
`BULK_SEND_RECIPIENT_ID_DOES_NOT_EXIST_IN_ENVELOPE`,
`BULK_SEND_TAB_LABEL_DOES_NOT_EXIST_IN_ENVELOPE` and
`BULK_SEND_ACCOUNT_HAS_TOO_MANY_QUEUED_ENVELOPES`. Add codes to API `error.rs`. Other
inconsistent inputs are invalid.

- `bulk_list(id, account_id, owner_id, revision, name, copies)` stores bounded
  private inputs. `bulk_batch(id, account_id, owner_id, list_id, list_revision,
  source_id, source_version, name, submitted_at, snapshot)` freezes the list, draft
  definition and independent document blob references. Before admission copy source
  bytes once with store `blobs.rs::{get,put}`. Register the encrypted copies via both
  stores’ `insert_blob_meta` with `bulk_document(batch_id, document_id, blob_id)`.
  Never share ownership with a purgeable source. On confirmed rollback discard staged
  blobs. Let sweep recover orphans. Give each child independent storage too.
  `bulk_copy(batch_id, ordinal, child_id, state, error_code, retry_at)` has a
  composite primary key and unique preallocated child ID. Index pending state and
  retry time. Protect snapshots like the originals.
- Test validates every mapping, limits, permissions and draft readiness without
  sending or reserving. Return `bulkSendTestResponse.canBeSent` with
  `validationErrors` and indexed `validationErrorDetails`. It cannot promise later
  PDF trial success. Send repeats validation, locks `bulk_quota(account_id, queued)`,
  checks revisions, reserves all children and enqueues work in one transaction. Pin
  independent blob references before allowing draft purge. Return batchId, batchSize,
  queueLimit and totalQueued. `BulkSendV2Send_PostBulkSendRequest` describes
  asynchronous whole-batch admission. Repeating POST requests a new batch.
- Process one ordinal per job with bounded worker concurrency. Recheck owner rights.
  Clone fresh recipient GUIDs, tabs, document ownership, audit and links. Run normal
  preparation, trial and send. Commit the child and mark its row sent atomically. On
  permanent failure mark it failed with a safe code. Release quota exactly once.
  Retry transient failures against the same ID. Reconcile after restart. Keep
  successful siblings. Drop snapshot and release pins when all settle. List edits,
  deletion and source corrections cannot change admitted copies.
- Report `bulkSendBatchStatus.queued`, `sent`, `failed` and `bulkErrors` from copy
  rows. Sent means dispatched even after decline or void. Return accessible child
  envelopes paged by start_position and count in ordinal order. Reject other filters
  as unsupported. Missing batch gives 404 `RESOURCE_NOT_FOUND`. Audit list and batch
  mutations in a separate append-only `bulk_audit(account_id, owner_id, object_id,
  action, at)`. Each child alone owns its events, certificate, expiry and later
  edits.

## 9. Interactions and authority (D-0259)

A REST caller needs the signature scope and live membership via API
`guard.rs::from_request_parts`. Require sender or current account admin for envelope
management, sender alone for bulk submission. Allow no delegation from a recipient
token. Keep the guard’s OAuth 401 for missing or invalid tokens, 401
`USER_AUTHENTICATION_FAILED` for missing signature scope and 403
`USER_LACKS_PERMISSIONS` for an authenticated forbidden operation on a visible
resource. Recheck access on background dispatch. A disabled sender blocks new
release, never expiry.

| Pair | Result |
|---|---|
| Scheduled send × pause or delay | Dispatch requires readiness and initial resume when applicable. Order delays start only at entry. Drafts have no timers. |
| Schedule × edit or delete | Countdown PUT replaces its generation. Whole cancellation or replacement restores the draft during countdown. Dispatch wins against stale edits. Binning invalidates dispatch. |
| Expiry × pause, delay or no match | After dispatch the deadline survives holds and skips. At equality void wins over resume, reminder, correction and finish. |
| Reminders × resend or correction | Resend keeps cadence. A corrected address loses old grants. A blocked future order gets nothing. |
| Delay × conditional × parallel actors | The last parallel action selects once before timing. A miss bypasses delay only for an empty acting order. Invite only the winner at release. |
| Conditional × visibility or embedded | Access follows the slot even when delayed. A skip grants nothing. Only the chosen identity gets a link. Earlier embedded actors can supply answers. Embedded targets are unsupported. |
| Host × reminder or expiry | A view suppresses pending host invitation mail. Host reminders stop at guest finish. Expiry revokes both sessions. |
| Host × visibility or pause | A hold blocks host views. The host has no preview. Guest sees the slot's allowed set only after release and handoff. |
| Hidden document × completion | Even one hidden file excludes the global combined PDF and certificate. Other recipients with full access keep both. |
| Bulk × workflow | Each child inherits visibility and notification settings with fresh clocks. Pauses and delays are carried over. Refuse scheduling, conditional and hosted recipients in bulk. Each child can be corrected, resent, declined, deleted or voided separately. |
| Bulk × quota or retries | Reserve up to 2,000 queued copies per account. All copies count, including repeated addresses across copies. Worker replay cannot create a second child. Separate submissions can. |

## 10. Decisions to record

These are decision groups for [the decision log](../../compat/decisions.md). The
schema leaves each choice at least partly open. Costs describe what happens if the
choice is wrong.

| ID | Choice and reason | Cost |
|---|---|---|
| D-0250 | One versioned transition and a coordinated shutdown protect old readers. | The upgrade requires downtime. A missed worker could disclose files. |
| D-0251 | Absolute deadlines, transactional occurrences and periodic repair survive restarts. | Skew can send early. SMTP can duplicate. |
| D-0252 | The references give 120 days. Allow operators to change or disable expiry for new envelopes. Existing envelopes get no deadline. Zero semantics, maxima and the void reason in §4 are local choices. | Different account defaults or calendar days change notice and expiry dates. |
| D-0253 | The guide requires sent and permits countdown PUT. Use WORKFLOW_UPDATE_NOT_ALLOWED for prohibited workflow changes. Midnight UTC for date-only inputs is local. | Connect consumers may treat sent as proof of invitation. |
| D-0254 | The guides allow combined resume and live retiming. We restart relative timers on edit and limit each order to one gate. | Some clients need to recreate workflows. |
| D-0255 | Delayed routing implies skipping misses. Audit skips and mail the sender. Omit placeholders from certificates. Hold if nobody would sign. Group by target and choose the lowest matching order where the guide is silent. | An envelope can complete without that signature. Another interpretation could select a different signer. |
| D-0256 | The guide uses the exact host profile. Guest email is optional. Suppress pending invitations on view creation. Trust embedded callers. Mail routing and shared addresses are local choices. | A host can impersonate a guest. Stronger assurance requires another flow. |
| D-0257 | The guide covers exclusions and assigned tabs. We freeze permissions and withhold combined files and certificates where it is silent. | Restricted recipients lose convenience and independent certificate access. |
| D-0258 | Allow 1,000 copies per list and 2,000 queued per account. Match by role or ID. Role case folding and independent snapshots are local choices. | Case collisions fail. Snapshots consume storage. |
| D-0259 | Restrict authority, combinations and events to enforceable cases. Fail explicitly. | Clients may receive less webhook detail. |

## 11. Acceptance

### Client scenarios

These are static readings of DocuSign’s MIT clients. Each column below inherits its
repository, commit, directory and suffix from this table. The local complete cache
supplied files whose Git blob IDs matched the sparse checkouts, including each
LICENSE.

| Column | Repository and commit | Directory | Suffix |
|---|---|---|---|
| N | code-examples-node `079c5eb22f931932bc4480d14843071d3a3f2d01` | `lib/eSignature/examples/` | .js |
| P | code-examples-python `1795aa630c9159c6138f67cdf9a4405a5547aea1` | `app/eSignature/examples/` | .py |
| J | code-examples-java `e9aa39ed167cc743486cf0138a1270b884a0cbc5` | `src/main/java/com/docusign/controller/eSignature/services/` | Service.java |
| C | code-examples-csharp `523695c846123b74ba4deefbef1715c5022414ff` | `launcher-csharp/eSignature/Examples/` | .cs |

| Scenario | N | P | J | C |
|---|---|---|---|---|
| eg031 | bulkSendEnvelope | eg031_bulk_send | BulkSendEnvelopes | SendBulkEnvelopes |
| eg032 | pauseSignatureWorkflow | eg032_pause_signature_workflow | PauseSignatureWorkflow | PauseSignatureWorkflow |
| eg033 | unpauseSignatureWorkflow | eg033_unpause_signature_workflow | UnpauseSignatureWorkflow | UnpauseSignatureWorkflow |
| eg034 | useConditionalRecipients | eg034_use_conditional_recipients | UseConditionalRecipients | ConditionalRecipientsWorkflow |
| eg035 | scheduledSending | eg035_scheduled_sending | ScheduledSendling | ScheduledSending |
| eg036 | delayedRouting | eg036_delayed_routing | DelayedRouting | DelayedRouting |
| eg039 | signingInPerson | eg039_in_person_signer | InPersonSigning | InPersonSigning |
| eg040 | setDocumentVisibility | eg040_document_visibility | SetDocumentVisibility | SetDocumentVisibility |

For J the sibling `examples/` directory supplies controllers named
`EGnnnController<stem>.java` with ScheduledSending for 035. For N the 035 date input
comes from `views/pages/examples/eg035ScheduledSending.ejs`. No source client in
these four trees sets both reminders and expiration. Test §4 directly and report the
missing scenario separately.

Every create below posts to the account’s envelopes collection. Clients read an
envelope summary or extract envelopeId from it. They also inspect optional
X-RateLimit-Remaining and X-RateLimit-Reset headers for diagnostics. Accept case
variants of status and deliveryMethod, numeric or string IDs, orders and coordinates,
and native or string booleans. Each create supplies emailSubject, status (sent unless
noted), documents with documentBase64, documentId, name and fileExtension, and
recipients. Ordinary signers and carbonCopies supply name, email, recipientId and
routingOrder. Positioned tabs use documentId, pageNumber, xPosition and yPosition.
Anchors use anchorString, anchorUnits, anchorXOffset and anchorYOffset in pixels. Use
conversion for TXT, HTML and DOCX. Run these clients unchanged against signxline with
valid inputs. These are acceptance targets. No client was executed for this design.

**eg031.** POST a named bulk list with two bulkCopies. Each supplies recipients by
roleName, name and email for signer and CC without recipientId. Accept empty tabs and
customFields arrays. Read listId. Create a created PDF draft with envelopeIdStamping
true, signer then CC at orders 1 and 2, roleName, created status, email
deliveryMethod and recipientType. The signer has an anchored signHereTabs entry. N
and P use document 2. J and C use 1. P supplies a tabLabel and reverses recipient
IDs. Use the enclosing collection for recipient type even when P labels the CC as
signer. N uses CC against draft cc. POST the draft’s custom_fields with
textCustomFields containing name mailingListId, value listId and false required and
show. Accept empty listCustomFields. Only success is needed. POST the list send
request with envelopeOrTemplateId set to envelopeId. Read batchId and GET batch
status. Return the whole batch object even immediately. J and C wait before reading.
Also exercise the guide’s nonempty per-copy customFields and ID mapping separately.

**eg032.** Create a TXT envelope with two sequential signers, each with a labelled
positioned signHereTabs entry. Save envelopeId for eg033. The workflow.workflowSteps
entry uses action pause_before, triggerOnItem routing_order and itemId 2. Verify the
pause after signer 1.

**eg033.** Once paused, PUT that envelope with the combined query and body in §5.2.
Return an update summary including envelopeId. Check the second invitation and verify
that replay cannot duplicate it.

**eg034.** Create the eg032 layout with Purchaser and Approver roleName values. The
second signature also carries recipientId. N omits the placeholder email. The
purchaser has a positioned checkboxTabs entry with name, selected false and tabLabel
ApproveWhenChecked. The pending step adds
recipientRouting.rules.conditionalRecipients for recipientId 2 at order 0 (C uses 2).
Its recipientGroup includes groupName, groupMessage and two recipients with §5.3
option fields. C repeats roleName, so identify options by recipientLabel. The two
conditions carry order, recipientLabel and filters on recipientId 1 with scope tabs,
tabType checkbox, tabId ApprovalTab and the checkbox label. The equals values are
false then true. Verify both branches.

**eg035.** Create a PDF with one anchored signer and workflow.scheduledSending.rules
containing resumeDate. N passes a date from the form. P and J send UTC midnight with
and without milliseconds respectively. C sends MM/DD/YYYY. Verify sent before
dispatch.

**eg036.** Create a PDF with two sequential signers. The eg032 gate adds
delayedRouting.rules with delay. J supplies pending status. N and P prefix hours with
zero days and position the second signature. J appends minutes and seconds to hours.
C formats a TimeSpan. All anchor the first signature. J and C anchor the second with
a different offset. Check the countdown from the first finish.

**eg039.** Create a PDF with one anchored inPersonSigners entry at recipientId and
routingOrder 1 using the three identity fields in §6. Use envelopeId to POST
views/recipient with host userName and email, returnUrl and authenticationMethod
none. P includes recipientId. Accept pingUrl and pingFrequency 600 from N, J and
optionally C under existing view semantics. Read url and verify host handoff.

**eg040.** Create with enforceSignerVisibility true and HTML, DOCX and PDF numbered
1–3. Two anchored signers exclude [2,3] and [1] through excludedDocuments. N sends
numeric exclusions and routes sequentially before CC at order 3. The others route in
parallel before CC at order 2. P sets signer roleName. Verify the actual visible sets
after conversion.

Record commit, path and result per client. Carry these sources into the decision log.
Confirm any example-only behaviour in permitted public sources before implementing
it. Keep unconfirmed variants as proposed decisions and report blocked runs
explicitly. A fixture cannot prove a client passed.

### Integration checks

Run each behaviour on SQLite and PostgreSQL. Use injected clocks, captured mail,
controlled Connect receivers, barriers and explicit job claims. Assert rows, events,
bytes and bounds on work. Never judge elapsed runtime.

- Check generated names, casing, string fields, read-only writes, status codes and
  refusals. Upgrade populated stores. Reject old startup. Race two workers, crash
  before and after commit, lose a lease, exhaust retries, restart after deadlines and
  jump clocks both ways. Check purge and sweep.
- Exercise every §9 row. Include equal deadlines, defaults, zero intervals, schedule
  replacement, first and last orders, copies between orders, manual replay, parallel
  finishes and stale views. Verify event order, audit hash, trial rollback and sealed
  files. Force the last option to fail trial. Test ties, wrong tab types, no match
  and final-answer changes.
- Drive host and guest screens through reload, back, Later, revoke, access code,
  consent and decline. Try using each secret for the other role. Put unique markers
  in hidden filenames, bytes, text and tabs. Probe every §7 surface cold and cached,
  before and after sealing, across accounts and with forged IDs. Inspect actual mail
  parts and retried webhook bytes.
- Test empty, boundary and excessive lists, mismatched IDs, bad labels, simultaneous
  quota reservations, deleted source and list, one failed child, redelivery and
  stable counts. Verify unique child documents and links.

Test both forms of each ambiguous input. In particular, distinguish an unknown tab
alias with a unique label from conflicting IDs. Race host view creation against
invitation dispatch. Verify optional guest email, shared addresses, exact host
matching and both sides of the grace period. Check 1,000 two-recipient copies, a
second full batch and one more copy. Verify the bulk test response including
validationErrorDetails.

## 12. Order of work

Crate names here omit the signxline- prefix. Each task includes its own contract
changes, tests and matrix entries. Sizes are rough developer days. Review
sequentially in one PR.

| Task | Crates and applications | Days |
|---|---|---|
| 1. Verify sources and client fixtures, define errors and migration floor | apitool, API, store | 2–3 |
| 2. Enforce visibility across every output | API, store, signing, connect, apps/signing-ui | 4–6 |
| 3. Persist gates, integrate transitions, trial and queue repair | core, store, API, apps/signxline | 4–6 |
| 4. Notifications and expiry | core, API, store, mail, signing, apps/signxline | 3–4 |
| 5. Schedule, pause and delayed release | core, API, store, signing, apps/signxline | 3–5 |
| 6. Conditional selection and alternative trials | core, API, store, signing | 3–4 |
| 7. Hosted signing and evidence | core, API, store, signing, mail, certificate, apps/signing-ui | 4–5 |
| 8. Bulk lists, validation, snapshot and workers | API, core, store, apps/signxline | 5–7 |
| 9. Cross-feature races, client scenarios and release notes | all above | 2–3 |
