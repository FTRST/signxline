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
groups (3.3), template sharing, a page for user administration in the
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
| `UserAuthorization_*` (four), `UserAuthorizations_*` (three), `UserAgentAuthorizations_GetAgentUserAuthorizations` | `/users/{userId}/authorization…` | the principal or an admin; the last one everybody, where someone who is no admin sees only what they gave themselves, as published |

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

A status belongs to the membership, because one person can be in several accounts.

| Published status | Meaning here |
|---|---|
| `ActivationSent` | Invited, not accepted yet. No access. |
| `Active` | A member. |
| `Closed` | The membership ended. The row stays, so that envelopes keep their sender. |
| `Disabled` | The operator disabled the user on the whole server. Read only here. |

`ActivationRequired` never occurs.

| From | Event | To |
|---|---|---|
| none | POST | `ActivationSent`, always, whether the server knows the address or not |
| `ActivationSent` | the person accepts (§3.2) | `Active` |
| `ActivationSent` | PUT `userStatus` `ActivationSent` | the same, with a new mail; the old link ends |
| `ActivationSent`, `Active` | DELETE | `Closed`; an open link ends |
| `Closed`, was active before | PUT `userStatus` `Active` | `Active` |
| `Closed`, never accepted | PUT `userStatus` `Active` | `ActivationSent`, with a new mail |
| `Active` or `ActivationSent` | POST of the address | `USER_ALREADY_EXISTS_IN_ACCOUNT`, nothing changes |
| `Closed` | POST of the address | the same error; PUT opens it again |

The operator's `signxline user create` makes an active member without a mail, as today.

- **POST** takes up to 500 users. `userName` and `email` are required. Each entry
  succeeds or fails alone with its `errorDetails`; the call answers `201`.
  `permissionProfileId` and `groupList` may be given; without a profile it is *DS Sender*.
  `password` is refused: an admin must not know someone else's password. `userSettings` is
  taken only when it asks for what the profile gives anyway (`canSendEnvelope`) or for the
  language we have (`locale` `en`), else `NOT_IMPLEMENTED_IN_THIS_RELEASE` names it.
- **An address known on this server** gets the same answer as a new one. Each invitation
  has a random `userId` of its own, and until it is accepted every answer shows only that
  ID and the name and address that the admin gave. On acceptance the member has the ID of
  the user: the existing one, or that of the user made then. The invitation's ID goes on
  working wherever this account's API takes a user ID, because the published example keeps
  it. Answers show the user's ID. So nobody has two IDs after that, and `sub`, senders and
  history stay as they are.
- **A user whom the operator disabled** can be invited, with the same answer. The link
  then says that the account can't be used, to whoever has the link and not to the admin.
  Nobody can set a password or accept until the operator enables the user again; then the
  link works if it is still valid. An invitation never changes that status.
- **PUT** changes `userName`, `permissionProfileId`, `groupList` and `userStatus`. `email`
  can't change, as published. A user may change their own name and nothing else. An admin
  can change the name of an open invitation, and of a member who is in no other account.
- **DELETE** closes memberships. `delete=Groups` and `PermissionSet` also take the user
  out of the groups and set *DS Viewer*.
- **Access ends at once.** Every query that grants access asks for `Active`, including the
  joins in the hosted signing SQL. Listing users, seeding and the command line use a second
  query with a name of its own that returns every status. Console visits and their
  sessions are deleted, as the
  foreign key does today, so opening the membership again doesn't bring them back. Access
  and refresh tokens belong to the user in all accounts (D-0129). They stop working for
  this account only, and work again if the membership is opened while they are valid.
  Authorizations from and to the user are deleted.
- **What the user had sent goes on.** The *first* dispatch needs the sender's Send at that
  moment, whoever or whatever starts it: a send, a schedule that is due, or a person who
  releases a hold before anyone got the envelope. Without it the envelope goes back to a
  draft with the reason in its history. *After* that no routing asks for the sender:
  conditional routing, delayed routing, reminders and a later hold that an admin releases.
- **The last admin** can't be closed or lose the admin profile (§4.4 has the lock).

### 3.2 Activation

The mail holds a link to `/oauth/activate#<token>`. The token has 256 random bits, only
its hash is stored, it works once and for seven days, and it stands behind `#`, so no log
or `Referer` has it. With an `activationAccessCode` in the POST the page asks for that code
too; five wrong codes end the token. The code is stored as a hash and never shown again.

- **Someone without a user or without a password** chooses a password. It has to pass the
  rules of this account and of the accounts where the person is active (D-0352), not of
  other invitations.
- **Someone with a password** signs in, with TOTP if it is on, and accepts. The page
  says which one it is only after the token was checked: whoever has the link has the mail.

There are limits per account (mails an hour) and per IP address on the page. Without a
mail server the POST still works, and `signxline user activate --user <id> --account <id>`
prints a link for the operator to pass on.

This isn't a page for forgotten passwords. The same tokens could serve one later.

## 4. Permission profiles

### 4.1 Which rights count

Each member has one profile. A group can have one too. The server turns each profile into
positive **rights**. **A person has the union of the rights of their own profile and of
those of their groups** (ours: the pages say that a group's profile sets the rights of its
users, not what happens when the two differ). The result doesn't depend on any order, and
adding someone to a group never takes a right away.

| Right | Setting | DS Admin | DS Sender | DS Viewer |
|---|---|---|---|---|
| Send | `allowEnvelopeSending` `true` | yes | yes | no |
| Bulk | `allowBulkSending` `true` and Send | yes | yes | no |
| Api | `allowApiAccess` and `allowApiAccessToAccount` `true` | yes | yes | yes |
| Upload | `disableDocumentUpload` `false` | yes | yes | no |
| ActForOthers | `allowApiSendingOnBehalfOfOthers` `true` | yes | no | no |
| Admin | `allowAccountManagement` `true` | yes | no | no |

*DS Sender* has Bulk although the page gives it to admins only, because senders can do it
today and nobody should lose a right in the upgrade. Everyone who can read may do so
without a right: their own envelopes, and all of the account for an admin (D-0130).

Send is needed for every change of an envelope, also of a draft, and Upload besides for new
documents. Whoever may read may download, also by the link in the mail to the sender, as
long as the membership is active.

A profile with Admin has all rights: another enforced setting that contradicts it is
`INVALID_REQUEST_PARAMETER`, except `allowApiSendingOnBehalfOfOthers` `false`, which the
Java example 24 sends: it is accepted, and the answer shows `true`. Such a profile can't be on a group. This is checked when a group
gets a profile, when a profile that a group has changes, and for `move_users_to`.

### 4.2 Settings

The example that creates a profile sends 25 settings, many for features that don't exist
here. Refusing them would fail it. So this plan needs one class more than Plan 3.5:
settings that are **kept**, returned and documented as without effect.

| Class | Settings | Rule |
|---|---|---|
| Enforced | the seven of §4.1 | Work from the commit on. |
| Kept | `allowApiSequentialSigning`, `allowAutoTagging`, `allowDocuSignDesktopClient`, `allowSendersToSetRecipientEmailLanguage`, `allowESealRecipients`, `allowPowerFormsAdminToAccessAllPowerFormEnvelopes`, `allowSignerAttachments`, `allowSupplementalDocuments`, `allowTaggingInSendAndCorrect`, `allowVaulting`, `allowWetSigningOverride`, `allowedAddressBookAccess`, `allowedClickwrapsAccess`, `allowedTemplateAccess`, `allowedToBeEnvelopeTransferRecipient`, `canCreateWorkspaces`, `disableOtherActions`, `enableApiRequestLogging`, `enableRecipientViewingNotifications`, `enableSequentialSigningInterface`, `enableTransactionPointIntegration`, `powerFormRole`, `receiveCompletedSelfSignedDocumentsAsEmailLinks`, `supplementalDocumentsMustAccept`, `supplementalDocumentsMustRead`, `supplementalDocumentsMustView`, `useNewDocuSignExperienceInterface`, `useNewSendingInterface`, `vaultingMode` | Checked for type and published values, stored, returned, no effect. `docs/compat` lists each by name. |
| Not offered | every other property of `accountRoleSettings`, with `accountManagementGranular` | `false`, `none`, empty and `null` are ignored; else `NOT_IMPLEMENTED_IN_THIS_RELEASE` names it. GET leaves them out. |

A name that the spec file doesn't have is ignored (D-0005); the example's
`signingUiVersion` is one. The numbers `0` and `1` count as booleans, as the example sends
`0`. A setting left out of a POST takes the value of *DS Sender*. A PUT changes what it
sends. `include=user_count,closed_users,metadata` work as published.

### 4.3 Built-in profiles

The three are in every account and can't be changed or deleted, as published. IDs of
profiles and groups are positive integers, unique on the server, as the examples show
them. Names are unique in the account, ignoring case, with up to 100 characters.

A profile in use can't be deleted. `move_users_to` gives its users and groups another one
in the same transaction.

### 4.4 Where rights are checked

**Three steps.**

1. *Before the body.* `guard.rs::Caller` and `authorize_console` read the rights in one
   statement. A table names the least right of every REST and console operation; a test
   fails when one has no row. The refusal is `403` `USER_LACKS_PERMISSIONS`.
2. *After the body.* Handlers ask for what the request really does: documents in a create,
   a move with an effect (§5).
3. *In the transaction that commits.* Each write that a person starts takes the account's
   rights lock first and checks steps 1 and 2 again under it: `write.rs`, creating
   envelopes, bulk lists, views, account settings, Connect, disclosures and uploads, also
   when a transaction starts again after preparation or a trial rendering.

**The lock.** A new table `account_rights` has one row for each account. There are two calls,
and neither can become the other, so two admins can't wait for each other:

- `share_rights(account)` locks the row `FOR SHARE`, for writes.
- `change_rights(account)` locks it `FOR UPDATE`, for every change of a membership, profile,
  group or authorization. The admin's own right and the rule on the last admin are checked
  after it.

Both return a `RightsLock`. `rights_of(&lock, actor, owner)` reads a person's rights and gives
a `Held`. A transaction in which a person writes ends with `commit_for(held)`, which checks
that the lock is its own. A test goes through the write paths. Work of the system and of a recipient (expiry, preparation, signing) has a
writer of its own and takes no `Held`.

The order is: account rights, bulk copy, envelope, the rest as today. Someone who seeds
several accounts locks them in the order of their IDs. A job that knows only its copy or
envelope reads the account without a lock, takes the rights lock, then locks its row and
checks that it still is what it was. This changes the scheduled send (`timers.rs`), the bulk
worker and its dispatch (`bulk/worker.rs`, `write.rs`) and the console's guard. Hosted signing of
an in-person host reads the host's membership under the envelope's lock as today, without
the rights lock: a host who is closed at that moment may finish the step that has begun.

SQLite has one writer at a time.

**Jobs.** A bulk copy needs Send and Bulk of its owner when it is created and sent, and a
scheduled first send needs Send. A copy that may no longer go out fails with the reason in
its batch. An account that turns bulk sending off still lets accepted copies go, as
Plan 3.5 says. Reading one's own lists and batches needs no right; changing them needs
Bulk.

**Views.** A sender, edit, correct or console view needs Send, and the visit has the smaller
one of its own limits and the user's rights at each request. A recipient view needs Send. It belongs
to the recipient, so it outlives the sender's access like a mailed link.

The console shows no buttons for what a person can't do: `Session.rights` comes from the
same table.

## 5. Shared access

An **authorization** lets an agent act for a principal in the same account.

| Permission | What the agent may do with the principal's envelopes |
|---|---|
| `Manage` | See, download, read history and form data, move without a further effect |
| `Edit` | The same, and correct, void and resend |
| `Send` | The same, and create, change, send and delete drafts |
| `Sign` | Refused with `NOT_IMPLEMENTED_IN_THIS_RELEASE`: signing for someone else needs its own design and legal text |

This is the published table. A move to the recycle bin voids an open envelope and deletes a
draft here, so it needs `Edit` or `Send`. That is decided on the locked envelope. We also ask
that the agent has the right themselves: Send for `Edit` and `Send`, and ActForOthers for
`Send`.

- The call has the header `X-DocuSign-Act-On-Behalf: <principal's user ID>`, as in the
  example. Without a valid authorization the answer is `403` `USER_LACKS_PERMISSIONS`, the
  same whether the principal exists or not.
- **Two identities.** `Viewer` gets `actor`, `owner` and `scope`. The *actor* is who is
  signed in: rights, history, audit. The *owner* is whose envelopes they are: SQL filter,
  `sender_user_id`, mails to signers. The *scope* is "all of the account" only for an admin
  who acts for no one. Without the header actor and owner are the same person. The history
  and the certificate say "*agent* on behalf of *principal*".
- `startDate` and `endDate` are checked with the rights, at each request and again under the
  lock before a commit. The principal must be active.
- The header works for envelopes with their documents, recipients, tabs, workflow and
  folders. Every other operation refuses it, among them bulk sending, all views,
  administration, Connect and settings. The operation table says which.
- A principal has at most 100 agents. Only the principal or an admin creates an
  authorization. The agent gets a mail.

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
  time and user), `user_group`, `group_member`, `user_authorization`, `invitation`,
  `account_rights`
- `membership` gets `status`, `profile_id`, `added_at` and `closed_at`, and loses
  `role`. `added_at` of an existing membership is unknown and stays empty; the answer then
  leaves `userAddedToAccountDateTime` out.

`admin` becomes *DS Admin* and `sender` *DS Sender*, so nobody's rights change. The
migration makes the three profiles, the two system groups and the `account_rights` row for
every account, and creating an account makes them too.

An older server knows neither closed memberships nor viewers and would give both their old
rights. So the migration says `-- oldest-server: this`: servers and workers stop, migrate
and start, as for Plan 2.5.

**Command line and seed.** `--role admin|sender` stays and gains `viewer`; each names a
built-in profile. A seed file keeps `role`. Seeding again adds what is missing and never
changes the status or profile of a membership that exists, also of a closed one, so it can't
undo an admin's change. That is new: today it sets the role again. The default account stays
managed by the seed.

Every change of a user, group, profile or authorization is an entry in the account's audit
log with who, what, old and new, but no code, token or password.

## 8. Tests

- **Rights matrix**, on both databases: every REST and console operation × admin, sender,
  viewer, closed member, member of another account, agent with each permission. Expected
  answers come from one table, separate from the one that the server uses.
- **Races**: close a user while they send; two admins who close each other; a profile that
  changes between the check and the commit; a group or an authorization that is deleted
  meanwhile; on each write path of §4.4. Built with held transactions, not with timing.
- **Closing and opening again**: old console visits stay dead, tokens for other accounts work
  throughout, envelopes with conditional and delayed routing finish.
- **Acting for others**: moves that void or delete, an admin as agent sees only the
  principal's envelopes, an authorization that ends before the commit.
- **Accounts stay apart**: IDs of another account's profile, group, user or authorization
  answer like IDs that don't exist.
- **Activation**: once only, expired, replaced, wrong code five times, known address,
  password rules of two accounts, no token in logs, answers that don't tell known
  addresses from new ones.
- **Upgrade** with members of both roles in several accounts. Seeding again with a closed
  membership, an own profile and a changed default account.
- **Lock order**: two changes of rights at a time; a change of rights against a scheduled send,
  a bulk copy and its dispatch. Send lost between the schedule and the release of a hold.
- **Clients**: the examples 24, 25, 26, 27 and 43 in the languages that the harness has. The
  part of 43 that opens the web app is left out and reported so.
- Limits are bounded by counts and queries, never by time.

## 9. Decisions

D-0320 profiles and rights as a union; D-0321 classes of profile settings, including
"kept"; D-0322 built-in profiles and IDs; D-0323 adding, activating and closing users,
and what goes on after it;
D-0324 known addresses; D-0325 groups; D-0326 authorizations and the header; D-0327
`Sign`, shares and legacy shared access left out; D-0328 upgrade without old servers.

## 10. Choices for the maintainer

The maintainer approved these six on 2026-12-29:

1. Rights add up over a person's profile and groups.
2. Settings without effect are kept and listed, because the published example sends them.
   Plan 3.5 refuses such settings.
3. Admins can't set or see passwords. New people get a mail.
4. A person who is on the server already must accept a second account.
5. `Sign` authorizations and shares of single envelopes come later.
6. The upgrade needs a short stop of all servers.

## 11. Overlap

- 2.1 (D-0329). Members read their own templates and admins read all.
  Writes need Send and uploads also need Upload. Check envelope creation
  rights before reading templates, counting only documents the request supplies.
  Delegates cannot access or use stored templates. `allowedTemplateAccess`
  remains stored without effect. Migration 0028 follows 0027_templates.sql.
- 3.1: finds users by address and must respect membership states.
- 3.3: signing groups are separate from these groups.
- 3.6: can use the activation tokens for sign-up.
