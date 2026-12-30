# signxline — Plan 3.1 Design for bring-your-own OIDC

Written 2026-12-29 for [issue #17](https://github.com/occupysaas/signxline/issues/17).
The work lands in one pull request. [Brief](../../paths/plan-3.1-byo-oidc.md),
[roadmap](2026-11-06-signxline-roadmap-design.md) §7.3,
[breakdown](2026-11-06-signxline-breakdown-estimates.md) §4. It builds on the
[sign-in of Plan 1.2](2026-12-15-signxline-plan-1.2-oauth-accounts-design.md) and the
invitations of [Plan 3.2](2026-12-29-signxline-plan-3.2-users-permissions-design.md).

## 1. Purpose

An organisation that has an identity provider lets its people sign in to signxline with
it, and can turn signxline's own passwords off.

Done when a user who signs in through zeroauthy completes the SDK flow: authorization
code, consent, token, user information and an API call.

Goals:

- Everything after the sign-in stays as it is. SDKs, the console, consent, tokens and
  rights see a signxline user and don't learn how that user signed in.
- Nobody gets into a user who isn't theirs, whatever another provider account says.
- A server without the new section works as today.

Out of scope: SAML; a provider for each account of a server; sign-up and creating users
from claims (3.6); groups or roles from claims; ending sessions when the provider does;
signers of envelopes, who have no user.

## 2. Sources

OpenID Connect Core 1.0 and Discovery 1.0, RFC 6749, 7636 (PKCE), 7517 to 7519, 9207
(`iss` in the answer) and 9700 (security of OAuth 2.0). zeroauthy 1.0.0 (Apache-2.0), used
in tests as a container and never shipped. DocuSign documents no counterpart that an SDK
could see, so nothing here is a compatibility matter.

## 3. Choices

| Question | Choice | Not chosen |
|---|---|---|
| Who sets the provider | The operator, one for the server, in the configuration | One for each account: needs a way to find the account before the sign-in, belongs to 3.6 |
| What names a person | Issuer and `sub`, stored at the first sign-in | The email each time: an address can pass to another person |
| First sign-in, new person | An open invitation for the address, if the provider says `email_verified: true` | Trusting an unverified address: with some providers a tenant's own admin can set any |
| First sign-in of an existing user | The same, but only after the operator allowed it once, for one user or for all | By the address alone: it may have passed to another person since the user was made |
| Provider without `email_verified` in the ID token | The operator links users on the command line | A switch to trust all addresses; asking the user information endpoint, until somebody needs it |
| No such user | Refused, except with an open invitation for that address | Creating users |
| signxline's TOTP | Still asked of a user who has it on | Leaving it to the provider without asking the operator |
| Passwords | Stay beside the provider; `password_login: false` turns them off | Always off |

## 4. Configuration

```yaml
oidc:
  name: Example Login               # on the button, 1 to 60 characters
  issuer: https://login.example.com/
  client_id: signxline
  client_secret_file: /run/secrets/oidc   # or client_secret
  client_auth: basic                # or post
  ca_file: /etc/ssl/company-ca.pem  # optional, besides the system's roots
  password_login: true
```

`serve` for the roles `api` and `all` refuses at the start: an issuer that isn't `https`
or has a query, fragment or user information (`http` on a loopback address is allowed in
`dev` mode); no secret or two; a missing or unusable `ca_file`; no `oauth_url`, or one
whose host isn't an OAuth host, since the return address is made from it:
`<oauth_url>/oauth/oidc/callback`. `Debug` hides the
secret. The provider isn't contacted at the start: one that is down doesn't stop
signxline.

## 5. The sign-in

0. With an `oidc` section, an authorization request or console sign-in that arrives on
   another OAuth host is first sent to the same path and query at `oauth_url`. The
   pre-login cookie belongs to one host, and the callback comes back to that one.
1. The sign-in page of a pending request gets a link "Continue with *name*", above the
   password form or, with `password_login: false`, alone. It leads to
   `GET /oauth/oidc/start?request_id=…`. A link rather than a form: the page's
   `form-action` policy needs no origin of the provider.
2. `start` checks the pre-login cookie and that the pending request is live and bound to
   it. It stores a new attempt (below) in place of an earlier one of that request. Then it
   redirects to the provider's `authorization_endpoint` with
   `response_type=code`, `scope=openid email`, `state`, `nonce` and an S256
   challenge.
3. `GET /oauth/oidc/callback` checks, before the provider gets the code: `state`, the
   cookie, the live request bound to it, and `iss` (it must be the issuer if it is there,
   and must be there if the provider's metadata promises it). Then it claims the attempt
   by deleting it. Of two callbacks one gets it; the other, and any later one, is refused.
4. It trades the code for an ID token and checks the token (§6). No transaction is open
   meanwhile.
5. One transaction finds or links the user (§7), makes the login session with a new ID,
   rebinds the request and deletes the older session. The rebind reads the clock anew and
   fails for a request that has run out or was bound by somebody else; then nothing of
   the transaction stays, no link either. The pre-login cookie is deleted and
   `continue_request` takes over (TOTP, consent, code or console).

`state` is 256 random bits, new at each start. The table `oidc_attempt` holds its hash,
the pending request and the hash of the cookie, one row for each request, until the
request runs out. `nonce` and the PKCE verifier are HMACs, under two keys derived from the
master key, of `state` and the cookie, so they are new at each start too and aren't
stored. Any process of the server can take the callback. After a failure the person
starts again.

An `error` in the callback (the person cancelled, or the provider refused) shows the
sign-in page again with one fixed sentence. The provider's own text is neither shown nor
logged.

**`prompt=login`.** The pending request stores that it was asked for. `start` then adds
`prompt=login` and `max_age=0`, and the ID token must have an `auth_time` not older than
the pending request, less 60 seconds of clock difference. Otherwise a client that asks for
a fresh sign-in would get an old one without knowing. The store refuses to bind such a
request to a session that is older than the request, whoever asks; the new session after
TOTP keeps the time of the sign-in.

**`password_login: false`.** The page has no password form, `POST /oauth/login` answers
`403` without reading credentials, and invitations ask for no password. Passwords stay
stored, so turning it on again brings them back; that is also the way in when the provider
is lost. Sessions made before go on until they end.

Both addresses exist only with an `oidc` section and only on the OAuth hosts. Each takes
from a limit per client address, `login_per_minute`, of its own.

## 6. Talking to the provider

- Metadata comes from `<issuer without its last slash>/.well-known/openid-configuration`;
  its `issuer` must equal the configured one byte for byte. The three endpoints must be
  `https` (or loopback as in §4).
- The client follows no redirect, uses no proxy, allows 10 seconds and reads at most
  256 KiB of an answer. Addresses are the operator's choice, so private ones are allowed.
- Metadata is kept for an hour and keys for an hour. A `kid` that isn't known fetches the
  keys again, at most once a minute. One fetch runs at a time; the others wait for it and
  share its result, also a failure. After a failure no fetch starts for 5 seconds. A
  callback has 20 seconds for all that it asks the provider. These are kept by each process for itself.
- The ID token: at most 16 KiB; `alg` RS256 or ES256, never by what the token's key says
  but by the key's type; RSA keys of 2048 to 8192 bits; a key with `use` other than `sig`
  is passed over; unknown `crit` is refused. Without a `kid`, only a set with one usable
  key works. `iss` equal; `aud` the client ID alone, also as a list of one, since no
  other audience is trusted; `azp`, if there, is the client ID; `exp`, `iat` and,
  if there, `nbf` with 60 seconds of difference; `nonce` equal in constant time; `sub` 1 to 255 characters.
- The token answer has an `access_token`, the `token_type` Bearer and no `error`.
- The access token is dropped unused. No refresh token is asked for.

Any failure here is one page, `502`, "Sign-in with *name* did not work. Try again later."
The log has the step and the kind, never a token, code, claim or address.

## 7. From identity to user

Table `user_identity`: `issuer`, `subject`, `user_id`, `linked_at`; one user per issuer
and subject, one subject per issuer and user. Table `identity_permit`: `user_id`,
`expires_at`.

In the transaction of §5, step 5:

1. The identity is known: its user, if active.
2. Not known: `email_verified` must be the boolean `true` and `email` an address of at
   most 320 characters. The user with that address (compared as everywhere) is linked if
   active, without another identity at this issuer, and with a permit that hasn't run out.
   The link uses the permit up.
3. No such user, but an open invitation that hasn't run out for the address, the oldest
   one if there are several: a user is
   made with the invitation's name, the invited address and no password, and is linked.
   They are a member of nothing until they accept the invitation, with its access code if
   it has one. The account's log gets `user.identity_create`.
4. Otherwise the page says that this login has no user here and to ask an administrator,
   `403`. It is the same page in every case; the log has the kind.

The invitation is looked up before the transaction. The locks are taken in the order of an
acceptance: the account's rights, the invitation, which is read again, then the user. For
a user who exists, the user's lock comes first; unlinking takes it too, so a session is
either there to be ended or isn't made. A conflict runs the whole transaction again, once.

A later change of the address at the provider changes nothing here.

**Invitations.** An address whose user has an identity at the configured issuer signs in
and accepts, as one with a password does today. With passwords off everybody does. With
both on, a new person may choose a password or follow the link "Sign in with *name*
instead", which opens the console's sign-in. The acceptance decides this under the user's
lock, not by the page it showed before: if passwords are off, or the user has an identity
by now, it sets no password and needs a complete session of that very user. This holds for
links from `user activate`, too.

**Command line.**

- `signxline user identity list --user ID`
- `signxline user identity link --user ID --subject SUB` for the configured issuer
- `signxline user identity allow {--user ID | --all} [--days N]` lets users who have no
  identity be linked once by their verified address, within 14 days unless given. `--all`
  means the active users of that moment. The operator vouches that the addresses still
  belong to these people.
- `signxline user identity unlink --user ID` removes the link and a permit, and ends the
  login sessions. The same login can't link itself again until the operator allows it

## 8. What stays the operator's

Closing somebody at the provider stops new sign-ins, not a session (up to 8 hours) or an
app's refresh token. To take access away, close the user in signxline too. Signing out of
signxline doesn't sign out of the provider. Both go in the guide.

## 9. Tests

- A provider inside the test process (keys, metadata, token endpoint) with a switch for
  each fault: every rule of §6 and §7 has a refused case beside the accepted one.
- Both databases for the store; two first sign-ins at once; one callback used twice at
  once; a sign-in against an acceptance, against an unlink, and against the end of the
  request; a `prompt=login` request that can't be bound to an older session.
- A real browser against zeroauthy 1.0.0 in the conformance harness: a user without a
  password signs in there and gives consent, with an address made by the pinned Node SDK;
  the SDK trades the code, reads the user information and sends an envelope. This is the
  "done when".
- The accessibility check and policy of the sign-in page with both ways and with one.

## 10. Documents

`docs/sign-in.md` (set-up with zeroauthy as the example, any provider, linking, turning
passwords off, taking access away), the README's list, D-0310 to D-0316, the roadmap.
