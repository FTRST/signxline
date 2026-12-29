# signxline — Plan 3.2 Design for users and permissions

Proposed 2026-12-29 for [issue
#18](https://github.com/occupysaas/signxline/issues/18). The work lands in one pull
request. [Brief](../../paths/plan-3.2-users-permissions.md),
[roadmap](2026-11-06-signxline-roadmap-design.md) §7.3,
[breakdown](2026-11-06-signxline-breakdown-estimates.md) §4.

## 1. Purpose

Several people work in one account with different rights. An admin adds and closes
users, puts them in groups and gives them permission profiles through the API. A person
can let a colleague manage or send their envelopes.

Today a member is an admin or a sender, and only the operator can add one, on the
command line.

Goals:

- What a profile says about sending, bulk sending, API access and administration is
  enforced on every path: REST, console, bulk jobs and scheduled sends.
- A new user can set a password from an email, without the operator.
- Accounts that change nothing work as they do today.

Out of scope: sign-up (3.6), sign-in through another identity provider (3.1), signing
groups (3.3), templates and their sharing (2.1), a page for user administration in the
console, and delegated signing.

## 2. Contract and evidence

Names come from the published MIT file `esignature.rest.swagger-v2.1.json` at commit
`858a3ae59b0edbc8beea4fa3a6d7fe803833dd68` ("the spec file"). Read on 2026-12-28 and
2026-12-29 under `https://developers.docusign.com/docs/esign-rest-api/`:

- `reference/users/users/{create,delete,get,list,update}/`
- `reference/usergroups/groups/{create,delete}/`, `reference/usergroups/groupusers/update/`
- `reference/accounts/accountpermissionprofiles/{create,delete,update}/`
- `reference/accounts/accounts/{listsharedaccess,updatesharedaccess}/`
- `esign101/concepts/permissions`, `esign101/concepts/envelopes/shared-access`
- `how-to/{shared-access,permission-profile-setting}`

Also the MIT-licensed examples 24 to 27 and 43 of `code-examples-node`. No DocuSign
account, web app, signing page or email was observed. "We" marks a rule of our own.

### 2.1 Operations in scope

Paths are below `/restapi/v2.1/accounts/{accountId}`. "Admin" is defined in §4.3.

| Operations | Path | Who |
|---|---|---|
| `Users_{Get,Post,Put,Delete}Users` | `/users` | GET member; else admin |
| `User_{Get,Put}User` | `/users/{userId}` | oneself or admin |
| `Groups_{Get,Post,Put,Delete}Groups` | `/groups` | GET member; else admin |
| `Groups_{Get,Put,Delete}GroupUsers` | `/groups/{groupId}/users` | GET member; else admin |
| `PermissionProfiles_*` (five) | `/permission_profiles[/{permissionProfileId}]` | GET member; else admin |
| `UserAuthorization_*` (four), `UserAuthorizations_*` (three), `UserAgentAuthorizations_GetAgentUserAuthorizations` | `/users/{userId}/authorization…` | the principal or an admin; the last one the agent or an admin |

Members may list users because a sender has to find the colleague who gets access. For
someone who is no admin the list has `userId`, `userName`, `email` and `userStatus` only.

### 2.2 Operations that stay out

| Operations | Why |
|---|---|
| `SharedAccess_*` | The pages call them reserved and the older feature, and point to authorizations. |
| Envelope shares (`…/envelopes/{envelopeId}/shares`) | A feature of its own, with mails and `use_sharing`. Follow-up ticket. |
| `UserSettings_*`, `UserCustomSettings_*` | Rights come from profiles only (§4.1). |
| `UserProfile*`, `UserSignatures_*`, `CloudStorage_*`, `Contacts_*` | Not about rights. |
| `Brands_*GroupBrands`, `SigningGroups_*` | Plan 3.3. |
| `PasswordRules_GetPasswordRules` | The activation page (§3.2) shows the rules itself. |

## 3. Users

### 3.1 States

| Published status | Meaning here |
|---|---|
| `ActivationSent` | Added, no password yet, the mail is queued or sent. |
| `Active` | A member who can sign in. |
| `Closed` | The membership ended. The row stays, so that envelopes keep their sender. |
| `Disabled` | The operator disabled the user on the whole server. Read only here. |

`ActivationRequired` never occurs. A status belongs to the membership, because one
person can be in several accounts.

- **POST** takes up to 500 users. `userName` and `email` are required. Each entry
  succeeds or fails alone, with its `errorDetails`; the call answers `201`. An address
  that is in this account already gets `USER_ALREADY_EXISTS_IN_ACCOUNT`, the published
  example.
- An address that this **server** knows from another account becomes a member of this
  one only after the person accepts it by signing in from the mail. The answer looks the
  same as for a new address, so that an admin can't find out who has an account
  elsewhere. Their name in the other account stays unseen and unchanged.
- `permissionProfileId` and `groupList` may be given. Without a profile a new user gets
  *DS Sender*, as `signxline user create` does. `password` is refused: an admin must not
  know the password of someone else. `userSettings` is taken only when it asks for what
  the profile gives anyway (`canSendEnvelope`) or for the language we have (`locale` `en`);
  else `NOT_IMPLEMENTED_IN_THIS_RELEASE` names it.
- **PUT** changes `userName`, `permissionProfileId`, `groupList` and `userStatus`
  (`Closed` to `Active` opens a membership again). `email` can't change, as published.
  A user may change their own name and nothing else. As a name belongs to the person and
  not to the account, an admin can change it only while the person is in no other account.
- **DELETE** closes memberships. `delete=Groups` and `PermissionSet` also take the user
  out of the groups and back to *DS Viewer*.
- Closing takes effect at once: access tokens, refresh tokens, console sessions and
  views for this account stop working, as `delete_membership` does today. Envelopes that
  are out go on; admins see them. A closed user's drafts and scheduled sends stop, with
  the reason in the envelope's history. Authorizations from and to the user end.
- **The last admin** can't be closed or lose the admin profile. Two such calls at a time
  can't both succeed: both take the account's row lock first.

### 3.2 Activation

The mail holds a link to `/oauth/activate#<token>`. The token has 256 random bits, only
its hash is stored, it works once and for seven days, and it stands behind `#`, so no log
or `Referer` has it. The page posts it, shows the account's name and asks for a password
that passes the rules of every account the person is in (Plan 3.5, D-0352). With an
`activationAccessCode` in the POST the page asks for that code too; five wrong codes end
the token. The code is stored as a hash and never shown again.

A person who has a password already signs in instead, with TOTP if it is on, and then
accepts the membership. An admin sends a new mail by a POST of the same address or with
`userStatus` `ActivationSent`. A new token ends the old one. There are limits per account
(mails an hour) and per IP address on the page.

Without a mail server the POST still works, and `signxline user activate --user <id>`
prints a link for the operator to pass on. `signxline user create` keeps working.

This isn't a page for forgotten passwords. The same tokens could serve one later.

## 4. Permission profiles

### 4.1 Which rights count

Each member has one profile. A group can have one too. **A person's rights are the union
of their own profile and those of their groups** (ours: the pages say that a group's
profile sets the rights of its users, not what happens when the two differ). The result
doesn't depend on any order, and adding someone to a group never takes a right away.

A profile with `allowAccountManagement` can't be given to a group. Whoever is an admin is
so by their own profile, which keeps the rule on the last admin simple.

### 4.2 Settings

The example that creates a profile sends 25 settings, many for features that don't exist
here. Refusing them would fail the example. So this plan needs one class more than
Plan 3.5: settings that are **kept**, returned and documented as without effect.

| Class | Settings | Rule |
|---|---|---|
| Enforced | `allowEnvelopeSending` | Create, change, send, correct, resend and void envelopes. Without it a member only sees their own. |
| | `allowBulkSending` | Bulk lists and bulk sends. |
| | `allowApiAccess`, `allowApiAccessToAccount` | REST calls. Both must be `true`. The console doesn't need them. |
| | `allowApiSendingOnBehalfOfOthers` | Act with a `Send` authorization through the API (§5). |
| | `disableDocumentUpload` | New documents, in REST and in the console. |
| | `allowAccountManagement` | Admin (§4.3). |
| Fixed | Those that say what the server always does, such as `allowApiSequentialSigning` `true` and `allowVaulting` `false` | Another value is `NOT_IMPLEMENTED_IN_THIS_RELEASE`. |
| Kept | All others that the published example sends or that wait for a plan (`allowedTemplateAccess`, `powerFormRole` and so on) | Checked for type, stored, returned, no effect. The compatibility page lists each by name. |
| Not offered | The rest | `NOT_IMPLEMENTED_IN_THIS_RELEASE`, except `false`, `none` and empty. |

A name that the spec file doesn't have is ignored (D-0005); the example's
`signingUiVersion` is one. The numbers `0` and `1` count as booleans, as the example
sends `0`. **A kept setting never narrows a right**, so where one is about safety, it is
"not offered" instead: whoever asks for a limit that we don't enforce hears about it.

A setting left out of a POST takes the value of *DS Sender*, never of *DS Admin*. A PUT
changes what it sends. `include=user_count,closed_users,metadata` work as published.

### 4.3 Built-in profiles

*DS Admin*, *DS Sender* and *DS Viewer* are in every account and can't be changed or
deleted, as published. "Admin" anywhere in this server now means: active, with a profile
that has `allowAccountManagement`. An admin has every enforced right.

IDs of profiles and groups are positive integers, unique on the server, as the examples
show them. Names are unique in the account, ignoring case, with up to 100 characters.

A profile in use can't be deleted. `move_users_to` gives its users another one in the
same transaction. Groups that have it count as users of it.

### 4.4 Where rights are checked

`guard.rs::Caller` and the console's `authorize_console` read the member's rights in one
statement and carry them as `Rights` in `Viewer`. Handlers ask `rights.require(Right::Send)`.
A table names the right of every REST and console operation, and a test fails when an
operation has no row. So a new endpoint can't forget it.

`hold_member`, which each write calls in its transaction, checks the right again there. So
a change by an admin counts for every write that commits after it. Bulk copies and
scheduled sends check the sender's rights when they run. A copy that may no longer go out
fails with the reason in its batch.

The refusal is `403` `USER_LACKS_PERMISSIONS`, before the body is read. A viewer's console
shows no buttons for what they can't do: `Session.rights` comes from the same table.
Embedded console visits are limited by the visit and by the user's rights.

## 5. Shared access

An **authorization** lets an agent act for a principal in the same account.

| Permission | What the agent may do with the principal's envelopes |
|---|---|
| `Manage` | See, download, read history and form data, move |
| `Edit` | The same, and correct, void and resend |
| `Send` | The same, and create, change, send and delete drafts |
| `Sign` | Refused with `NOT_IMPLEMENTED_IN_THIS_RELEASE`: signing for someone else needs its own design and legal text |

This is the published table. The page allows an agent only what the permission says; we
also ask that the agent has the right themselves, so a viewer with `Send` can't send.

- The call has the header `X-DocuSign-Act-On-Behalf: <principal's user ID>`, as in the
  example. Then the caller is limited to **the principal's own envelopes**, also when the
  agent or the principal is an admin. Administration, authorizations, Connect and settings
  refuse the header. Without a valid authorization: `403` `USER_LACKS_PERMISSIONS`, the
  same whether the principal exists or not.
- `startDate` and `endDate` limit it. Both are checked for each request.
- The envelope belongs to the principal. Its history names the agent and "on behalf of"
  the principal, and so does the certificate. Mails to signers name the principal.
- A principal has at most 100 agents. The published limits per list page apply.
- Only the principal or an admin creates one. The agent gets a mail. An admin who creates
  one for others leaves an entry in the account's audit log.

The console doesn't offer to act for others in this plan.

## 6. Groups

Every account has the groups *Everyone* and *Administrators*. Their members are derived,
so they can't be changed, renamed or deleted. *Everyone* can have a profile;
*Administrators* always shows *DS Admin*. Up to 1,000 groups of an account's own.
Deleting one takes its profile's rights from its members at once.

PUT and DELETE of members take up to 500 users, and each entry succeeds or fails alone.
Unknown users get `USER_NOT_FOUND`, and closed ones `USER_LACKS_MEMBERSHIP`, the two codes
that the example knows.

## 7. Data and upgrade

One migration, numbered at merge:

- `permission_profile` (`id`, `account_id`, `name`, `settings` JSON, `builtin`, modified
  time and user), `user_group`, `group_member`, `user_authorization`, `activation`
- `membership` gets `status`, `profile_id`, `added_at` and `closed_at`

Members with the role `admin` get *DS Admin* and `sender` gets *DS Sender*, so nobody's
rights change. New accounts get the three profiles when they are made.

An older server knows neither closed memberships nor viewers and would give both their old
rights. So the migration says `-- oldest-server: this`: servers and workers stop, migrate
and start, as for Plan 2.5. The column `role` goes.

Every change of a user, group, profile or authorization is an entry in the account's audit
log with who, what, old and new, but no code, token or password.

## 8. Tests

- **Rights matrix**, on both databases: every REST and console operation × admin, sender,
  viewer, closed member, member of another account, agent with each permission. Expected
  answers come from one table, separate from the one that the server uses.
- **Races**: close a user while they send; two admins who close each other; a profile that
  changes between the check and the commit; a group that is deleted meanwhile. Built with
  held transactions, not with timing.
- **Accounts stay apart**: IDs of another account's profile, group, user or authorization
  answer like IDs that don't exist.
- **Activation**: once only, expired, replaced, wrong code five times, known address,
  password rules of two accounts, no token in logs, answers that don't tell known
  addresses from new ones.
- **Upgrade** with members of both roles in several accounts.
- **Clients**: the examples 24, 25, 26, 27 and 43 in the languages that the harness has. The
  part of 43 that opens the web app is left out and reported so.
- Limits are bounded by counts and queries, never by time.

## 9. Decisions

D-0320 profiles and rights as a union; D-0321 classes of profile settings, including
"kept"; D-0322 built-in profiles and IDs; D-0323 adding, activating and closing users;
D-0324 known addresses; D-0325 groups; D-0326 authorizations and the header; D-0327
`Sign`, shares and legacy shared access left out; D-0328 upgrade without old servers.

## 10. Choices for the maintainer

Each is built as written unless the maintainer says otherwise:

1. Rights add up over a person's profile and groups.
2. Settings without effect are kept and listed, because the published example sends them.
   Plan 3.5 refuses such settings.
3. Admins can't set or see passwords. New people get a mail.
4. A person who is on the server already must accept a second account.
5. `Sign` authorizations and shares of single envelopes come later.
6. The upgrade needs a short stop of all servers.

## 11. Overlap

- 2.1 (claimed): `allowedTemplateAccess` is kept until templates exist. The rights table
  gets rows for the template operations from whichever lands second.
- 3.1: finds users by address and must respect membership states.
- 3.3: signing groups are separate from these groups.
- 3.6: can use the activation tokens for sign-up.
