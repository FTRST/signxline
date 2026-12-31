# signxline — Members, groups and shared access in the console

Proposed 2026-12-31 for [issue #114](https://github.com/occupysaas/signxline/issues/114),
a follow-up of [Plan 3.2](2026-12-29-signxline-plan-3.2-users-permissions-design.md). One pull
request. The rules are decisions D-0320 to D-0328 and don't change.

## 1. Purpose

An admin manages the people of an account without an API client:

- sees the members, invites one, sends an invitation again, closes a membership and opens it
  again
- chooses a member's profile and groups
- makes, renames and deletes groups, and chooses a group's profile
- sees who may act for whom, and ends it

Everything here is our own page. It isn't modelled on a page of DocuSign's, and none was
looked at.

**Out of scope:** making or changing permission profiles, giving somebody shared access,
inviting many people at once, an access code for an invitation, and a member's own name.
The API has all of these.

## 2. Who sees it

Only a person with the right Admin in the chosen account, signed in to the console itself. A
visit that an API client opened (`/console/visit/…`) never has the page, as with brands.

**A viewer** sees what they see today, their envelopes to read, and no new link. The same goes
for a sender. They get `403` `USER_LACKS_PERMISSIONS` from the addresses below. A page that
only shows names would need a reason of its own, and there is none yet.

The session answer has the right `members` for an admin. The page shows a link "Manage people"
beside "Manage brands".

An account that is suspended can be read, and what the REST API refuses then is refused here
too.

## 3. One set of rules

The console calls the code of the REST operations, not a copy: `users::handle`,
`groups::write` and `authorizations::handle` are each split into the part that reads the HTTP
request and a part that works in a transaction which the caller has opened, with the lock and
the rights that it holds. Both the REST handler and the console call the second part. So the
last admin, the seats, the mails per hour, the audit entries, the end of console visits and of
authorizations are the same in both.

The REST answers don't change. The existing REST tests are the proof, and stay as they are.

## 4. Addresses

Below `/console/api`, with the session's cookie and its `X-CSRF` rule, like brands. Reads and
writes are recorded in the console's access log as `members`.

| Address | Does |
|---|---|
| `GET /members?search=&status=&offset=` | 50 members, by name, with the total |
| `POST /members` | invites one: `name`, `email`, `profile`, `groups` |
| `PATCH /members/{id}` | sets `profile` and `groups` together |
| `POST /members/{id}/resend` | sends the invitation again; the old link ends |
| `POST /members/{id}/close`, `POST /members/{id}/reopen` | ends or opens the membership |
| `GET /groups` | all groups with their number of members and their profile, and all profiles with ID, name and whether it is an admin's |
| `POST /groups`, `PATCH /groups/{id}`, `DELETE /groups/{id}` | `name` and `profile` |
| `GET /grants?offset=` | 50 authorizations of the account: principal and agent (ID, name, address), permission, start, end |
| `DELETE /grants/{id}` | ends one |

- A member has `id`, `name`, `email`, `status`, `profile`, `groups` (the account's own only),
  `admin`, `self` and `revision`. An open invitation shows the profile and groups that it will
  give, which the REST answer leaves out. `search` looks in the name and the address.
- A group has `id`, `name`, `kind`, `profile`, `members` and `revision`.
- Unknown properties are refused.
- **Two admins at once.** Each change of something that exists needs `If-Match` with the
  revision that the page was shown. The revision covers what the page can change and the
  status. If it is another one, or the thing is gone, the answer is `412` and nothing changes.
  It is compared under the rights lock.
- **Errors** say which rule refused, so that the page can say it in words:

| Reason | When |
|---|---|
| `last-admin` | the last active admin would be closed or lose the profile |
| `known` | the address already belongs to this account, closed or not |
| `seats` | the account has no place left |
| `mails` | too many invitations in an hour |
| `suspended` | the account is suspended |
| `disabled` | the operator disabled this person on the server |
| `name-taken` | another group has the name |
| `admin-group` | a group can't have an admin's profile |
| `invalid` | anything else that the rules refuse |

  They are in the body as `reason`, only at the console's addresses. The invitation of an
  address that this server knows from another account answers like any other (D-0324).
- `GET /grants` lists the whole account, which the REST API can only do for each principal. It
  shows grants that have ended or not begun too, with their dates.

## 5. The page

Three parts under one heading, "People", "Groups" and "Shared access", as links in the page. It
follows `Brands.vue`: one component for each part, plain forms, the
same status line, focus and error rules, and it works at 320 pixels and by keyboard alone.

- **People:** search, a choice of status, the list, "Invite". A row shows name, address, status in
  words, profile and groups. Opening one shows the form for profile and groups and the buttons
  that its status allows: "Send again" and "Close" for an invitation, "Close" for an active
  member, "Open again" for a closed one, and none for a disabled one, with the reason.
- After an invitation, the page says that a mail was queued. On a server without mail it says
  that the operator can make the link with `signxline user activate`. The session answer tells
  which.
- **Closing asks first**, and says what ends: signing in to this account and shared access from and
  to the person. It also says that envelopes already sent go on. Somebody who closes themselves or
  takes their own admin right away is told that they lose this page.
- If the admin loses the right while the page is open, the next answer is `403`. The page
  goes back to the envelopes and asks for the session again.
- **Groups:** a name and a profile. "Everyone" has a profile only. "Administrators" can't be
  changed. An admin's profile isn't offered. Deleting asks first and says that its members lose the
  rights that only the group gave.
- **Shared access:** who acts for whom, what they may do in words, from when to when, and
  "End", which asks first.
- Unsaved changes of an open form are asked about before they are dropped, as with brands.
- Names and addresses go through `visible` and `<bdi>`, like everywhere.

## 6. Tests

- **Server, on both databases:** each address as admin, sender, viewer, in a visit, without the CSRF
  value and for an ID of another account; each reason of §4; a stale revision for each change;
  two admins who close each other at the same time leave one; the audit entries are those of
  the REST API; the dispatcher's table of denied cells has the new operation.
- **Page:** unit tests of the three parts, and browser tests in Chromium and Firefox of one way through:
  invite, change profile and groups, close, open again, a group, the end of a grant; and the
  accessibility check of each part.
- The page's size budget may grow by what this needs, and the pull request says by how much.

## 7. Documents

The console's guide gets a section. `docs/compat/decisions.md` gets one entry: the page is ours,
only admins see it, and a viewer's page doesn't change. No migration.
