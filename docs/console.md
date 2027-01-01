# Sending console

Sign in at `/console/` and choose the account you want to work in.

## Connect the desktop app

Every member who signs in directly sees **Connect the desktop app**. It shows the
address of the server and the integration key to enter in the app. A console visit
opened by another application leaves it out.

The page finds the key by itself: one of this account that is enabled, has the scope
`signature`, has no client secret, and allows the three addresses on which the app
waits for the login. If there is none, administrators see the command with which the
server operator makes it.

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
one with administrator rights. For Everyone you can change only the profile.
Administrators is fixed. Deleting a group removes the rights its members got
only from that group.

### Shared access

Each entry shows who can act for whom, what they can do and when the permission
applies. The list includes future and expired permissions. Choose **End** and
confirm to remove a permission. Use the API to grant new access.
