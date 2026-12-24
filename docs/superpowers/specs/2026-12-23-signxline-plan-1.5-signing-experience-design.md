# signxline — Plan 1.5 Design: Signing Experience

- **Status:** Approved by the maintainer on 2026-12-23
- **Date:** 2026-12-23
- **Item:** [Plan 1.5](../../paths/plan-1.5-signing-experience.md), issue
  [#7](https://github.com/occupysaas/signxline/issues/7)
- **Parent:** [sub-project 1 design](2026-11-06-signxline-sp1-core-api-design.md)
  ("SP1 design"), §6.1, §9, §12, §13 and §15.1

Plan 1.4b ([#6](https://github.com/occupysaas/signxline/issues/6)) is still
open. Parts that rest on it are marked **(1.4b)** and are checked again when it
merges. No implementation starts before that.

## 1. Purpose

A person who gets an email link, or is sent on by the sender's own app, can
read and sign an envelope on a phone, without an account and without help. It
is the first part of signxline that signers see.

### 1.1 Done when

1. A Playwright signer completes an envelope's signing steps on a 390×844
   viewport, once by email link and once by embedded view.
2. axe reports no WCAG 2.2 AA failure on any screen, and the checks of §7.5
   that axe cannot make pass.
3. All JS and CSS of the app, lazy parts included, is under 150 KB gzipped,
   and the page is interactive within 5 s on a Moto G-class profile with
   Fast-3G throttling.
4. An envelope becomes `delivered` when all who can act have opened it (§4.1).
5. Invitations go out over SMTP, and none is lost when a process stops.

"Signing steps" ends at the last signer's finish. The envelope's own
`completed` comes with Plan 1.6.

### 1.2 Out of scope

- Reflowed signing (2.4), SMS and phone authentication (3.4), brands (3.3)
- `completed` of the envelope, completion emails, the certificate, and the
  signer's own copy (1.6). The done screen therefore offers no download.
- Reminders, expiration, bounce handling, reassigning to another signer
- Focused view, `pingUrl`, and translations other than English
- Anything learned from a DocuSign account, signing page or email. Layout,
  wording and assets are original.

### 1.3 What would make this a failure

- A signer loses what they entered.
- A signer signs something other than what they were shown.
- A mail scanner that follows links "opens" envelopes.
- A screen reader user is asked to sign a page without being told that it can't
  be read to them.

## 2. Approaches

| Approach | Trade-off |
|---|---|
| **A. One Vue 3 app for every screen (chosen)** | One set of components, strings and accessibility tests, and the desktop app's tools. Even an "expired link" page loads the app. |
| B. Server-rendered entry pages, Vue only for signing | The fastest first screen, but two UIs to style, translate and test. |
| C. Plain TypeScript | The smallest download, but hand-written state and focus handling where bugs are likeliest. |

The maintainer chose A on 2026-12-23. The first task measures a small Vue
build, with a page image and 50 fields, against §1.1(3). If it cannot meet
that, Preact replaces Vue and nothing else here changes.

## 3. Parts

| Part | Where |
|---|---|
| Signing app | `apps/signing-ui`: Vue 3, TypeScript, Vite; versions pinned as in `apps/desktop` |
| Signing sessions and `/signing/api/*` | `crates/signxline-signing` (new) |
| `createRecipientView` | `crates/signxline-api` |
| Mail: templates, SMTP, `log` driver | `crates/signxline-mail` (new) |
| State rules | `crates/signxline-core` |
| Tables and queries | `crates/signxline-store` |

The binary embeds the app's static build. `make signing-ui` builds it. Without
a build, `cargo build` still works and the server answers signing addresses
with a page that says how to build the app; release builds fail instead. So
Rust contributors need no Node unless they work on the app.

## 4. State changes

### 4.1 When an envelope is `delivered` (D-0150)

This replaces "first recipient opens" in SP1 design §6.1 and the code of Plan
1.3. The maintainer decided it on 2026-12-23, on the public documentation:
[status codes](https://developers.docusign.com/docs/esign-rest-api/esign101/concepts/envelopes/status-codes/)
and [event triggers](https://developers.docusign.com/platform/webhooks/connect/event-triggers/)
both say all recipients.

- The envelope becomes `delivered` when every recipient who can act (signers
  and certified deliveries) has opened it.
- Later routing orders count. With Ana first and Ben second, it stays `sent`
  after Ana signs, until Ben opens it.
- Carbon copies don't count.
- "Opened" is the signer choosing **Continue** (§6.1), after the access code
  and any disclosure. Following the link is not enough.
- It never goes back to `sent` when a recipient is added later.
- *Call:* if removing or changing a recipient leaves only recipients who have
  opened it, it becomes `delivered` then.

The recipient's own `delivered` stays per recipient. Connect (Plan 1.7) reads
events off the status times, so its `envelope-delivered` should follow this
rule without a change there; a test confirms it.

### 4.2 Decline

A signer may decline before choosing Continue, for example because they don't
accept electronic records. The core today allows a decline only from
`delivered`; it will also allow it from `sent`, and set no `delivered` time.

### 4.3 Changing a recipient who has acted

D-0006 left this to Plan 1.5. The documented item error is
`RECIPIENT_UPDATE_FAILED`, so it replaces `ENVELOPE_INVALID_STATUS` for a
recipient who has opened, signed or declined. Because such a recipient cannot
be changed, their fields stay as they were shown.

### 4.4 When everyone has signed (amendment, found while planning)

The core of Plan 1.3 makes the envelope `completed` with the last signer's
finish. Nothing could reach that until now. With this plan it would report an
envelope as complete, and Connect would announce it, before Plan 1.6 can seal
anything. So the core no longer does this by itself: the envelope stays
`delivered`, with every signer `completed`, until a new action `Finalize`.
Plan 1.6 calls it once the sealed document exists.

### 4.5 The recipient in the audit trail (amendment, found while planning)

An audit event can name a user or the system today. A third kind, the
recipient, is added, with their GUID and name. Hashes of existing events don't
change. `Source` is `Signing` in `GET audit_events`. This extends D-0137.

### 4.6 Who a link, a view and a session belong to

They belong to the recipient's GUID, not to the caller's `recipientId`, which
can be removed and used again. Each recipient also has an `auth_version`, which
goes up when their name, email address, `clientUserId` or access code changes.

- A **session** and a **view** carry the version they were made for and end
  when it changes. Every request checks this, and every write checks it again
  in its own transaction.
- A **link** carries the recipient's `link_version`, which goes up when the
  address or the `clientUserId` changes, so changing it back revives nothing. A
  recipient with a `clientUserId` can't use a link at all. A new access code
  doesn't break a link, but is asked for.
- **Accepting the disclosure** is undone when the name, address or
  `clientUserId` changes: someone else may be signing now.
- Every write checks inside its own transaction that the **session** still
  exists, hasn't ended, and may take this step.

## 5. Ways in

### 5.1 Email link

- The address is `<signing.url>/s/<token>`. The token has 256 random bits and
  only its SHA-256 is stored.
- **The worker makes the token when it sends the mail**, stores the hash and
  then hands the mail to SMTP. The outbox never holds a usable link. A retry or
  a resend makes another token, and the earlier ones keep working, since an
  earlier mail may have arrived.
- A link lasts 120 days (`signing.link_days`). Voiding, declining or
  completing the envelope ends it, and so does removing the recipient or
  changing their email address. An invited recipient whose address changes gets
  an invitation at the new one, and so does one whose `clientUserId` is removed.
- **`GET` changes nothing.** It returns the app, which opens a session with a
  `POST`. A scanner that only fetches the link leaves no trace, and one that
  runs scripts can at most cause a "link opened" event.
- The app then replaces the token in the address bar and history with
  `/signing/s/<session id>`. The ID is no secret: without the cookie it opens
  nothing. A reload therefore works, in a frame too, where the page's CSP comes
  from the session's view.
- After the signer has finished, the link says so and shows nothing else.

### 5.2 Embedded view (D-0151)

`POST …/views/recipient` answers `201` with `url`. The caller must be able to
see the envelope (D-0130).

- **Matching:** `clientUserId` must equal the recipient's, and `userName` and
  `email` too, or `userId` the recipient's GUID. `recipientId`, when given,
  must agree. A recipient without a `clientUserId` signs by email and gets no
  view.
- **Refused:** a draft, and a recipient whose turn has not come. The public
  page is silent on both. The plan picks a documented code for each refusal
  from the public error list, or logs signxline's own.
- **Finished:** when the recipient has signed, or the envelope is final, the
  view is read-only and ends with `viewing_complete`. The documentation says
  both "sent only" and that this event exists for final envelopes; this follows
  the event.
- **`returnUrl`** is required: `https`, or `http` on a loopback address in dev
  mode, without user name or password, at most 470 characters. A longer one is refused, where the public page
  says it is cut, since a cut URL is a broken one.
- **`authenticationMethod`** is required. It, `authenticationInstant`,
  `assertionId` and `securityDomain` go into the audit trail for 1.6.
- **`frameAncestors`** must be origins: scheme, host and port only, no
  wildcard, `https` except on loopback in dev mode. They become the page's CSP.
  Without any, framing is denied.
- **Accepted without effect, and logged** (D-0005): `pingUrl`,
  `pingFrequency`, `messageOrigins`, `displayFormat`, `xFrameOptions` and
  `clientURLs`.

The URL works once, for 5 minutes. Opening it later, or twice, goes to
`returnUrl` with `ttl_expired`. The row is kept 30 days for that, then deleted.

At the end the browser goes to `returnUrl` with `event` set and the rest of the
query kept. An `event` that was there already is replaced. A framed view goes
there **inside its frame**: a browser may refuse a frame that navigates the
window around it without a tap, for example at a timeout. An ended session is
kept for 24 hours, so that a page that still has its cookie is told where to go,
also after a reload. Otherwise the app shows that signing has ended. A missing
cookie is a different error from an ended session.

| Event | When |
|---|---|
| `signing_complete` | finished |
| `cancel` | "Finish later" |
| `decline` | declined |
| `viewing_complete` | left a read-only view |
| `access_code_failed` | locked after the fifth wrong code |
| `session_timeout` | 20 minutes without activity |
| `ttl_expired` | the URL had expired or was used |
| `exception` | the envelope was voided meanwhile, or an error the signer can't get past |

Embedded recipients get no email.

### 5.3 Sessions

- A session lasts 20 idle minutes (`signing.session_idle_minutes`) and at most
  12 hours. It belongs to one recipient.
- Each session has a public ID in its API path, and its cookie is limited to
  that path. Two envelopes in two tabs therefore don't disturb each other.
- **Cookie:** `Secure; HttpOnly; SameSite=Lax`. SP1 design §9.1 asks for `Lax`,
  but a browser doesn't send such a cookie from a frame on another site. A view
  with `frameAncestors` therefore uses `SameSite=None; Partitioned`. This is a
  deviation, for framed views only.
- Every request that changes something, opening a session included, needs a
  custom header and an `Origin` equal to that of `signing.url`, whichever
  cookie is used. A missing or `null` origin is refused.

### 5.4 Access code (D-0152)

- Asked for before anything about the envelope is shown, the sender's name
  included.
- Five wrong codes in a row lock the recipient for 15 minutes. The count is in
  the database, so that several processes share it, and is raised before the
  code is checked, so that parallel guesses all count. Only someone who holds a
  working link or session can use up attempts. A new code from the sender
  lifts the lock.
- A per-address limit, `limits.access_code_per_minute` (10), comes on top.
- Each wrong and right entry is audited. The code is never logged.
- Codes are **not case-sensitive**, as the public how-to says. New codes are
  lower-cased before hashing. Codes already stored are checked as typed, then
  lower-cased. This amends D-0134.

## 6. The signer's path

```
link or view → [access code] → [disclosure] → overview → fields → finish → done
```

The server works out the step anew for each request; the first line that fits
wins:

| Condition | Step |
|---|---|
| the recipient is `created`: someone was put before them | `waiting`; no code can be tried |
| a code is set and this session hasn't given it | `access_code`, or `locked` |
| this session has the right to read only (below) | `read_only` |
| the envelope is declined or voided | `declined`, `voided` |
| the recipient has signed | `done` |
| the disclosure is required and not accepted | `disclosure` |
| the recipient is `sent` | `overview` |
| the recipient is `delivered` | `fields` |

The access code belongs to the session, so each device asks for it. Accepting
the disclosure belongs to the recipient. Once accepted it stays so, with the
hash of the text they saw, also if the account changes the text later.

The right to read only is the session's own. A session gets it when it is opened
by a view and the recipient had signed, or the envelope was final, by then; and
a certified-delivery session gets it with Continue. A session that was open for
signing when the envelope was voided doesn't have it, and ends with
`exception`. A later link to a finished envelope shows nothing.

### 6.1 Before signing

- **Disclosure:** the account's text (D-0138) in the browser's language, or
  what that falls back to, shown as text. It is skipped when `enableEsign` or
  `mustAgreeToEsign` is false, which serves as SP1 design §9.2's per-account
  switch. Acceptance records the time, the address, the language and a hash of
  the text. *Not* accepting leads to "Finish later" or "Decline".
- **Overview:** sender, subject, message, and the documents with their page
  counts. **Continue** marks the recipient `delivered`.
- **Certified delivery:** Continue shows the documents read-only, and the
  recipient is `completed` as the core does today.

### 6.2 Page view (default)

- One column of page images that load as they come near, in the width that
  suits the screen **(1.4b)**. Their size is known beforehand, so nothing
  jumps.
- Each field is a real HTML control over the page, at the tab's position. The
  page never scrolls sideways at the default zoom; pinch zoom works.
- A bar at the bottom shows "Field 3 of 12" and one main button. It goes to
  the next required field that is empty, zooms to it and focuses it. It
  becomes **Finish** when none is left.

```
┌──────────────────────────┐
│ Lease.pdf       Simple ▸ │
│ ┌──────────────────────┐ │
│ │  …page image…        │ │
│ │  Name  [ Ana Ruiz  ] │ │
│ │  Sign  [ ✎ Sign    ] │ │
│ └──────────────────────┘ │
│ Field 3 of 12   [ Next ] │
│ Finish later · Decline   │
└──────────────────────────┘
```

### 6.3 Simple mode

A switch on every screen after the overview. One field per card, with its
label, the document and page, a native input and "Show in document". The
documents can still be read from here. Both modes edit the same values.

### 6.4 Fields (1.4b)

| Tabs | In the app |
|---|---|
| sign here, initial here | opens adoption the first time, then one tap applies it |
| full, first and last name, email address, company, title | text; the name and email address come from the recipient and are read-only |
| text, email, number, numerical, date | input with the matching keyboard, checked as typed |
| checkbox, radio group, list | native control |
| note | shown text |
| date signed | "Filled in when you finish"; the server sets it |

Locked fields are read-only. A label comes from the tab's label, else from its
type, with the document and page. The rules for a value live in
`signxline-core`, are run by the server, and are repeated in the app only to
help while typing.

### 6.5 Adopting a signature

- **Draw** (pointer events, smoothed), **type** (three bundled OFL script
  fonts, loaded only here) or **upload** (PNG or JPEG, light background made
  transparent). Initials work the same way.
- All three end as one PNG made in the browser. The server takes only PNG, at
  most 1 MiB and 1600×600 pixels, and decodes and rewrites it in the render
  worker's child process **(1.4b)**, never in the server process. The method
  and font are stored too.
- Typing needs no pointer, so drawing is never the only way.
- The first adoption is reused in this envelope and can be changed until the
  finish. **Each adoption has its own ID and never changes**; a field holds the
  ID. So what one device shows can't be replaced from another.

### 6.6 Saving and finishing

- Values are saved as the signer leaves a field, in a table of their own. The
  REST API and Connect see them only after the finish.
- **What is promised:** a value the app shows as saved is never lost. Saves
  carry a rising number per field. The app sends one at a time per field. If
  another device was faster, the server says so and the app sends its value
  again with a higher number, so the last to save wins and none is shown as
  saved that isn't.
  Changing mode, "Finish later" and Finish wait until everything is saved.
  Without a connection the app says what isn't saved and keeps it while the
  page is open. If the session ends meanwhile, a page opened by email link opens
  a new one and saves then. An embedded view can't, and says so.
- **Finish** sends all values and the **content revision** the app was given: a
  SHA-256 over the documents' hashes and this recipient's fields. If it no
  longer matches, nothing is signed and the app shows the new content. §4.3
  already forbids such a change; this makes sure of it.
- In one transaction the server checks everything again, writes the values to
  the tabs, sets the recipient `completed` with time, address, browser and a
  SHA-256 of the content revision, the values and the hashes of the signature
  images, moves the routing on, and queues mail and events.
- Until 1.6 finalizes it, a fully signed envelope is still `delivered` and can
  be voided, as any other.
- A repeated Finish, after a lost answer, gives the same success.
- If the envelope was voided or declined meanwhile, the app says so and nothing
  is written.
- **Decline** needs a reason, which the sender sees. **Help** shows the
  sender's name and email address.

## 7. Server details

### 7.1 Signing API

Under `/signing/api`, signxline's own and not part of the DocuSign contract:
open a session; read its state; enter the access code; accept the disclosure;
continue; read documents, page images, page text and fields; save values; adopt
a signature; finish; finish later; decline. The state says which step is next.
Every other call is refused until its step is reached, so the app cannot skip
one. Errors have a code, and the app holds their wording.

Everything is read through the session's recipient. A request never names an
envelope, account or recipient. The isolation suite tries each call with
another recipient's session.

### 7.2 Host, headers and logs

- Signing pages answer only on the host of `signing.url`. A host of its own is
  recommended; sharing one with OAuth or REST works.
- CSP: own scripts and styles only, no inline ones, `frame-ancestors` from the
  view, nothing from third parties. Also `no-referrer` and `no-store`, except
  for the app's hashed assets. Page images are not cached by the browser either;
  the app keeps those it has while it is open.
- Tokens, codes, values and signatures are in no log. Requests to `/s/` and
  `/signing/view/` are logged by route. A test captures the logs of a whole signing and looks for
  them.

### 7.3 Data

One migration, numbered at merge time:

- `recipient`: `auth_version`, `link_version`, delivery and signing address, browser,
  disclosure acceptance, decline reason, failed codes, locked until, signed hash
- `signing_link`, `recipient_view`, `signing_session`: hashes and times
- `signing_value`: saved values, deleted at the finish
- `adopted_signature`: as SP1 design §4
- `email_outbox`: recipient or sender, kind, status; no token. The text is
  made when the mail is sent, from the data as it is then.
- `audit_event.actor_kind`

Links, views, sessions, values, adoptions and mails to a recipient refer to the
recipient's GUID, and mails to the sender to the envelope, each with
`ON DELETE CASCADE`. The account always comes from the envelope. The audit trail
refers to nothing: it keeps the GUID and name as they were.

A periodic job deletes expired sessions, views and links.

### 7.4 Mail (D-0153)

| Mail | To | When |
|---|---|---|
| Invitation | a recipient who can act and has no `clientUserId` | their turn comes; their address changes or their `clientUserId` is removed while it is their turn; a resend |
| Declined | the sender, and invited recipients who haven't declined | on a decline |
| Voided | invited recipients | on a void |

- The outbox row and its job are written in the transaction of the change. The
  worker sends, with the job queue's retries. At-least-once delivery means a
  mail can come twice.
- Before sending, the worker checks that the mail still applies. An invitation
  for a voided envelope is dropped.
- When the retries run out, it logs a warning and adds an audit event, once. A
  worker that dies on the last try can't do that, so the hourly clean-up does it
  for mails whose job has failed.
- Carbon copies get mail at completion (1.6), not before.
- The subject and body come from the recipient's `emailNotification`, else from
  the envelope. Original HTML and plain-text templates; every value is escaped
  in HTML, and line breaks are refused in headers.
- Decline reasons go to the sender only.

Configuration, `email`: `driver` (`smtp` or `log`), `from`, host, port, `tls`
(`starttls` or `implicit`), user, password. Plain SMTP is allowed only to a
loopback address. `log` writes `.eml` files that only the owner may read, since
they hold working links, and is the default in dev mode;
outside it, `serve` refuses to start without a chosen driver.

### 7.5 Accessibility

axe finds only some failures, so these are requirements with tests of their
own:

- **Documents can be read without seeing them.** A page image is an image of
  text. Each page also has its text, extracted by `signxline-pdf`, for screen
  readers and as a visible "Text of this page". For a page without text, such
  as a scan, signxline can't supply it. The overview then says so before
  Continue, names the pages, and points to the sender (Help) and to Decline.
- The whole path works by keyboard, also adoption, with visible focus that the
  bar never covers.
- Every target is at least 24×24 CSS pixels, though a checkbox on a phone-sized
  page is drawn smaller.
- A step change moves the focus and is announced. Errors name the field.
- A warning comes 2 minutes before the timeout, with a way to stay.
- Usable at 400 % zoom and 320 CSS pixels wide; simple mode is the way there.
  Reduced motion is respected.

### 7.6 Audit events

| Event | Actor |
|---|---|
| `view_created` | the API's user |
| `link_opened`, `view_opened`, `access_code_accepted`, `access_code_failed`, `recipient_locked`, `disclosure_accepted` | recipient |
| `delivered`, `completed`, `declined` (the core's names) | recipient |
| `signature_adopted`, with the method, written with `completed` | recipient |
| `mail_sent`, `mail_failed` | system |

Values are not in the trail, only their hash, and a decline's reason is left out, since events outlive a purge (D-0137).

## 8. Testing

- **Core:** §4.1 with sequential, parallel, certified and carbon-copy
  recipients, and with recipients added or removed; decline from `sent`; the
  value rules.
- **Store:** both databases; parallel wrong codes; one-time views opened twice
  at once; finish against void.
- **HTTP:** every step out of order; the matching and refusals of §5.2;
  cookies, CSP and `Origin`; the contract check for the view; isolation.
- **Mail:** a test SMTP server for TLS, retries and a stop between commit and
  send; escaping and header injection.
- **Browser:** Playwright on 390×844 and a desktop size, in Chromium, WebKit
  and Firefox: email, embedded, framed from another site, access code, both
  modes, all three kinds of adoption, decline, finish later and return,
  timeout. axe on every screen.
- **Budget:** a size check on each build, and Lighthouse with §1.1's profile.
- **By hand, before the merge:** one signing with VoiceOver on iOS and one with
  TalkBack on Android, noted in the pull request.

A CI workflow runs the browser and budget checks when the app or the signing
API changes, with a read-only token and no secrets.

## 9. Dependencies

- Rust: `lettre` (MIT) for SMTP, with rustls. Others only as the plan names
  them.
- JavaScript: Vue, Vite, TypeScript and Vitest as in `apps/desktop`; for tests
  only, Playwright (Apache-2.0) and axe-core (MPL-2.0, which `CLEAN_ROOM.md`
  allows).
- Three OFL script fonts, listed in `NOTICE`.

## 10. Decisions to log

| ID | Decision |
|---|---|
| D-0150 | `delivered` means all who can act have opened it (§4.1) |
| D-0151 | Recipient view: matching, refusals, ignored fields, events (§5.2) |
| D-0152 | Access codes: lock, limits, no case (§5.4); amends D-0134 |
| D-0153 | Which mails are sent, and when (§7.4) |
| D-0154 | `RECIPIENT_UPDATE_FAILED` for recipients who acted (§4.3); amends D-0006 |
| D-0155 | Framed sessions use `SameSite=None; Partitioned` (§5.3) |
| D-0156 | The envelope waits for `Finalize` (§4.4) |

The same pull request updates SP1 design §6.1 and §9.1, the matrix and the
README.

## 11. To settle when Plan 1.4b merges

- the tab table and types, and where the final values go (§6.4, §6.6)
- page images, page text and their internal calls (§6.2, §7.5)
- a render-worker request that rewrites a PNG (§6.5)

If Plan 1.7 has merged first, this plan also raises
`recipient-authenticationfailed` on a wrong code. Otherwise 1.7 does.

## 12. Delivery

One pull request, `Closes #7`, in commits that each build and pass the checks:
the budget measurement; core rules; migration and store; mail; sessions and
signing API; recipient view; the app; browser tests and CI; documents.

## 13. Left to the builder

Visual design within WCAG 2.2 AA, component structure, drawing smoothing,
background removal, the choice of fonts, table details, retry counts and the
wording of screens and mails. The maintainer reviews the default disclosure
text before 1.0 (roadmap §9.1).
