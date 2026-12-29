# signxline Plan 2.3 — Sending console

26 December 2026 · Issue #13 · Design for one pull request

## 1. Purpose

A sender can log in, upload a PDF, add people, place fields, send,
track signing and download the result without calling the API. Test the
whole journey by phone and keyboard. An application can open the same
work at a chosen step. Preserve drafts created elsewhere.

The brief is [Plan 2.3](../../paths/plan-2.3-sending-console.md).
See [roadmap §§2, 7.2, 7.4](2026-11-06-signxline-roadmap-design.md)
and [breakdown §3](2026-11-06-signxline-breakdown-estimates.md).
Use our own tasks, sketches, words, icons and test files. Only the public
contract and licensed example code inform compatibility. No service
observations, screenshots, borrowed strings or customer documents.

Record D-0230 through D-0239 in the compatibility log with the
implementation. Update the matrix for each public difference.

## 2. Delivery and identity

### D-0230. Two applications

Build apps/console with Vue 3, TypeScript, Vite, Vitest and Playwright.
Match the tools in apps/signing-ui/package.json. Use native controls,
Pointer Events, HTML overlays and server PNGs. No PDF interpreter in the page.

Extract only pure scale, image-width and rectangle helpers from
apps/signing-ui/src/fields/layout.ts into a local TypeScript package.
Share test vectors and the catalogue format. Bundle each app independently.
Keep cookies, routes, stores, copy and components separate. Re-run signer
layout and size checks when extracting. Avoid a shared runtime download.

Mirror crates/signxline-signing/src/assets.rs and its crate's build.rs.
Build with the locked npm tree before Cargo. Embed index and a manifest
of hashed assets with plain and gzip bytes in a console module.
Serve only manifest names under /console/assets/. Cache those immutably.
Serve the shell only on known page routes. No catch-all over REST or OAuth.
Release builds fail on missing or stale output. A development build
without the app returns 503 with build instructions. No Node at runtime.
Check direct and transitive licences, fonts, icons and build tools against
CLEAN_ROOM.md and CONTRIBUTING.md. Keep the Apache-2.0 distribution
permissive. Record versions, provenance and required notices. Use system fonts.

### D-0231. Sign in once

Paths below use O for crates/signxline-oauth/src, A for
crates/signxline-api/src and S for crates/signxline-signing/src.

O/session.rs sets an eight-hour login. A/guard.rs requires a bearer
with the signature scope and current membership for REST.

Serve the normal console on the configured OAuth origin. Add a first-party
destination to the pending login flow. Use the same pre-login binding,
password checks, rate limits and TOTP steps (O/login.rs, O/totp_step.rs).
Accept only a server-held destination key. After authentication recheck
active user and factors in the transaction issuing the grant.
No third-party client, consent record, authorization code or refresh family
is created here. Keep OAuth consent and code checks intact for integrations.
Plan 3.1 can supply the same verified local identity and login session
after OIDC mapping. No component knows how the person authenticated.

Bind issuance to the initiating browser and its pending request. Consume
that request once. Set a random 256-bit __Host-signxline_console cookie,
Secure, HttpOnly, SameSite=Lax, Path=/. Store its hash, login reference,
user and selected account. Inherit the login's exact expiry, eight hours
from login. Neither grant issuance nor account switch restarts the clock.
Deleting the login ends the grant. Require login again after expiry.
There is no separate idle limit. Plan 3.5 may add one.
Keep credentials and draft contents out of script storage.

Use the current default membership if valid, else the first by account ID.
Show the account name and ID above the list. No membership gives a signed-in
empty state with logout only. Switching requires a saved draft or explicit
abandonment of local changes. Rotate grant and CSRF secret, clear all views
and caches and reload the list. Bind every request to the displayed account.
An old tab must reload. Never retry it in the new account.

crates/signxline-store/src/model.rs defines Sender and Admin.
Use the same Viewer as A/guard.rs and the visibility rule in
docs/compat/matrix.md, REST row. Senders see their own envelopes.
Admins can work across that account. Show the owner and record the actual
actor. Recheck user, login, membership, role and resource on each request
and at commit. Put this check behind one policy interface for Plan 3.2.
Logout by protected POST ends the login and linked grants and clears cookies.
Keep GET /logout and /oauth/logout (O/routes.rs, O/logout.rs).
Accept forced logout by cross-site navigation for OAuth compatibility.
It costs a new login. Saved edits survive. Clear private views on session
loss and reopen saved work only after checking rights again.

## 3. Browser operations and drafts

### D-0232. Share the work in Rust

Add same-origin /console/api routes. Pass a checked actor and scope to services
extracted from A. Keep REST host checks and bearer extraction in place.
Never proxy a user-supplied path. Every route below is private and new.

| Browser request under the grant | Shared work or gap |
|---|---|
| GET session, POST account, POST logout | Identity, memberships, capabilities, CSRF and upload limits |
| GET envelopes, GET folders | A/list.rs and A/folders.rs, page and filter in SQL |
| POST envelopes | A/envelopes.rs draft creation with initial subject from file name |
| GET envelopes/{id} | New consistent editor snapshot, edit revision, rights, preparation and workflow summary |
| PATCH envelopes/{id} | New atomic batch of named edits by stable ID |
| POST uploads | Stage files through A/intake.rs |
| GET receipts/{requestId} | Find a committed result in this scope |
| POST envelopes/{id}/review | Compute effects for confirmation without committing them |
| GET envelopes/{id}/pages, GET envelopes/{id}/image | New metadata only and single width-specific PNG using A/pages.rs |
| POST envelopes/{id}/actions/{action} | Send, resend, void, correct, move or restore |
| GET envelopes/{id}/history, GET envelopes/{id}/files/{file} | A/audit.rs and A/download.rs with the same state and evidence checks |

A/routes.rs lists the public surface. A/folders.rs defines draft, inbox,
sentitems and recyclebin. Offer All by default outside the bin, folder,
status and date filters, newest change first with ID tie break, next and
previous pages, refresh and a clear empty state. Show subject, owner,
status, next people and last change. Open a draft for editing. Other rows
open progress by routing order, event history and available downloads.
Offer individual files, combined PDF and certificate when available.
Show whether completion is pending, retrying or needs an operator.
Refresh reads status only. Leave retries and the remaining seal budget
to A/complete.rs. Never label a working copy as signed.

Use the move rules in crates/signxline-core/src/envelope.rs and D-0004.
Confirm before recycling. For sent or delivered work give the Void warning
and mail list. Signing stops. Restore never restarts it. For drafts show
when retention allows permanent purge. Restore before purge returns a
draft to Drafts. Other restores go to Inbox or Sent Items. Require restore
before editing. Test each state, refusal during completion and a purge race.

### D-0233. What Save means

Keep the version check in A/write.rs for races inside the server.
Add an edit revision for browser writes. Advance it on every change
including REST, folder and routing changes, except preparation alone.
A preparation race reloads the rows and reruns validation. It never
causes an edit conflict. Bind review separately to the prepared pages,
placements and effects. Any difference requires fresh review.

1. New opens an empty local form. Stage and check the first file, then
   create a created envelope with it. Show its ID and Saved after commit.
   Stage later uploads separately. Attach by opaque handle bound to actor,
   account and draft. Consume once. Clean up abandoned blobs after one hour.
2. Add files and order them. Enter a subject and message. Add signer,
   copy or certified delivery, name, email and positive order. Equal orders
   act together. Show the groups. Resolve incomplete draft roles before send.
   Only eligible signers take fields (A/recipients.rs, A/tabs.rs).
   Preserve omitted access codes. Never send a masked value back.
3. Save on blur of a valid edit, drop, completed keyboard move, property
   Apply, step change and explicit Save. Coalesce typing. Serialize batches
   per draft. Keep newer edits queued behind the acknowledged version.
   Show Unsaved, Saving, Saved or Failed in text. Block navigation with
   invalid or pending changes unless the person chooses to lose them.
   Warn on close while dirty. Closing restores only acknowledged work.
4. Return the edit revision as the validator for editable data. Keep
   changing preparation status outside that representation. Require
   If-Match for changes to existing envelopes (428 if missing). Compare
   in the transaction. Validate all references and commit the whole batch
   or none. Return canonical IDs, geometry and revision. Read snapshots
   consistently.
5. On 412 stop the queue. Show the fresh values and local differences side
   by side. Allow reload or explicit reapplication of selected edits against
   the fresh version after validation. Deleted IDs cannot be reused.
   If sent, voided, recycled or otherwise locked, show current progress
   and refuse reapplication. Loss of access clears data immediately.
6. Give each mutation a random request ID. Key receipts by actor, account,
   grant or visit and ID. Store a digest of method, target, body and
   precondition plus the result reference for 24 hours in the same commit.
   After authentication and current access checks, look up the key before
   If-Match or action eligibility. Replay a match without writing. Reject a
   different digest with 409. Serialize competing inserts. Only a miss can
   run the action. After a lost reply GET receipts/{requestId} returns the
   committed reference or 404. Reload state. Within retention retry only
   identical input on a miss. Never repeat an uncertain send automatically.
   After retention require a new decision. See §5 for ended visits.
7. Wait for saves and preparation. Review files, fields, roles, restrictions,
   warnings and deadlines. Show each person's turn, delivery method and
   effective subject and body with overrides (S/deliver.rs). Embedded
   signers get no invitation. Their application must open signing.
   A/complete.rs queues completion mail for the sender and non-embedded
   recipients with an address. Mark each copy recipient who qualifies.
8. Before confirming send, correction, resend, void or recycling, run
   the proposed transition and crates/signxline-core/src/mail.rs mails
   on the before and after states. List names, addresses and mail kinds.
   Distinguish mail queued now from later turns. Recompute at commit.
   If effects differ, ask again. Run full send checks. Link errors to the
   relevant file, person or field. Refusal keeps the draft. Show progress
   on success. Void needs a reason and warns that signing stops.
9. Stage corrections to name, address and order for people yet to act.
   Show old and new values. Cancel drops local changes. Apply together
   through A/recipients.rs and A/write.rs. Recheck routing, actions and
   link invalidation. Never change signed fields or files. Apply alone
   invites newly active mail recipients and active ones whose address
   changed. These invitations cannot be suppressed. Apply and resend
   uses the existing resend for every eligible active recipient.

## 4. Placing fields

### D-0234. One page model

Expose the existing draft job (A/write.rs, A/jobs.rs). Read its working
copies, pages, source states and errors. Keep D-0149 preparation effects,
including stored failures, blocks and audit. Show waiting, ready or failed
with the affected file and permitted remedy. Never guess dimensions.

Today one non-PDF skips the whole job. Extend it with the send converter
for mixed drafts. Keep originals. Extend A/envelopes.rs to reuse converted
working copies under the same build and complete page checks as PDFs.
Invalidate on source, option or converter change. Publish only for the
current draft version after checking the freeze. Discard stale output.
Send uses those same pages. Revalidate sources and fields. Show changes
before confirming again. No second candidate or preview write route.

Use one-based page numbers within a document and stable document IDs.
Use the displayed, rotated crop box in 1/72 inch units. Origin is top left,
x right, y down (docs/compat/matrix.md, Placement and Tabs,
crates/signxline-core/src/tabs/transform.rs). Server supplies displayed
width and height. Swap extents for quarter turns in the server transform
only. The PNG already includes rotation. Do not rotate overlays again.
For each axis subtract the image content edge from the pointer coordinate,
multiply by page extent and divide by displayed content extent. Subtract
the grab offset in page units. Round once at commit to whole units.
Use the inverse for display. Zoom, scroll, device pixels and gutters
never change stored values. Test nonzero crops and 0, 90, 180 and 270 degrees.

Fetch sizes first. Reserve aspect ratios. Render the current page and
one neighbour each side. Use 480, 960 or 1600 pixels as in
apps/signing-ui/src/fields/layout.ts. Cancel obsolete requests. Key by
account, document revision, page and width. Drop stale replies. Release
offscreen bitmaps and object URLs. Respect Retry-After on busy images.
Offer jump by document, page number or field. No thumbnail of every page.

Pick a person and type. Drag with pointer capture from the palette or
tap a type then tap a location. Touch scrolls outside handles. Provide
Add at centre, a page picker, exact position and size inputs, arrow steps
of one unit and Shift steps of ten. Escape cancels. Announce the result.
Use a linked ordered field list with person, type, label, page and position.
Work on one field at a time. Move or resize by handle or input. Edit
properties, duplicate with a fresh ID or delete. Keep a radio group intact.
Escape drops an unfinished gesture. Each completed gesture saves at once.
Omit undo, redo, multiple selection and alignment.

Use server defaults, size rules and value checks from
crates/signxline-core/src/tabs/mod.rs and numerical.rs in that directory.
Show only applicable controls. Common controls are owner, label, position,
required or optional where supported, font and size where used.

| Type | More controls |
|---|---|
| Sign here, initial here | Scale 0.5–2. Initials also take width and height |
| Date signed, full, first and last name, email address, company, title | Box size and source explanation. No sender value |
| Text, email, number, date | Box and initial text with type validation |
| Numerical | Box, decimal value, lower and upper limits |
| Note | Text and box |
| Checkbox | Box and initial check |
| Radio group | Group name, distinct option values, position per option, one default at most, fixed 12-unit marks |
| List | Box, ordered display names and values, default choice |

Require positive dimensions and a full fit for new or moved boxes.
Check text fit down to six points and reject clipped
values at review. Give small fields separate enlarged handles and list
controls. Highlight overlap and require acknowledgement. Show existing
edge adjustments as the signer sees them. Preserve raw API positions
until explicitly edited. Never silently shrink, clip or relocate on drop.

Show anchor queries and each resolved match, including repeated matches.
Flag missing required matches. Show imported form and generated template
fields with their source. Keep sources and derived placements read-only.
Do not turn matches into fixed tabs. Block file replacement or recipient
removal that would orphan these sources. For ordinary fields list affected
IDs and count, then require reassignment to a valid signer or explicit
deletion together with the person. Removing a file needs the same review
of its fields. Re-run preview after any dependency changes.

### D-0235. Workflow boundary

Rebuilding all of Plan 2.5 here would duplicate its rules. Hiding them
could send to the wrong people. Edit reminders and expiry on drafts.
Show account defaults, first reminder delay, repeat interval (zero means
once), days to expiry and warning days (zero means none). Validate with
the notification service. Show the resulting instants when known.
See A/notices.rs and the [Plan 2.5 design](2026-12-26-signxline-plan-2.5-workflow-features-design.md) §§4–9.

Show in-person host and signer, document visibility by recipient, pauses
and delays, scheduled send and zone, bulk origin and conditional branches
where present. No creation, rescheduling, resume, host session, bulk run
or rule editing here.

A draft with a schedule still needs its first send. Confirm Schedule
delivery with the time, zone and any pause. Recheck the rule at send
(A/workflow.rs). Reject a date that passed during review. Scheduled work
already reads sent. Nobody is invited and no deadline runs until release.
Wait for both schedule and pause. Show scheduled, paused, invited and
completed separately. Never offer a second send during the wait.

While copies are pending, the bulk source and every queued copy are
read-only (A/write.rs, A/jobs.rs). Allow existing previews only. No new
preparation, uploads, edits, moves or actions, even in visits. Check at
commit too. Race a freeze against preparation and editing. Test that the
source thaws after the last copy settles.

For other workflows keep protected people, routing, documents and affected fields locked.
Show why. Permit independent edits such as subject where state allows.
Validate visibility again for every new assignment (A/visibility.rs).
Patch only named columns and rows. Never replace a workflow from a UI
summary. Unknown dependencies make the affected draft read-only.
Test unchanged stored rules, identities, access pairs and due work after
an unrelated edit. A view setting can only narrow these rights.

## 5. Opening from another application

### D-0236. Public operations and limits

api/esignature.yaml and A/routes.rs have only the recipient view of these
envelope visits. api/README.md explains the generated subset and removed
descriptions. The source here is the local copy of the MIT
esignature.rest.swagger-v2.1.json at 858a3ae59b0edbc8beea4fa3a6d7fe803833dd68.
Its SHA-256 matches api/README.md. Use the four POST descriptions and
definitions envelopeViewRequest, envelopeViewSettings, consoleViewRequest
and EnvelopeViews. Add operations to api/operations.yaml, regenerate the
contract and names, and cover A/names.rs. Keep recipient visits separate.

All paths below follow /restapi/v2.1/accounts/{accountId}. Use the REST
host, bearer and signature guard. POST JSON directly without an SDK wrapper.
Success is 201 application/json with exactly one string member,
{"url":"https://example.org/console/open/opaque-ticket"}. Use the
configured external origin. Never construct it from a request Host.

| Path | operationId | Allowed visit |
|---|---|---|
| /envelopes/{envelopeId}/views/sender | Views_PostEnvelopeSenderView | One created draft through send |
| /envelopes/{envelopeId}/views/edit | Views_PostEnvelopeEditView | Same as sender, including send |
| /envelopes/{envelopeId}/views/correct | Views_PostEnvelopeCorrectView | One sent or delivered envelope, correction in §3 only |
| /views/console | Views_PostAccountConsoleView | One account with the caller's ordinary console rights |

Use the current envelope view body for all three, for example
{"returnUrl":"https://app.example/finish","viewAccess":"envelope","settings":{"startingScreen":"Tagger"}}.
Although the body parameter is optional in the schema, its field descriptions
require both strings. Require them. Reject legacy bodies, including the
separate correctViewRequest shape. The edit description explicitly makes
it a sender alias. A save-only edit would break that promise.
Return 400 ENVELOPE_INVALID_STATUS for wrong state, 404 for missing or
invisible targets, 401 for bad credentials and 400 INVALID_REQUEST_BODY
for malformed input. Reject invalid values with INVALID_REQUEST_PARAMETER.
Check current authority before issue. A freeze overrides all edit rights.

Settings use string booleans. Store startingScreen and current step.
Prepare is the default. Accept recipient for Prepare and tagging for
Tagger as example aliases. Prepare can advance to Tagger. A Tagger start
can reach Prepare only through an allowed Back. Review inherits its
entry step. Check step changes on the server.

Use this table for controls and for the resulting change inside the
transaction. Check every affected row, including cascades and defaults.
Apply §§2–4 first. Deny anything unlisted. Account means a console visit
within the issuer's rights. P and T are sender or edit at Prepare and
Tagger. Correct uses the last column at either step. Reject a correction
start with no permitted correction and no way back to Prepare.

H is showHeaderActions, R is recipientSettings.showEditRecipients,
D is documentSettings.showEditDocuments. All default true, as do
showBackButton and showDiscardAction. A plus requires both permissions.

| Operation | Account | P | T | Correct |
|---|---|---|---|---|
| List, new, history, downloads, moves, restore, void, standalone resend | yes | no | no | no |
| Read target, existing pages, review, save permitted edits | yes | yes | yes | yes |
| Upload, add, reorder, replace or remove file | yes | D | H+D | no |
| Add, remove or edit people and routing | yes | yes | H+R | §3 correction at P, H+R at T |
| Subject, message, notices | yes | yes | H | no |
| Place, move or resize one field | yes | no | yes | no |
| Duplicate, delete, change properties, defaults or owner | yes | no | H+R | no |
| Remove dependent fields or reassign with a file or person change | yes | no | parent allowed + H+R | no |
| Discard draft to bin | yes | showDiscardAction | showDiscardAction | no |
| Send or schedule draft | yes | send | send | no |
| Apply correction, optionally resend | yes | no | no | as for people |
| Undo, switch account, change protected workflow | no | no | no | no |

When H or R is false, a new field takes server defaults and an existing
eligible owner. Only its geometry may change on Tagger. Reject moves
between documents without document rights.
Reject attempts to bypass field limits by replacing a file or removing
and adding a person. Protect required signatures too. Check both parent
and field rights.
Test crafted batches against each denied cell. Discard needs the bin
warning. Cancel keeps saved edits.

sendButtonAction defaults to send. For sender and edit, redirect requires
Tagger start and showBackButton false. Continue saves and exits. Reject
send even by direct request. Reject redirect for correction. Back from
Tagger requires showBackButton. backButtonAction redirect cancels.
The default previousPage goes to the previous internal step or cancels
if none. This differs from the schema's browser history navigation.

showEditMessage is reserved. Reject it. Accept false for showContactsList,
showBulkSend, showEditDocumentVisibility and showEditPages. These tools
are absent. Accept empty lockToken, taggerSettings paletteSections default
and paletteDefault custom, and templateSettings showMatchingTemplatesPrompt
true or false as inert example hints. No custom palette or template matching.
Reject other unsupported or reserved settings and nonempty locks with
400 NOT_IMPLEMENTED_IN_THIS_RELEASE and the field path.

Console accepts no body, {}, or optional strings as in
{"envelopeId":"…","returnUrl":"https://app.example/finish"}.
No ID opens the list. Check an ID before issuing. A draft opens sending,
a sent or finished envelope opens its documents. The ID is a starting
point. The console description grants account access. Never use it to
delegate just one file. For that use an envelope view. No account switch,
OAuth session, client administration or privilege above the issuer.
Recommend a dedicated sender with the least access needed.

### D-0237. Entry, frames and exit

A link can put someone in another person's account. Before enabling
uploads or edits, show a fixed visit banner distinct from normal login.
Keep it visible on every screen, including dialogs and narrow frames.
Name the account and ID, issuing sender, opening application and scope
(one envelope or account). Use server records. No confirmation click.

Store the hash of a random 256-bit ticket with issuer, client ID, account,
kind, target, settings, return URL and expiry. Allow ten minutes for all
four kinds. Consume and insert the visit atomically. One opener wins.
Return 410 for unknown, stale or spent tickets. A scanner can spend one.

At redemption and each write check in the transaction that the ticket
is live and unused or the visit is live, the user active, membership and
role sufficient, the client present and enabled, and the target visible
and in a state fit for the operation. Check reads too, including images,
files and receipts. Add disabled state to the store's IntegrationKey.
End access on loss of authority. As with recipient views, the issuing
bearer's lifetime does not matter. No token or refresh family is needed.

Redirect with 303 to /console/visit/{id}/. Put all visit routes there.
Use a random Secure HttpOnly cookie bound to that path and visit ID,
and a separate CSRF secret. Reject duplicate cookies. Ignore login,
normal console and other visit credentials. Limit visits to 30 minutes
idle and two hours total. Envelope visits cannot read unrelated IDs.

The OAuth origin is the trust boundary. Serve only our scripts under
the strict policy in §6. Never serve uploaded HTML. Cookie paths prevent
accidental mix-ups. Script on this origin can read another visit's
session and CSRF token. Operators must keep other applications off it.

Deny framing by default. Keep account visits and normal login top-level.
For envelope visits use only exact HTTPS origins in the installation's
console.frame_ancestors for CSP frame-ancestors. Default empty. No
wildcards or inference from callbacks. Trust listed sites with the
confirmation UI. Use Lax normally. With framing enabled use SameSite=None
and Partitioned as in D-0155 and S/session.rs. The redirect lands on a
public shell without private data. It probes the visit session. A missing
cookie shows instructions there to get a fresh link and open top-level.
Never reuse the spent ticket. Test this path in a cross-site frame.

The authenticated API caller chooses the return URL. Share A/views.rs
is_return_url and return_to with recipient views. No registration.
Allow any HTTPS destination and HTTP on loopback in dev, at most 470
characters. Never fetch it. Replace event including encoded spellings.
Preserve other query parts and the fragment. For send and save also set
envelopeId from the target, replacing any such key by the same query
logic. Add no ID for other events. Use the lowercase request values
despite Send and Save in the settings prose.

| First outcome | Result for an envelope visit |
|---|---|
| Send, schedule or apply with resend | send |
| Save and leave, Continue or apply alone | save |
| Cancel or discard | cancel |
| Unrecoverable operation failure | error |
| Idle or absolute expiry | sessionEnd |
| Revocation | Clear data and stop locally without a redirect |
| Duplicate finish, lost reply or another tab | Only the first committed result is available |

Autosave and recoverable errors stay on the form. Finish by protected
POST or with the final action in its transaction. Serialize on the visit.
End access and save the result together. On expiry the server records
sessionEnd without a finish POST, even on the first late request.
Revocation before finish grants no exit rights.

For five minutes from the end keep only the visit ID, secret hash,
deadline and fixed redirect for recovery. Let the cookie cover that
window. GET exit with that cookie can retrieve only this redirect.
A late tab or duplicate POST uses that GET. No edits, reads of private
data or renewal. After the window show a local end page. Never redirect
an unknown visitor. A closed browser cannot guarantee return.

For account visits starting on a draft, return to the supplied URL on
leaving the sender screen. Without it offer no exit control. Sending
still shows local status. For list and document starts offer explicit
Return to application only with a URL. This is an extension. Never
auto-return those starts. Use account callbacks unchanged. Without a
redirect keep no exit record. Navigate the current frame or window.
No parent messages. The application authenticates its callback and checks
the actual result through REST.

## 6. People and protection

### D-0238. One responsive path

Separate mobile screens would double the interaction tests. Use the
same semantic order at all widths. At 320 CSS pixels turn rows into
labelled summaries and put properties below the page. Let only the PDF
pan in two directions. Provide fit width, zoom and a list alternative.
Keep the active control visible above the keyboard and sticky actions.

Target WCAG 2.2 AA. Use landmarks, labelled inputs, headings, skip links,
visible focus, logical tab order and focus return after dialogs.
Give every drag a single-pointer and keyboard alternative. Use 44 CSS
pixel touch controls where possible and at least 24 or equivalent spacing.
Show names and symbols as well as colours. Meet 4.5:1 normal text and
3:1 large text and control contrast. Respect reduced motion.
Announce saves, progress and errors politely. Focus an error summary
linking to invalid controls. Warn before visit idle expiry. Allow activity
within the absolute limit. Allow password managers and paste.
Describe each page by file, number and dimensions. The field list gives
full editing access. A scanned page may still need an accessible original.

Ship original English with keyed messages, plural forms, language tags
and fallback to English. No sentence fragments joined in code. Test long
translations and right-to-left layout. Never mirror PDF coordinates.
Use Intl for local dates and numbers. Store instants in UTC. Show the
browser's IANA zone and offset, with UTC detail and the original schedule
zone. Use server due instants across daylight changes.

### D-0239. Data and work limits

A CDN or persistent cache saves requests but exposes document access.
Keep scripts, styles and images local. Follow S/assets.rs and S/routes.rs.
Use CSP default-src 'none', script-src and style-src 'self', img-src
'self' blob:, connect-src 'self', base-uri and form-action 'none' and
the frame rule above. Use vetted numeric CSS property updates for geometry.
Send no-referrer, nosniff and no-store on all private responses.
No service worker, analytics, third-party fonts or cross-origin data access.

Require exact Origin and a session-bound synchronizer token in a custom
header for console writes, including uploads and console logout.
Rotate on entry and switch. Reject missing or stale tokens. GET exceptions are ticket entry, OAuth
logout, session expiry and access records. Redact ticket paths, callback queries and cookies at ingress.

Render file names, recipient names, labels, errors and subjects as text.
Isolate bidirectional text. Expose suspicious controls visibly. Never
interpret markup, paths or links from these strings. Generate safe
attachment names without separators, CR or LF. Check streamed size,
count, content and format on the server before conversion. Apply existing
intake and worker limits, remote resource restrictions and account blob
protection. Never serve uploaded HTML. Clean failed stages and
reject foreign handles even if their IDs are known.

Keep envelope effects in A/write.rs. Include actor, account, owner,
client when present, visit kind, request ID, affected IDs and version.
Record view issue, redemption, exit, denials, switches and downloads in
an append-only access log. Record console denials only when a recognised
grant identifies the actor. Bind successful mutations to their audit rows
in the same transaction. No secrets, field values, mail bodies or file
contents in diagnostics. A failed transaction cannot claim success.

Run a Playwright budget script on a cold production build at 1280 by
800 CSS pixels, device scale one. Sum encoded response body bytes from
the network log, including cancelled transfers. Count raw JSON too.
Instrument image requests and retained references in the page loader.

- With gzip, allow 160 KiB HTML, JS and CSS through list, 320 KiB through
  editing and 1 MiB for all console assets. Count each shipped file once
  for the last limit. Keep signer checks separate.
- List50 has 50 drafts, one signer each, numbered 40-character subjects,
  24-character names and distinct change times. From session through
  first list allow two data calls and 96 KiB raw JSON total.
- Pages500 is one 500-page blank PDF, each page 612 by 792 points.
  Open page 250 at fit width. Allow 100 records per metadata window,
  three PNG requests and 1 MiB PNG bodies total on opening. Jump to
  page 400 and back. Apply the same limits per jump. No base64 lists.
- Allow two requests in flight and three retained images. Sum planned
  width times height across requested pages per jump or opening and cap
  at 10 million pixels. Use the server image plan and cached widths
  (A/pages.rs). Downshift or omit neighbours first. For Tall1, one
  200 by 6000 point page, use a smaller allowed width or refuse with
  an explanation. Respect server limits. No tiles.
- Count one save per completed change and none during pointer movement.
  Never grade elapsed time.

## 7. Verification and boundaries

Unit-test coordinate round trips, rounding, gestures, duplication, grouped
validation, catalogue fallback, permissions, expiry with a fake clock,
settings and callback encoding. Compare server placement with signer and
finished PDF fixtures. Include anchors, converted HTML, imported forms,
failed conversion, nonzero crops, tall pages and all rotations.

Run the same store and HTTP cases on SQLite and PostgreSQL. Race two
editors, REST against browser, send against preparation, correction against
signing and two ticket opens. Inject failure before commit and after commit
before reply. Lose a save reply, run preparation and replay with the old
If-Match. Expect one save and no conflict. Count audit, invitation and
Connect effects. Test revoked membership, missing or disabled
clients, continued access after API token expiry,
account swaps, wrong hosts, cross-visit IDs, forged origins,
CSRF, markup names, hostile uploads, stale previews and denied frames.
Compare protected workflow rows before and after edits. Test a stale
schedule, mixed embedded and mail delivery, overrides, automatic invites
and full resend. Test expiry from login time and both GET logout paths.

In Playwright log in, upload a PDF, add people, place fields and send.
Finish signing, track progress and download the result through the UI.
Use our own Playwright against signxline with local test mail and an
independent embedding origin. Cover desktop, touch, narrow frame,
keyboard only, 400% zoom, blocked cookies, reload, offline failure,
login with TOTP, switch, logout and all callback outcomes. Check the
banner before upload and through review. Race exit against another tab.
Test missing callbacks and both sides of the exit deadline. Run axe and
manual screen reader, focus, contrast and touch checks. Wait for named
states and recorded requests. Never grade speed by a timeout.

Use tests/conformance/pins.toml for the MIT example revisions.
Exercise unchanged Node, Python, Java and C# eg011 with conversion,
anchor placement, restricted settings and both entry steps. C# replaces
send=1 with send=0 for recipient entry. Accept either as an inert query
hint. The stored starting step wins. Exercise eg012 with list, draft and
sent targets where supported. Use our own contract tests for edit and
correct. Do not claim example coverage for edit or correct.

Edit drafts from Plans 2.1 and 2.2. Leave reflow, workflow execution
and full conformance to Plans 2.4–2.6. Account administration, desktop
work and the signing ceremony are outside this plan.

## 8. Screen sketches

    Sign in   Email   Password   [Continue]   Code if needed
    Envelopes   Account [Change] [Sign out]   [New envelope]
    Folder   Status   Dates   [Refresh]   [Previous] [Next]
    Lease   Pat   1 of 2 done   Waiting for Mina   12 Dec

    Visit   North (42)   Sender Pat   Opened by Leases   This envelope
    Prepare Lease   Saved   lease.pdf [Replace] [Add files]
    1 Mina Sign   2 Jo Copy   [Add person]   Subject   Message
    Reminders   Deadline   [Place fields]
    Mina   [Signature] [Text] [More]   Page 2 of 5   [Zoom] [Jump]
    Page and selected box   Field list   Owner   Label   X   Y   Size
    [Apply] [Duplicate] [Delete] [Save and leave] [Review]
    Review   Warnings   Messages   Mail now and later   [Confirm send]
    Scheduled draft   Time and zone   Pause   [Schedule delivery]
    Progress   History   Files   Certificate   [Resend] [Correct] [Void]
    Correct   Old and new address   Mail   [Apply] [Apply and resend]
    Conflict   Saved and local values   [Reload] [Review selected edits]

## 9. Acceptance requirements

| ID | Observable result |
|---|---|
| R01 | A release binary serves both apps independently within §6 budgets |
| R02 | Login and TOTP reach the list. Switch, role removal, expiry and logout isolate accounts |
| R03 | The list filters, pages, opens, warns about void and purge and restores without restarting |
| R04 | PDF and convertible files reach a stable preview. Bad files can be replaced |
| R05 | People, order, subject and message persist across close and reopen |
| R06 | Conflicting edits cannot overwrite. A lost response cannot double an effect |
| R07 | Mouse, touch and keyboard place the same boxes on rotated pages |
| R08 | Each type supports single-field edits. Test duplicates, bounds and dependencies |
| R09 | Anchor, imported and generated fields survive unrelated edits |
| R10 | Notices are editable. Protect workflows and visibility. Test full bulk freeze and thaw |
| R11 | Review shows actual delivery and mail. Refusal keeps the draft. Track schedules and progress |
| R12 | A sender can resend, correct, void and download available evidence |
| R13 | All four POSTs obey §5 bodies, states, settings and authority |
| R14 | One opener wins. Identity, frames, visit scope, expiry and returns obey §5 |
| R15 | A phone and keyboard complete the journey under §6 accessibility checks |
| R16 | Text, zones, hostile input, CSRF and audit pass §6 and §7 checks |
| R17 | Both databases, our browser journeys and eg011 and eg012 cases have recorded outcomes |

## 10. Order of work

Allow 26 solo engineering days including focused tests, in one pull
request. Keep the server working after each task. Add storage with its
first use on both databases. Keep unfinished routes private and controls
hidden until their checks work. Use existing REST fixtures between steps.

| Order | Working result | Requirements | Days |
|---|---|---|---|
| 1 | Embed the console shell and check assets and licences | R01 R16 | 1 |
| 2 | Sign in, switch account and sign out with policy and CSRF checks | R02 R16 | 2 |
| 3 | Browse, filter, track, refresh and download evidence | R03 R12 R15 | 2 |
| 4 | Save subject and message with revisions, receipts and conflict recovery | R05 R06 R10 R16 | 3 |
| 5 | Create drafts, stage files and prepare mixed documents in the existing job | R04 R06 R10 | 2 |
| 6 | Edit people, order and notices with dependency checks | R05 R09 R10 | 2 |
| 7 | Display stored pages and fields within image budgets | R01 R04 R07 R09 | 2 |
| 8 | Place and edit one field by touch, mouse or keyboard | R07 R08 R09 R15 | 3 |
| 9 | Review effects, send and schedule with workflow checks | R06 R10 R11 | 2 |
| 10 | Confirm correction, resend, void, recycle and restore | R03 R06 R12 | 2 |
| 11 | Test visit policy, tickets, cookies and exit internally | R13 R14 R16 | 2 |
| 12 | Expose four guarded POSTs with banner, frames and returns | R13 R14 R15 R16 | 2 |
| 13 | Record database, browser, accessibility and example results and update matrix | R15 R16 R17 | 1 |
