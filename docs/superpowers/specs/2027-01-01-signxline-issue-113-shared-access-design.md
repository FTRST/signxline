# Issue #113: sharing single envelopes, and the Sign permission

Agreed, 2027-01-02. The maintainer confirmed the claim on #113 and answered the four
questions of the first draft on 2027-01-02 08:15 UTC; §10 records his answers, and each is
written into the section it changes. The choices still marked "ours" are the builder's and
the decisions below record them.

Sources: signxline main at `4e7477c2`; the pinned MIT file `esignature.rest.swagger-v2.1.json`
(`api/.cache/`); read on 2027-01-01 under `https://developers.docusign.com/docs/esign-rest-api/`:
`esign101/concepts/envelopes/share-access-to-mailbox-or-envelopes` ("the sharing page"),
`reference/envelopes/envelopeshares` and its method pages. None of the pinned
`code-examples-*` repositories (node 079c5eb2, python 1795aa63, java e9aa39ed, csharp
523695c8) calls the envelope share operations; example 43 uses authorizations only. No
DocuSign account, web app, signing page or email was observed.

## 1. Purpose

Plan 3.2 lets a member give another member access to *all* their envelopes (authorizations,
D-0326). D-0327 left out two published forms of sharing. #113 asks that each is built with
tests on both databases, or recorded as a decision not to build it.

- **Done when:** a sender or an admin can share one envelope with up to 100 active members of
  the same account, as View, Edit or Manage. The member works on that envelope, and only that
  one, with `use_sharing=true`, and lists what is shared with them. Shares can be changed and
  removed. Every step is in the envelope's history. `Sign` has a recorded decision (§8).
- **Out of scope:** the recipient shared view (`Views_PostEnvelopeRecipientSharedView`, a
  different feature), templates, the legacy `SharedAccess_*` operations (D-0327 stays), the
  console.
- **Failure would be:** a share that reaches a second envelope, outlives its removal or the
  member's membership by more than the request in flight, or gives more than its level.

## 2. Operations

Paths below `/restapi/v2.1/accounts/{accountId}`. All eight are in the pinned file. None has a
description there, so the rules come from the sharing page and the method pages.

| Operation | Method and path | Body |
|---|---|---|
| `EnvelopesShares_PostEnvelopesShares` | POST `/envelopes/{envelopeId}/shares` | `envelopesSharesRequest` |
| `EnvelopesShares_PutEnvelopesShares` | PUT `/envelopes/{envelopeId}/shares` | `envelopesSharesRequest` |
| `EnvelopesShares_DeleteEnvelopesShares` | DELETE `/envelopes/{envelopeId}/shares` | `envelopesSharesRequest` |
| `EnvelopesShares_GetEnvelopesShares` | GET `/envelopes/{envelopeId}/shares` | – |
| `EnvelopesShares_GetEnvelopesShare` | GET `/envelopes/{envelopeId}/shares/{shareId}` | – |
| `EnvelopesShares_PutEnvelopesShare` | PUT `/envelopes/{envelopeId}/shares/{shareId}` | `envelopesSharePermissionRequest` |
| `EnvelopesShares_DeleteEnvelopesShare` | DELETE `/envelopes/{envelopeId}/shares/{shareId}` | – |
| `SharedEnvelopesList_GetSharedEnvelopes` | GET `/envelopes/shared` | query `count`, `from_date`, `to_date`, `include`, `order`, `order_by`, `search_text`, `start_position`, `status` |

**Who.** From the sharing page: only the envelope's sender or an admin creates, changes or
removes shares, and reads an envelope's shares. An agent acting for the sender with `Send`
(D-0326) counts as the sender. `Manage` and `Edit` agents may read the shares but not change
them (ours). A member who only holds a share never sees the envelope's other shares (ours).

## 3. A share

| Field | Rule |
|---|---|
| `agentUser.userId` | Required. An active member of this account, not the envelope's sender, not an invitation awaiting acceptance (sharing page). Otherwise that entry fails with `USER_NOT_FOUND`, as in D-0326. |
| `agentUser.accountId` | Optional. If given, it must be this account, else `USER_NOT_FOUND` (ours). |
| `agentUser.email`, `name` | Ignored in requests, filled in answers. An entry without `userId` fails with `INVALID_REQUEST_PARAMETER` (ours: no lookup by address). |
| `permission` | `view`, `edit` or `manage`, any case (the page's example sends `view`), answered in lower case. Anything else, `sign` included, fails the entry with `INVALID_REQUEST_PARAMETER` (ours). |
| `customMessage` | Optional, at most 1,000 characters (ours). Goes into the mail to the member as plain text. |
| `shareId` | A GUID we make (ours). Ignored in POST. In PUT and DELETE of the list it names the share; without it the share is found by `agentUser.userId`. |

**Levels** (sharing page):

| Level | May |
|---|---|
| `view` | read the envelope, its documents, recipients, tabs, form data and history; download |
| `edit` | the same, and correct, resend and void |
| `manage` | the same, and change and send a draft |

These are the actions of D-0326's permissions Manage, Edit and Send, so a share resolves to
one of them: `view` to Manage, `edit` to Edit, `manage` to Send. Our differences: deleting a
draft and moving the envelope between folders stay with the sender, because folders belong to
a user and no share level names the delete. As D-0326 asks of agents, the member needs their
own Send right for `edit` and `manage`.

**Limits** (sharing page): 100 entries a request, 100 members an envelope. A POST for a member
who already has a share updates its level and message (ours), so a retried POST is harmless.

**Mail** (maintainer, 2027-01-02): the member gets a mail only when a share is created, or when
its level goes up (`view` < `edit` < `manage`). A repeated POST or a PUT that keeps or lowers
the level, or only changes the message, sends none. Otherwise a client that retries, or a
member with the right to send, could fill somebody's mailbox. The mail is queued in the
transaction that writes the share, so a rolled-back request sends nothing.
Each entry succeeds or fails alone, like D-0326's batches, and the answer lists the entries in
request order. POST answers `201` (method page), the rest `200`.

Drafts and every later status can be shared (the list's `status` filter names draft,
completed, declined and voided). Templates can't: to these operations a template ID is an
unknown envelope (D-0329).

## 4. Working on a shared envelope

The member adds `use_sharing=true` to each request (sharing page). The rest is ours:

- Without it, a share gives nothing: the envelope stays unknown (`404`
  `ENVELOPE_DOES_NOT_EXIST`, D-0130). Clients that don't know about shares see what they saw
  before.
- With it, the guard looks up the signed-in member's share of the envelope in the path and
  builds the viewer as for an agent: *actor* the member, *owner* the envelope's sender,
  permission from §3. The viewer is also **bound to that envelope**: `Viewer` gets an optional
  envelope ID, and every store call with another envelope ID answers "unknown". That is the
  one new rule the store enforces.
- `use_sharing` together with `X-DocuSign-Act-On-Behalf` is refused with
  `INVALID_REQUEST_PARAMETER`: two owners in one request.
- `use_sharing` on an operation without an envelope in its path (lists, templates, bulk,
  views, settings) is refused as the act-on-behalf header is today (D-0326).
  `GET /envelopes/shared` needs no parameter.
- A share below the operation's level answers `403` `USER_LACKS_PERMISSIONS`. A missing or
  removed share answers `404`, the same as an envelope that doesn't exist.
- The share and the member's membership are read with the rights and checked again under the
  lock before a commit, like grants (D-0326). Removing a share, closing the membership or
  deleting the envelope ends access from the next request on.
- **The sender leaves** (maintainer, 2027-01-02): shares are treated as D-0326 treats a grant
  whose principal is closed. Closing the membership of an envelope's sender deletes every
  share of that sender's envelopes, in the same transaction as the grants, and the members
  lose access from the next request on. Reopening the membership doesn't bring them back. The
  membership of the admin who created a share doesn't matter: a share belongs to the envelope,
  so closing that admin leaves it.
- History, certificate and Connect name the member as the actor: "*member* (shared by
  *sender*)". Mails to recipients still come from the sender, as for agents.
- Signing, sender and correct views stay out for shares, as they do for agents (D-0326).

## 5. The shared list

`GET /envelopes/shared` lists the envelopes shared with the caller, the latest share change
first. From the method page: `order` is desc by default, `order_by` may only be
`lastModifiedDateTime`, and `count` runs 1 to 100 with 50 by default. Also:

- `start_position` counts from 0.
- `from_date` and `to_date` filter on the share's last change (the method page says "envelope
  sharing requests").
- `search_text` matches the subject, as a substring in any case. The method page says
  subjects. The sharing page also names sender and recipients, which we leave out (ours).
- `status` is a comma list of envelope statuses (ours: any status, not only the four named).
- `include` takes `recipients`, `custom_fields` and `workflow`, as the envelope list does.
  `delegations` is refused with `INVALID_REQUEST_PARAMETER` (ours: there is nothing to show).
- An admin sees only the shares made to them here (ours).

## 6. Storage and upgrade

One migration, numbered at merge, in the style of `0028_rights.sql`:

```sql
-- oldest-server: <the number before this one>
CREATE TABLE envelope_share (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL,
    envelope_id TEXT NOT NULL REFERENCES envelope (id) ON DELETE CASCADE,
    agent_id TEXT NOT NULL,
    permission TEXT NOT NULL CHECK (permission IN ('view','edit','manage')),
    custom_message TEXT,
    created_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,   -- SQLite: INTEGER milliseconds, as 0028
    modified_at TIMESTAMPTZ NOT NULL,
    UNIQUE (envelope_id, agent_id),
    FOREIGN KEY (agent_id, account_id) REFERENCES membership(user_id, account_id) ON DELETE CASCADE
);
CREATE INDEX envelope_share_agent ON envelope_share (account_id, agent_id, modified_at);
```

An older server ignores the new table: it neither honours shares nor deletes them. A member
closed by an older server keeps a row, which a newer server doesn't honour, because it checks
the membership at each use. So the migration doesn't fence older servers out. Closing a
membership deletes its shares in the same transaction, as it does grants.

The store gets `Tx::{put_shares, change_share, delete_shares, shares_of, share_for,
shared_with}` in both drivers, forwarded in the API tests' `FaultTx`, each with a `storetest`
case.

## 7. Security

- A share is looked up by account, the envelope in the path and the signed-in user, never by
  an ID the caller sends, so it can't be pointed at another envelope.
- The bound viewer (§4) guards against handlers that load a second envelope (copies,
  composite templates): they get "unknown".
- An unknown envelope, another sender's envelope and a missing share all answer the same
  `404`.
- `customMessage` goes into one of our own mails as escaped text.
- A removal racing a write: the write checks the share under the rights lock before it
  commits (PostgreSQL test with two connections).

## 8. The Sign permission

The sharing page says Sign lets an agent "sign envelopes on behalf of the principal user",
for the "Delegated signing" feature, and its table gives Sign only "Sign as a delegate". The
developer pages don't say what the signer sees, what the certificate and history say, or how
the agent reaches the principal's recipient.

**Recommended: record a decision not to build it in #113**, keeping D-0327's refusal
(`NOT_IMPLEMENTED_IN_THIS_RELEASE` for that entry), because:

- It is a legal question first. Who signed, under what authority, and whether an agent's
  signature binds the principal depends on the documents and the law that applies, and the
  certificate's wording is still a placeholder under review (#84).
- It changes the signing page (a signer who isn't the recipient), routing (which recipient
  rows the agent may open), the certificate and Connect, each a review of its own.

If the maintainer wants it built, a ticket of its own would need his answers on: the wording
on the page and in the certificate ("*agent* signed for *principal*"), whose adopted signature
is drawn, whether the principal is told, and whether a recipient with an access code or phone
check can be signed for at all.

## 9. Tests

- Store, both databases: put, change, delete and list shares; one per member; cascade on
  envelope delete; closing the member's membership deletes their shares; closing the sender's
  membership deletes the shares of the sender's envelopes and leaves other senders' shares;
  closing the admin who created a share leaves it; `shared_with` filters and paging.
- API: each operation's happy path and each refusal of §3; each level against the actions of
  §3 (view can't void, edit can't send a draft, manage can't delete); no `use_sharing`
  answers 404; a handler that loads another envelope gets 404; act-on-behalf with
  `use_sharing` refused; removal between two requests; closing the member; closing the sender
  (the member's next request answers 404); list filters.
- Mail: one mail on create; none for a repeated POST with the same level, for a lower level
  or for a new message only; one when the level goes up; none when the request fails.
- PostgreSQL concurrency: a share removed while the member's void waits on the lock, and the
  void then fails with `404`.
- Breaks to replay: drop the bound-envelope check, the level check, the re-check under the
  lock, the membership check.

## 10. Decisions and the maintainer's answers

#113 uses the block D-0370 to D-0379, which no plan owns (maintainer, 2027-01-02). The pull
request adds a line about it under "Decision IDs" in `docs/paths/README.md`. D-0327 is
amended.

| ID | Decision |
|---|---|
| D-0370 | Share levels map onto D-0326's permissions (`view` Manage, `edit` Edit, `manage` Send); deleting a draft and moving it between folders stay with the sender |
| D-0371 | `use_sharing` binds the request to one envelope; without it shares give nothing |
| D-0372 | Users only: the contract's share has `agentUser` and no group, though the issue says "member or group"; an addition of our own would be something no client knows about |
| D-0373 | A repeated POST updates the share instead of failing; a mail goes out only when a share is created or its level goes up |
| D-0374 | The shared list's filters and limits as in §5 |
| D-0375 | Closing the sender's membership deletes the shares of the sender's envelopes, as for a grant whose principal is closed (D-0326) |
| D-0327 (amended) | `Sign` stays refused, with the reasons of §8 |

### The maintainer's answers (2027-01-02 08:15 UTC)

1. **Sign:** record it as not built. Keep the refusal and add the reasons to D-0327. Who signed,
   and with what authority, needs a legal answer first, and the certificate's wording is still
   under review (#84). It can get a ticket of its own if somebody needs it.
2. **Users only.** The published request has `agentUser` and no group. Record it, since the
   issue asked for groups (D-0372).
3. **Levels: agreed.** Deleting a draft and moving it between folders stay with the sender.
4. **Decision IDs:** D-0370 to D-0379, with a line in `docs/paths/README.md`.
5. **Mail:** only when a share is created or its level goes up (§3).
6. **The sender leaves:** as D-0326 treats a grant whose principal is closed, with a test (§4,
   §9).
