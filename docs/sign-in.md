# Signing in with your own login provider

People can sign in to signxline with the login they already have at your
organisation. The provider has to speak OpenID Connect and must

- publish its metadata at `<issuer>/.well-known/openid-configuration`
- offer the authorization code flow with PKCE (S256) and a client secret
- sign ID tokens with RS256 or ES256, for signxline's client ID and no other audience

The tests use [zeroauthy](https://github.com/occupysaas/zeroauthy) 1.0.0.

One provider serves the whole server. Applications don't notice: they get the same
codes, tokens and consent page as before.

## Set it up

1. At the provider, create a confidential web application that uses the
   authorization code flow. Its callback address is
   `<oauth_url>/oauth/oidc/callback`, for example
   `https://sign.example.com/oauth/oidc/callback`. Allow the scopes `openid` and
   `email`.
2. Write the client secret to a file that only signxline can read.
3. Add this to signxline's configuration and restart its servers:

   ```yaml
   oauth_url: https://sign.example.com
   oidc:
     name: Example Login               # shown on the button
     issuer: https://login.example.com/
     client_id: signxline
     client_secret_file: /run/secrets/oidc
     client_auth: basic                # or post
     # ca_file: /etc/ssl/company-ca.pem
     password_login: true
   ```

4. Allow the people who already have a user, see below.
5. Open `/console/` and choose "Continue with Example Login".

`issuer` must be exactly what the provider's metadata says, including a slash at the
end. `ca_file` adds a certificate authority of your own to the system's. signxline
doesn't contact the provider when it starts, so a wrong address shows at the first
sign-in. The log then names the step that failed, without tokens or addresses.

## Who gets in

signxline remembers a person by the provider's own ID for them, not by email address.
It learns that ID once:

| Person | What it takes |
|---|---|
| New, with an open invitation | The provider gives the invited address and says `email_verified: true`. |
| Has a signxline user already | The provider gives the user's address and says `email_verified: true`, and you have allowed it once. |
| Anybody else | No access. signxline never creates users for them. |

Why existing users need your permission: an address can have passed to another person
since the user was made. Check that the addresses still belong to the same people, then
run one of these:

```sh
signxline user identity allow --user "$user"
signxline user identity allow --all            # active users without a link
```

The permission works once and lasts 14 days. `--days` changes that.

Some providers don't put `email_verified` into the ID token. Then link people yourself.
The subject is the provider's ID for the person, the `sub` of their ID token.

```sh
signxline user identity link --user "$user" --subject "$subject"
signxline user identity list --user "$user"
```

This needs a user. If your provider leaves out `email_verified`, make one for a new person
first with `signxline user create`, see [account access](../README.md#account-access).

A new person still has to open the invitation again after signing in, and accept it.
Until then they belong to no account.

A user with a second factor (TOTP) in signxline is still asked for it. If your provider
asks for one already, `signxline user totp disable --user "$user"` turns signxline's off.

## Turn passwords off

Set `password_login: false` when everybody can use the provider. The password form goes
away, passwords are refused, and invitations don't ask for a new one. Sign in with the
provider yourself first.

Stored passwords stay. If the provider is lost, set `password_login: true` and restart:
those who had a password can use it again. Keep one admin with a password for that.

Sessions that began with a password go on until they end, after 8 hours at most.

## Take access away

Blocking somebody at the provider stops new sign-ins only. A session at signxline lasts
up to 8 hours, and an application may hold a refresh token for longer. So do both in
signxline too:

1. Close the person's membership in each account. An admin of the account does this
   in [Manage people](console.md#people) or through the API, with `DELETE /restapi/v2.1/accounts/{accountId}/users` and the body
   `{"users": [{"userId": "…"}]}`. The last active admin can't be closed: make somebody
   else an admin first.
2. Remove the link. This also ends their sessions, and the same login can't come back
   until you allow it again.

   ```sh
   signxline user identity unlink --user "$user"
   ```

If they have a password and passwords are on, they can still sign in with it, but a user
without a membership can't reach an account.

Signing out of signxline doesn't sign anybody out of the provider.

## Change the provider

Links belong to one issuer. After a change of `issuer` the old ones don't count, but they
stay and count again if you change back. `user identity allow` skips or refuses users who
still have an old link, so use `user identity link` for them.

A permission isn't tied to an issuer. One that hasn't been used yet also works with the new
provider. If you don't want that, run `user identity unlink` for these users before the
change.
