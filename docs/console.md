# Sending console

Sign in at `/console/` and choose the account you want to work in.

## Connect the desktop app

Every member who signs in directly sees **Connect the desktop app**. It shows the
address of the server and the integration key to enter in the app. A console visit
opened by another application leaves it out.

The page finds the key by itself: one of this account that is enabled, has the scope
`signature`, has no client secret, and allows the three addresses on which the app
waits for the login. If there is none, administrators can make it there with one button.

## Integration keys

An integration key lets an application use the account through the API. Account
administrators see **Integration keys** when they sign in directly. They can make up to
50 keys, add and remove client secrets and RSA public keys (five of each for a key), and
delete a key.

- A key made here works only for **members of this account**, and only in this account,
  also when a member belongs to others. Nobody else can log in through it.
- Each person still agrees to it on their first login. An application that works while
  people are away (JWT) also needs the scope `impersonation` and that agreement.
- A client secret is shown once. The server keeps only its hash.
- The name, the redirect addresses and the scopes of a key can't be changed. Make a new
  key and delete the old one.
- Deleting a key stops the applications that use it at once. Removing a secret or a
  public key only stops new logins with it.
- Keys that the server operator made with `signxline integration-key create` are shown,
  but only the operator can change them. They work for every user of the server.

Each change goes to the account's audit log.

## All accounts

Only the operators of the server see **All accounts**. It lists every account with its use.
Choose one to change its limits, to suspend it or to lift a suspension. The page shows no
envelopes. [Running signxline for others](hosting.md#the-operators-page) says how to
become an operator.

## Manage people

Only account administrators see **Manage people**. It is available when you sign in
directly. A console visit opened by another application leaves it out. Viewers and
senders keep their usual envelope page.

### People

Search by name or email address, or choose a status and select **Search**.
To invite someone, choose **Invite**, enter their name and address, choose a profile
and select any groups they should join. **Send invitation** queues an email if
mail is set up. Otherwise ask the operator to make a link with
`signxline user activate`. **Send again** replaces the previous link.

Choose **Edit** beside a name to change the profile and groups together.
**Close** stops the person signing in to this account and ends shared access in
both directions. Envelopes already sent continue. Choose **Open again** to
reopen a membership or renew a closed invitation. Only the server operator can
restore a disabled person.

If you close your own membership or give up your administrator rights, you lose
this page. The account needs at least one active administrator. If another admin
changes a record while you edit it, **Load again** shows the current details.
Check them before entering your changes again.

### Groups

Choose **New group** and enter a name. You can give the group a profile, except
one with administrator rights. For Everyone you can change only the profile and the brands.
Administrators is fixed. Deleting a group removes the rights its members got
only from that group.

If the account has brands, choose under **Brands** those that the group may use.
From then on only members of a group with that brand can choose it. A default
brand, and one that no group has, can be used by everybody. So a brand is open
to everybody again when its last group is deleted. Documents keep the brand they
have.

### Shared access

Each entry shows who can act for whom, what they can do and when the permission
applies. The list includes future and expired permissions. Choose **End** and
confirm to remove a permission. Use the API to grant new access.
