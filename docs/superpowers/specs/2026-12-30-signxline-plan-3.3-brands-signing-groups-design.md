# signxline — Plan 3.3 Design for brands and signing groups

Date: 2026-12-30. Issue [#19](https://github.com/occupysaas/signxline/issues/19). The work
lands in one pull request. Decisions D-0330 to D-0339.

## 1. Purpose

An organisation can put its own name, logo, colours and links on the mails and the signing
page, and can send an envelope to a team of which any one member signs.

*Done when:* a brand applies to an envelope and to a template, a signing group can be a
recipient, and the `code-examples-*` scenarios 28, 29 and 30 pass.

## 2. Sources

Facts below marked **(doc)** are from the public developer reference (`accountbrands`,
`signinggroups`), the published API specification, or the public developer blog posts on
brand colours, brand mails and "requesting a signature from a signing group". The MIT
examples 28 to 30 show the calls. Everything else is **our choice**, because the pages we
read don't say.

*Provenance.* During the research one thread of the public community forum was read, about
who holds a group's envelope. The forum isn't among the sources that `CLEAN_ROOM.md` permits, so
nothing here rests on it. Who holds an envelope (§4.3) is our own design, for the reason given
there.

There is no published example for signing groups, so our own conformance test covers them
through the Node SDK.

## 3. Brands

### 3.1 Operations

| Operation | Here |
|---|---|
| `Brands_GetBrands`, `Brands_PostBrands`, `Brands_DeleteBrands` | Yes |
| `Brand_GetBrand`, `Brand_PutBrand`, `Brand_DeleteBrand` | Yes. `replace_brand=true` takes XML (doc) and is refused |
| `BrandLogo_GetBrandLogoByType`, `…Put…`, `…Delete…` | Yes |
| `BrandResources_*`, `BrandExport_GetBrandExportFile` | `NOT_IMPLEMENTED_IN_THIS_RELEASE`: the files replace DocuSign's own texts, which we don't have |
| `Brands_GetGroupBrands`, `…Put…`, `…Delete…` | `NOT_IMPLEMENTED_IN_THIS_RELEASE`; a follow-up ticket |

Any member may read brands, since a sender chooses one. Only an administrator writes. The
account settings `canSelfBrandSign` and `canSelfBrandSend` are shown, `true` by default, and
enforced: writing needs either one (doc). Reading needs neither, so that turning them
off doesn't break a sender's list (our choice).

`POST` takes one brand (doc) and answers `201` with `brands` holding the new one, and the two
defaults (doc). At most 100 brands per account. A name is required, unique in the
account without regard to case, and has at most 100 characters.

### 3.2 What a brand holds

| Property | Rule |
|---|---|
| `brandName`, `brandCompany`, `isOverridingCompanyName` | With the flag and a company, mails and signing page name that company instead of the account |
| `colors` | `headerBackground`, `headerText`, `buttonPrimaryBackground`, `buttonPrimaryText` (doc), each `#rrggbb` or `#rgb`. Another name or value is an error. `originalValue` is ignored |
| `logos` | An object with the read-only URIs `primary`, `secondary` and `email`, shown with `include_logos=true`. The same words are the `logoType` in the logo operations' path (doc) |
| `landingPages`, `links` | Shown with `include_external_references=true` (doc) |
| `isSigningDefault`, `isSendingDefault` | The lists show them as `recipientBrandIdDefault` and `senderBrandIdDefault` (doc). They make it the account's default; the former default stops being it in the same transaction. `false` on the default leaves the account without one |
| `defaultBrandLanguage`, `brandLanguages` | Stored and returned. Without effect: the page and the mails are in English only |
| `emailContent` | Deprecated (doc): refused unless empty |

`PUT` changes what it sends. A list that is sent replaces the whole list.

**Colours that can't be read.** If text and background of a pair have a contrast below 4.5,
the text is shown in black or white, whichever contrasts more. What the caller stored stays
stored. So a brand can't make the page fail WCAG.

**Logos.** PNG, JPEG or GIF, at most 300 KB and 4,000 pixels a side. The first bytes and the
dimensions decide, not the `Content-Type`. SVG is refused, because it can hold scripts. A
logo is an encrypted blob like a document. It is served with its found type and
`nosniff`.

**Landing pages.** Names as the reference lists them: *Signing Completed*, *Viewed Exit*,
*Finish Later*, *Decline*, *Session Timeout*, *Authentication Failure*, without regard to
case and spaces. Values are `https` addresses. They count only for someone who came by a
mailed link; with a recipient view the caller's `returnUrl` wins. A host's or guest's
session never uses them, since the device goes back to the host. A session that timed out
is told so first, as now, and gets a link to the page instead of being sent away.

**Links.** `aboutDocusign` and `closeButton` (doc). `https` and `mailto` only. The first is
shown at the foot of the signing page with the brand's own `linkText`; the second on the
last page. Without a text, `showLink` or an address nothing is shown.

The server picks the landing page and sends only that one address, so none is told before
its event. *Authentication Failure* is the event of a locked access code, not of one wrong
code. *Session Timeout* comes in a field of its own that the page shows as a link and never
follows by itself.

### 3.3 Which brand an envelope has

1. The `brandId` of the request.
2. The `brandId` of the template. With several templates, the first in the order in which
   they apply that has one.
3. The account's signing default.
4. None: signxline's own look.

Rules 1 to 3 are decided when the envelope is created, and `GET` then shows its `brandId`.
A draft can change it. The specification advises sending `brandId` along with a branded
template to be sure (doc); taking the template's own is our choice and agrees with that.

- A `brandId` the account doesn't have is `400` `INVALID_REQUEST_PARAMETER` with the field
  named. Until now any value was ignored, so this is noted as a change.
- `brandLock=true` on a template or draft: a request that names another brand is refused.
  Locks are looked at before the order above. Two templates locked to different brands
  can't be used together. A lock without a brand locks nothing.
- A brand is a reference, so changing it changes every envelope that uses it (doc: a
  brand's settings apply to all envelopes that use it). Deleting it leaves its envelopes
  with signxline's own look. Finished documents and certificates never show a brand.
- A bulk copy takes its brand from its envelope or template, as it takes everything else.

The *sending* default is stored and returned. The console doesn't show it.

### 3.4 Where it shows

- **Mails to recipients:** a header in the brand's colours with the logo (`email`, else
  `primary`) and the name, and the button's colours. The logo goes inside the mail, not as
  an address on our server, so opening a mail tells nobody anything. The plain text
  gets the company's name only.
- **Signing page:** header with the `primary` logo and the name, main button, links, landing
  pages. The dark mode keeps the brand's four colours; everything else stays the page's own.
- **Disclosure:** `useBrand` is stored. If `true`, the brand's `brandCompany` is named if it
  has one (doc), whatever `isOverridingCompanyName` says; that flag is about mails and the
  page's header. With a brand's company the recorded hash covers language, company and text.
  Without one it stays the hash of the text, so old records keep their meaning. Accepting
  sends back the hash of what was shown; if it is another one by then, the disclosure is
  shown again. The accepted company is kept with the acceptance.
- The mail's sender address and the words of mails don't change.

The brand is told only to someone whose session is past the access code, except its look
(name, logo, colours), which the first page needs. It says no more than the mail did.

## 4. Signing groups

### 4.1 Operations

All nine: `SigningGroups_Get/Post/Put/DeleteSigningGroups`,
`SigningGroups_Get/PutSigningGroup`, `SigningGroups_Get/Put/DeleteSigningGroupUsers`.

- Administrators create and change groups; every member may read and use them (doc).
- 50 groups and 50 members per group (doc). `sharedSigningGroup` is the only type (doc); the
  list can be asked for the other two and is then empty.
- IDs are short positive integers as strings, unique on the server (doc: "a short number").
- A name is required, unique without regard to case, at most 100 characters.
- A member is a name (up to 100 characters, doc) and an address. Members needn't have an
  account here. An address is in a group once; adding it again changes the name.
- Requests with several groups or users give each its own result with `errorDetails`.
- `PUT` of one group with `users` adds those members (doc) and removes none.
- The settings `allowSigningGroups` (default `true`), `maximumSigningGroups` and
  `maximumUsersPerSigningGroup` are shown. Only the first can be set. Off, it refuses new
  uses; envelopes that are out go on.
- `groupEmail` is stored and returned but gets no mail (§4.4).

### 4.2 As a recipient

`signingGroupId` on a signer, a carbon copy or a certified delivery, in envelopes, templates
and `templateRoles`. `name` is optional and defaults to the group's (the blog sends it,
doc). `email` must be empty or missing.

- With `clientUserId` it is an error (doc). So there is no recipient view for a group.
- An access code is allowed; all members use the same one.
- Refused with it: an in-person signer (doc), a conditional recipient, bulk copies (allowed since #132, see D-0335), and
  naming the same group twice in one routing order.
- An unknown group, one of another account, and an empty group at sending are errors that
  name the field.
- `signingGroupName` and `signingGroupUsers` in a request are ignored. §4.5 says what an
  answer shows.
- `PUT` with another `signingGroupId` switches the group (doc) where a new address would be
  allowed for a person: not once the recipient is completed or has declined. It counts as a
  new person: links, sessions and unfinished work end, and the new group is invited. Two
  groups are compared by ID, never by their name.
- A group fills a role like a name and an address do, wherever these are asked for: at
  sending, in template roles, in workflow steps and in the console's review.

### 4.3 Who holds it

Any member can open and sign, and one signature is enough (doc). While one of them has it
open, the others can't. This is our choice: a recipient has one set of values, one
acceptance of the disclosure and one signature, and two people filling them at once would
mix what each of them agreed to. Our sessions already end with *Finish Later* and when idle,
so a hold needs no end of its own.

Each member gets a link of their own, so the server knows who comes without asking.

**The hold.** A group recipient has a holder (a member) and a **hold number** that only grows.
A session that was let in carries the number it was let in with. It *counts* while

- its number is the recipient's, and its `auth_version` too,
- its holder is still a member, and
- it is not ended, idle too long, or read-only.

The recipient is **held** while at least one session counts. One member can have several
sessions with the same number: a second tab joins the hold, and leaving one tab doesn't end
the other. Nothing runs when a hold lapses; the next transaction on the envelope sees that no
session counts.

**Getting in** is one step, under the locks of §5: at opening without an access code, else in
the transaction that settles the right code, never in the one that begins the check. A
session before its code holds nothing and extends nothing.

| The recipient is | Then |
|---|---|
| held by the same member | the session gets the present number |
| not held, last holder the same member | the same; their unfinished work is still there |
| not held, last holder someone else or nobody | number + 1, the new holder is written, and the former's unfinished work is deleted: values, signature, disclosure |
| held by another member | the session stays outside and shows "someone of your group is working on it", not who. It can try again, without the code if that was right |

**Every read and write** of a member's session checks that it counts, inside its own
transaction: overview, page, disclosure, saved values, signature, finish, decline. A request
that was prepared before a take-over fails as `session_over`. So one person's work never
becomes another's.

**Ends of a hold.** *Finish Later*, the idle time, and the end of membership. A change by the
sender that raises `auth_version` ends the sessions as for a person; links stay valid unless
`link_version` goes up as well. `resend` ends nothing.

**After signing, declining or receiving** the acting member is fixed for good, and nobody can
get in to act. A certified delivery's session becomes read-only as today and may go on
reading; it holds nothing. The others' links say that there is nothing left to do.

Taking or giving back a hold is never a correction of the recipient: it changes neither
version, writes no mail and leaves the sender's own fields alone.

**Membership counts when it is used.** A removed member's links, sessions and downloads stop
working at once. A new member can be reached with `resend`. A renamed member keeps their
links; a new address is a new member. Deleting a group that an unfinished recipient of an
open envelope needs, and removing its last member then, are refused. Drafts and planned
sends don't block it; sending one then fails, and a planned one goes back to a draft with the
mail that exists for this.

This is our choice; the pages we read don't say. The alternative, copying the members at
sending, would let someone sign who left the company meanwhile.

### 4.4 Mails

All members are written to at the same time (doc). Which mail exists for which recipient
stays as it is:

| Mail | To a group |
|---|---|
| Invitation, reminder, warning | every member who may still act, each with their own link; not for carbon copies, which have none today either |
| Void | every member who was invited; no link |
| Declined | every invited member but the one who declined; no link |
| Completed | every member at that moment, each with their own download link; carbon copies too |

- Everything that is kept for each recipient's mails today is kept for each *recipient and
  member*: whether they were invited, the address check, and dropping queued mails. For a
  person nothing changes.
- A group recipient has one plan of reminders. When one is due, a mail for each present
  member is queued and the plan moves on once, in one transaction. A mail is unique by
  recipient, member, kind, generation and occurrence.
- A mail to a removed member is dropped when its turn comes. One that the mail server is
  being given at that moment may still arrive; its link no longer works.
- Someone who joins after completion gets no link to it.

`groupEmail` gets none, although the reference says it can reach all members at once. A
link in a shared mailbox can't tell who signs, and we won't ask someone to pick their name
from a list. The compatibility page says so.

### 4.5 What the records say

The recipient's own `name` and `email` columns stay the sender's: the name they gave or the
group's, and no address. The holder's are separate. From both comes one **effective person**,
and all code that shows or prints a recipient asks for that:

| | `name` | `email` |
|---|---|---|
| Before anyone got in, and once a hold has lapsed | the sender's name, else the group's | empty |
| Held | the holder's | the holder's |
| Completed or declined | the acting member's, for good | theirs, for good |
| A carbon copy | the sender's name, else the group's | empty |

- Name and address fields, the signature, the finished document and the certificate use the
  effective person. The certificate adds "for *group*".
- `signingGroupId` and `signingGroupName` are always shown for a group recipient.
  `signingGroupUsers` shows the present members, and after the envelope is over those at that
  moment, kept as a copy. A renamed or deleted group changes nothing in a finished envelope.
- Who did something in the trail is the member of the link or session, never the displayed
  name: someone who opens the page while another holds it is recorded as themselves. The
  trail has the group at sending, each opening, taking and giving back, and who signed (doc:
  history and certificate say that it went to a group and which members viewed and signed).
  That a hold lapsed is recorded by the next transaction that notices.
- Connect messages carry the group's fields like `GET`.

## 5. Data

One migration, numbered at merge, for both databases.

- `brand`: ID, account, name, company, flags, languages, colours, pages and links as JSON,
  three logo blobs with type, created and modified. The two defaults are columns of
  `account`, set to null when the brand goes.
- `envelope` gets `brand_id` (null when the brand goes) and `brand_lock`. It covers templates,
  which are rows of the same table.
- `signing_group` and `signing_group_member`. A member has an ID of its own that is never
  used again.
- `recipient` gets the group's ID and its name as copied, the hold number, the holder's member
  ID, name and address, and at the end the copy of the members.
- `signing_link`, `signing_session`, `email_outbox`, `download_link`, `download_session` and the grant
  that lets a signer fetch their own copy after finishing get the member; `signing_session`
  also the hold number. Each check of one of them joins the member's row, so there is no second
  list to keep right. A download checks again in the transaction that serves the file.

**Locks.** The order is: account rights, bulk copy, envelope, recipient, member, the rest.

- After the envelope and recipient, lock only the member the transaction acts for or
  serves, `FOR SHARE` until commit. Read lists and queue mail without locking members.
  Skip an address that has gone. Delivery checks membership again.
- Changing a group takes the rights lock `FOR UPDATE` and locks member rows. It reads whether
  open envelopes need the group **without locking them**, and never writes to an envelope,
  recipient or trail. So nobody waits in a circle. A removal waits for a signature that is
  being committed and counts for the next request.
- Whoever sends, resends or corrects holds the shared rights lock already, so a group can't
  change under them. A planned send (`timers.rs`) takes it before its envelope, as
  Plan 3.2 orders. A signer doesn't take it: finishing can make another recipient's turn come,
  and that turn's members are read without a lock. If they are all gone
  at that moment, which the refusals of §4.3 prevent, the turn stands and `resend` reaches
  whoever is added.

An older server doesn't know a group recipient and would mail an empty address. So the
migration says `-- oldest-server: this`, as for Plan 3.2. The blob clean-up learns the logo
columns before any logo is stored.

## 6. Tests

By rule, on both databases:

- **Brands:** the three published calls as the examples send them; defaults change hands
  under two writers; the order of §3.3 in all its steps; lock; another account's ID; deletion
  with open and finished envelopes; colours of low contrast; a logo with a wrong type, too
  large, SVG, cut off; `javascript:` and `http:` addresses; landing page against `returnUrl`;
  a name with markup in mail and page; the disclosure's hash.
- **Groups:** limits, results for each entry, rights; every refusal of §4.2; two members at
  once; one member in two tabs, one of them left; a request prepared before a take-over; a code
  whose check ends after someone else got in or after the member was removed; a hold that
  lapses, is given back, is taken over (nothing of the first is left:
  values, signature, disclosure); a wrong code doesn't hold; removal before opening, while
  open, while signing; a sender's correction while held; group switch; copies; reminders;
  each kind of mail by §4.4, each reminder once for each member; completion and downloads,
  also with a cookie from before the removal; removal against finishing on PostgreSQL in both
  orders; certificate and trail; templates, also as the last role.
- **Page:** a brand and the "someone else is working on it" page in all sizes, with axe, in
  light and dark.
- **Clients:** examples 28, 29 and 30 in each language, and our own group test.

## 7. Decisions

| ID | About |
|---|---|
| D-0330 | Which brand operations and properties exist; resource files refused |
| D-0331 | Which brand an envelope has; unknown IDs refused; `brandLock` |
| D-0332 | Colours: contrast is kept |
| D-0333 | Logos: formats, limits, inside the mail |
| D-0334 | Landing pages and links |
| D-0335 | A group as a recipient, and what is refused with it |
| D-0336 | Who holds the envelope, and what happens to unfinished work |
| D-0337 | Membership counts when used; a group in use stays |
| D-0338 | Mails to groups; `groupEmail` gets none |
| D-0339 | Names in answers, trail and certificate |

## 8. Choices for the maintainer

Built as recommended here, and easy to change later:

1. Membership counts at the moment of use, not at sending (§4.3).
2. The other members aren't told who has the documents open (§4.3).
3. `groupEmail` gets no mail (§4.4).
4. Deleting a group that an open envelope needs is refused (§4.3).
5. A deleted brand leaves its open envelopes without one, not with the default (§3.3).
6. One member at a time has the documents open (§4.3).

## 9. Overlap

- **#121 (Plan 3.1)** and **#124 (Plan 2.4)** add migrations and touch the signing page and
  `store/{postgres,sqlite}`. This branch merges `main` after each.
- **Plan 3.6 (#22)** adds audit operations and will list the events of §4.5.
- Follow-up tickets: brands for user groups; the sending brand in the console; groups in
  bulk copies.
