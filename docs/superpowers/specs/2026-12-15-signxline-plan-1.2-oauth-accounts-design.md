# Plan 1.2 — OAuth and accounts: design

- **Item:** [#3](https://github.com/occupysaas/signxline/issues/3), brief
  [`docs/paths/plan-1.2-oauth-accounts.md`](../../paths/plan-1.2-oauth-accounts.md)
- **Sources:** [sub-project 1 design](2026-11-06-signxline-sp1-core-api-design.md)
  §2.1, §4, §5, §13 and §14; [breakdown §2](2026-11-06-signxline-breakdown-estimates.md);
  [Plan 1.1 design](2026-12-14-signxline-plan-1.1-foundation-design.md) and
  the code it merged (upstream `main` at `5bc563b`); decisions D-0001,
  D-0007, D-0008 and D-0009 in [`docs/compat/decisions.md`](../../compat/decisions.md).
- **Decision IDs:** D-0120 to D-0129.
- **How this was written:** without the Superpowers plugin. The spec was
  written and reviewed by hand on Claude Opus 5.5, as CONTRIBUTING §3 asks
  for the model and effort; the pull request says so.

## 1. Goal

After this plan an SDK can get a token from signxline the two ways the
sub-project 1 design names, and the REST plans that follow have one place
that turns a bearer token into a checked user and account:

- the **JWT bearer grant**, with consent pre-granted by an administrator
  (the route the conformance harness uses);
- the **authorization code grant**, with PKCE, the built-in login (password
  and optional TOTP) and a consent screen;
- **refresh tokens**, `/oauth/userinfo` and logout (`/logout`, `/oauth/logout`);
- **integration keys** with secrets, redirect URIs and RSA public keys;
- the token-signing key and `keys rotate`; `consent grant`; `dev certs`;
- TLS on the server, host routing for OAuth hosts, and rate limits;
- a cross-account isolation suite that 1.3 extends to every REST operation.

**Done when:**

1. Each of the four SDKs (Node, Python, Java, C#), run as in Spike D
   against a `dev certs` CA, gets a token with the JWT grant and reads
   `/oauth/userinfo`. A scripted HTTP client completes the authorization
   code flow with PKCE, with and without TOTP, and refreshes the token.
2. `make lint`, `make deny`, `make test` and `make test-pg` pass, and
   `storetest` covers every new store method on both drivers.
3. The isolation suite passes: no token, code, refresh token, consent or
   login session of one account or user works for another.

## 2. Non-goals

- Everything the brief lists as out of scope: bring-your-own OIDC, groups
  and permission profiles, sign-up and quotas.
- **REST operations.** `/restapi/*` handlers are Plan 1.3. This plan gives
  1.3 the bearer check and the account guard (§9) and tests them on a
  test-only route.
- **The seal key.** `keys rotate` gains the token-signing key only; the
  seal key and its rotation are Plan 1.6, with `account.seal_key_id`.
- **The implicit grant** (`response_type=token`) and the client
  credentials grant. They are not in design §2.1; both are refused with
  the RFC 6749 error (D-0121).
- **Self-service TOTP enrolment and password change in the browser.**
  Enrolment is a CLI command in this plan (§7.3).
- **A JWKS endpoint.** Access tokens are validated only by signxline
  itself (design §5.3: their format is not part of the contract).
- **Email** of any kind (Plan 1.5).

**Anti-goals** (a failure even if every test passes):

- A token, secret, code, password, TOTP secret or private key in a log,
  in `Debug` output, in an error message or in the repository.
- An OAuth endpoint that answers on a host that is not a configured OAuth
  host, or over plain HTTP outside `dev` mode on loopback.
- A refresh token, code or login session that works twice where the
  design says once.

## 3. Approaches considered

1. **Hand-written OAuth on vetted primitives (chosen).** The grants are
   small and fixed by the design, and DocuSign's SDKs depend on exact
   details (the `aud` rule of D-0001, the scope and consent rules of
   D-0008, `consent_required`). The primitives come from `aws-lc-rs`, which is
   already in the tree through rustls (§10).
2. **A general OAuth server library.** None of the Rust ones found serves
   the JWT bearer grant with DocuSign's claim rules and the consent error
   without patching; an extra layer would hide exactly the
   behaviour the SDKs test.
3. **An external identity provider** (Keycloak, Ory). Bring-your-own OIDC
   is sub-project 3. Built-in users are a sub-project 1 goal, so that
   `make dev` needs nothing else.

## 4. Crates and layout

- **`crates/signxline-oauth` (new).** The grants, token issuing and
  checking, PKCE, TOTP, password hashing, the login and consent pages,
  and an axum `Router` for `/oauth/*`. It depends on `signxline-core` and
  `signxline-store`, never on `apps/signxline`.
- **`crates/signxline-core`.** New ID types (`IntegrationKeyId`) and the
  pure checks that need no I/O: scope parsing, redirect-URI matching,
  PKCE verification, TOTP code computation.
- **`crates/signxline-store`.** The tables of §5, their `Tx` methods, and
  `storetest` cases for each.
- **`apps/signxline`.** Configuration (§6), TLS serving and host routing
  (§8), the CLI commands (§7), the seed file additions, and wiring the
  OAuth router into `serve`.

## 5. Data

One new migration, numbered at merge time (CONTRIBUTING, "Migration
numbers"), in both folders. Physical names are the builder's; the logical
content:

| Table | Content |
|---|---|
| `app_user` (new columns) | `totp_secret` (wrapped under the instance master key, NULL when off), `totp_last_step` (replay guard) |
| `integration_key` | `id` (GUID, the `client_id`), `account_id`, `name`, `redirect_uris` (JSON list), `allowed_scopes` (JSON list), `created_at` |
| `integration_key_secret` | `id`, `integration_key_id`, `secret_hash`, `created_at` |
| `integration_key_rsa` | `kid` (GUID), `integration_key_id`, `public_key` (SPKI DER), `created_at` |
| `consent` | `user_id`, `integration_key_id`, `scopes` (JSON list), `granted_at`; one row per pair, widened by later grants |
| `auth_code` | `code_hash`, `integration_key_id`, `user_id`, `redirect_uri`, `scopes`, `code_challenge`, `refresh_family_id`, `expires_at`, `used_at` |
| `auth_request` | `id`, `session_hash` (pre-login or login), the validated request of §7.3, `expires_at` |
| `refresh_token` | `token_hash`, `family_id`, `integration_key_id`, `user_id`, `scopes`, `expires_at`, `used_at`, `revoked_at` |
| `login_session` | `session_hash`, `user_id`, `created_at`, `expires_at`, `totp_passed` |
| `signing_key` | `kid`, `purpose` (`token` now; 1.6 may add `seal`), `alg` (`ES256` only in sub-project 1, design §5.3), `private_key` (PKCS#8, wrapped under the master key), `public_key`, `created_at`, `retired_at` |

- **Secrets, codes, refresh tokens and session IDs** are 256-bit random
  values, shown once, stored only as SHA-256 hashes and compared in
  constant time. A slow hash adds nothing for values of that entropy;
  passwords keep argon2id from Plan 1.1.
- **TOTP secrets and private keys** are encrypted under the instance
  master key with AES-256-GCM, as design §4 asks. Plan 1.1's `KeyRing`
  wraps only 32-byte account keys, so this plan adds a `KeyRing` method
  for secrets of any length, built on Plan 1.1's `seal` and `open`. Its
  associated data names the purpose and the owner: the user ID for a TOTP
  secret, the `kid` for a signing key (D-0122).
- **Plan 1.1's design** lists `user.totp_secret` under sub-project 3. The
  brief and design §5.4 put password and TOTP login in this plan, so this
  plan adds it; the pull request names the difference.
- **Clean-up:** Plan 1.1's queue has no scheduler. The worker role gains
  a small loop that, once an hour, enqueues one clean-up job with a dedupe
  key for that hour, so several workers enqueue it once. The job deletes
  expired codes, pending requests and login sessions, and refresh tokens
  that are expired or revoked. This covers OAuth data only; general
  retention stays with #32.

## 6. Configuration

New sections, each with `SIGNXLINE_*` overrides like the rest:

```yaml
hosts:
  oauth: [auth.example.com]      # at least one; the accepted JWT aud values
  rest: [api.example.com]        # base_uri in userinfo is the first one
server:
  tls:
    cert_file: /etc/signxline/tls.crt
    key_file: /etc/signxline/tls.key
limits:
  login_per_minute: 10           # per user and per IP, see §8.3
  token_per_minute: 60
```

- **`serve` with role `api` or `all` refuses to start** (with a message
  naming the setting) when `hosts.oauth` or `hosts.rest` is empty, when a
  host appears twice in one list, or when `server.tls` is missing outside
  `dev` mode. One name may be in both lists (an OAuth and REST host may
  share a listener, design §5.1). In `dev` mode plain HTTP is allowed only
  when `server.listen` is a loopback address. Other commands (`migrate`,
  `seed`, `user create`, `serve --role worker`) do not need these
  sections, so `load_config` does not check them.
- Lifetimes are not configurable in this plan: access tokens 1 hour
  from the JWT grant (D-0008) and 8 hours from the code and refresh
  grants (design §5.3), codes 2 minutes (design §5.3), refresh tokens 30
  days from the code exchange, each successor keeping its predecessor's
  expiry unless the family holds `extended`, which renews it to 30 days
  (D-0123), login sessions 8 hours.

## 7. Behaviour

### 7.1 Host routing

`/oauth/*` and `/logout` answer only when the request's host (`Host`, or `:authority`
on HTTP/2, port removed, compared without case) is a configured OAuth
host; any other host gets `404` with no body detail (D-0120). The REST
host check is the same shape and is wired in 1.3.

### 7.2 `POST /oauth/token`

Errors use RFC 6749 §5.2: `400` with `{"error": …, "error_description": …}`,
or `401` with `WWW-Authenticate: Basic` for `invalid_client`. The
description never echoes a submitted value.

**JWT bearer** (`grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer`,
`assertion=…`), as design §5.2:

- Header `alg` is exactly `RS256`; anything else is `invalid_grant`,
  the C# alias of D-0007 included (the contributor's ruling of 2026-12-16,
  below). `kid` is optional: without it every RSA key of the
  integration key is tried. Verification is RSASSA-PKCS1-v1_5 with
  SHA-256, public-key operations only (D-0009), keys of 2048 to 8192 bits.
- `iss` is an integration key ID; `sub` an active user GUID; `aud`
  exactly a configured OAuth host (D-0001); `iat` and `exp` present, `exp`
  after `iat` and at most 7200 s after it (D-0008). With 60 s of leeway: refused
  when `exp` < now − 60, when `iat` > now + 60, or when an `nbf`, if
  present, is > now + 60. `scope` is required and space-separated.
- **Scopes:** `signature`, `impersonation` and `extended` are recognised;
  others are accepted, dropped from the token and logged. Design §2.1 says
  each is "logged as a decision"; this spec reads that as one D-0124 entry
  covering the rule, plus a runtime log line per unrecognised scope, not a
  `decisions.md` entry per scope name. `impersonation` is not required in the request
  (D-0008). A recognised scope outside the key's `allowed_scopes` is `invalid_scope`.
- **Consent:** if no consent row of this user for this key covers every
  recognised requested scope and `impersonation` (also when the request
  does not name it, D-0008), the answer is `400
  {"error":"consent_required"}` (design §5.2).
- The response is `access_token`, `token_type` `Bearer` and `expires_in`
  (3600: the token lasts one hour, D-0008), with no refresh token.
- D-0008 is binding for this plan (brief, "Decisions needed"); D-0007
  is proposed by the brief and, by the ruling below, not built. Both entries ask for a check against DocuSign's public JWT
  grant documentation in Plan 1.2, so the plan's first task reads it and
  adds the citations. If the documentation contradicts either one, that
  goes to the maintainer on #3. The
  same task checks the userinfo fields (§7.4) and the refresh-token
  lifetime (D-0123). Done in Task 1 (2026-12-15): the scopes page calls
  `impersonation` required for the JWT grant, which contradicts D-0008,
  and the documentation is silent on the alias of D-0007; both went to the
  maintainer on #3 (2026-12-16). While #3 waits, the contributor ruled on
  2026-12-16: the alias is left out (RS256 only, as CLEAN_ROOM's "Confirm
  before building" asks; it can be added if the maintainer confirms it),
  and D-0008's scope rule is built as the brief decides. A maintainer
  answer that differs goes back to the contributor before it changes either
  rule. The pages also led to corrections that are not D-0007
  or D-0008 rules: the assertion lifetime, the JWT token's lifetime, the
  consent that must cover `impersonation`, §7.4, §7.5 and D-0123.

**Authorization code** (`grant_type=authorization_code`):

- A key with at least one secret is **confidential**: it must
  authenticate with HTTP Basic, and `client_id` in the body, if sent, must
  match. A key with no secret is **public**: it sends `client_id` and
  must have used PKCE.
- The code must exist, be unused, unexpired, issued to this key, and
  `redirect_uri` must equal the one in the request that issued it. If the
  code carries a challenge, `code_verifier` must match it under S256; a
  `code_verifier` sent for a code without a challenge is `invalid_grant`
  (no PKCE downgrade).
- A code that is presented twice is refused, and the refresh-token family
  issued from it is revoked: `auth_code` records that family's ID (RFC
  6749 §4.1.2). Access tokens already issued from it stay valid until
  they expire (at most 8 hours), since the bearer check keeps no list of
  revoked tokens.
- The response adds `refresh_token`.

**Refresh** (`grant_type=refresh_token`): client authentication as above;
the token must be live and belong to this key. It is marked used and a
new one of the same family is issued. Presenting a used token revokes
the whole family (design §5.3). `scope`, if sent, may only narrow. The
new token keeps the used one's expiry, unless the family's scopes hold
`extended`: then it lasts 30 days from this refresh (D-0123).

The user's status and the key are checked again on every grant: a
disabled user or a deleted key gets `invalid_grant`.

### 7.3 `GET /oauth/auth`, login and consent

- **Parameters:** `response_type=code`, `client_id`, `redirect_uri`,
  `scope`, `state`, and optionally `code_challenge` with
  `code_challenge_method=S256` (`plain` is refused), and `prompt=login`.
- An unknown `client_id` or a `redirect_uri` that is not exactly one of
  the key's registered URIs gets an error page and **no redirect**. Every
  other error redirects to the URI with `error` and `state`.
- **Login:** a server-rendered form (email, password) and, when the user
  has TOTP, a second form for the 6-digit code. Codes are RFC 6238, SHA-1,
  30 s steps, one step of drift either way; a code of a step at or before
  `totp_last_step` is refused. Accepting a code is one conditional update
  (`… WHERE totp_last_step < :step`), so two concurrent uses of one code
  cannot both pass. A wrong email and a wrong password give the
  same message and take about the same time (a dummy argon2 check).
- **The pending request:** once `/oauth/auth` has validated its
  parameters, it stores them server-side (key, redirect URI, recognised
  scopes, `state`, challenge), keyed to the pre-login or login session,
  for at most 10 minutes. Later forms refer to it by an opaque ID; there
  is no `return_to` URL parameter. The consent POST and the code issue
  read the stored request and check the key and redirect URI again.
- **Request checks:** a recognised scope outside the key's
  `allowed_scopes` redirects with `invalid_scope`. A public key (no
  secret) without `code_challenge` redirects with `invalid_request`.
- **Session:** a cookie `__Host-signxline_session`, `Secure`, `HttpOnly`,
  `SameSite=Lax`, `Path=/`, 8 hours. The pre-login cookie that carries the
  CSRF token and the pending request has the same attributes and prefix
  and lasts 10 minutes. A new session ID is issued when the password
  succeeds and again when TOTP passes, and the pre-login cookie is
  deleted then (no session fixation). For a user with TOTP, a session
  with `totp_passed` false may only post the TOTP form: it never reaches
  consent or a code. After 5 wrong TOTP codes that session is deleted.
  `prompt=login` ignores an existing session. In `dev` mode over plain
  HTTP the cookies drop `__Host-` and `Secure`.
- **Consent:** when the user's consent row does not cover the requested
  recognised scopes, a consent page names the integration key and the
  scopes; "Allow" widens the row, "Deny" redirects with `access_denied`.
- **Who may sign in:** any active user may consent to any integration key.
  The key's `account_id` is its owner for administration; it does not
  limit users. A token carries the signed-in user's own memberships only,
  whichever account owns the key, and the isolation suite (§11) checks
  that a key of account A used by a user of account B reaches B only.
- **CSRF:** every form carries a synchronizer token bound to the session
  or the pre-login cookie and checked on POST (design §13).
- **Pages:** original HTML and CSS, no third-party assets, no inline
  script, a strict `Content-Security-Policy`, `frame-ancestors 'none'`,
  `Referrer-Policy: no-referrer`, and `Cache-Control: no-store`.
- **TOTP enrolment:** `signxline user totp enable --user <id>` prints an
  `otpauth://` URI once; `user totp disable` removes it (D-0125).

### 7.4 `GET /oauth/userinfo`

With a valid access token: `sub`, `name`, `given_name`, `family_name`,
`created` (the user's creation time, RFC 3339 UTC), `email`, and
`accounts`, each with `account_id`, `account_name`,
`is_default` and `base_uri` = `https://` + the first REST host (design
§5.1; `https://` also in `dev` mode, since the SDKs build URLs that way). `given_name` and
`family_name` split the stored name at its last space (D-0126). The field set was checked against DocuSign's public
userinfo documentation in the plan's first task; its optional
`organization` is left out, as sub-project 1 has no organisations.

### 7.5 `GET /logout`

The documented address is `/logout`; `/oauth/logout`, the name design §5
gives, is the same handler. Both are on OAuth hosts only (§7.1). It
deletes the login session and clears the cookie. It redirects to
`redirect_uri`, with `error=logout_request` added to its query, only when
`response_mode=logout_redirect` is sent and `redirect_uri` is exactly a
registered redirect URI of the integration key named by `client_id`;
otherwise it shows a plain "signed out" page (D-0127). `response_type`
and `scope` are accepted and ignored. The documented variant without
`response_mode`, which sends the browser on to the sign-in page, is not
offered.

### 7.6 Signing keys

- **Access tokens** are JWTs signed with ES256 (design §5.3, D-0009) by
  the live `token` key, `kid` in the header. Claims: `iss` =
  `https://` + the first OAuth host, `sub`, `scope`, `iat`, `exp`, the key's
  `client_id`, a random `jti`, and the account IDs of the user's
  memberships at issue time (design §5.3). Those are informational: the
  bearer check (§9) reads the current memberships.
- **First key:** `serve` with role `api` or `all` creates one when none is
  live, with an insert that a unique constraint on the live `token` key
  makes safe when several API processes start at once.
- **`signxline keys rotate token`** creates a new live key and retires
  the old one. A retired key verifies tokens until `retired_at` plus 8
  hours, then is ignored. Lookup by `kid` considers `purpose = token`
  only, and the algorithm comes from the stored key, never the header.

### 7.7 Administration commands

Design §14 lists `consent grant` and `keys rotate`; this plan adds what
§5 needs to manage keys and TOTP, beyond that list:

- `signxline integration-key create --account <id> --name <n>
  [--redirect-uri <u>]… [--scope <s>]…` prints the new key ID.
- `signxline integration-key secret add|remove`, printing a new secret
  once; `integration-key rsa add --pem <file>|remove --kid <kid>`.
- `signxline consent grant --user <id> --key <id> --scope <s>…`.
- `signxline user totp enable|disable --user <id>` (§7.3).
- `seed` gains integration keys (redirect URIs, scopes, RSA public keys
  as PEM, no secrets) and consents, as design §5.4 lists; Connect configs
  stay with Plan 1.7.

## 8. Transport and abuse

### 8.1 TLS

`serve` terminates TLS itself with rustls (already in the tree), on the
main listener, with TLS 1.2 and 1.3 only, and sends HSTS on TLS
responses (design §13). `axum::serve` takes no TLS, so this is an accept
loop over `tokio-rustls` and `hyper-util` that keeps Plan 1.1's graceful
shutdown. The metrics listener stays plain and should stay on
loopback, as in Plan 1.1. A certificate that cannot be read stops
startup.

The accept loop serves at most `server.max_connections` connections at
once (default 512), handshakes included; further clients wait in the
listen queue. It closes a connection that has had no request in flight
for `server.idle_timeout_secs` (default 60). HTTP/2 has no header timeout,
and a peer that answers keep-alive pings could otherwise hold a file
descriptor forever; enough such peers would use up the process's open
files, and then no client could connect (PR 50 review). `serve` refuses 0
for either setting.

Requests in flight are limited too (#54). A request body that makes its
handler wait `server.request_body_timeout_secs` (default 60) for its
next part fails, and the request gets `408 Request Timeout` (with
`Connection: close` on HTTP/1; the handler's error body and headers
stay); a body that keeps arriving, however slowly, is not cut off, nor is
one that waits while another body on the same HTTP/2 connection arrives.
Response bodies go to hyper in 16 KiB pieces, so that a large response
the client does not read stays in flight. A request in flight for
`server.request_timeout_secs` (default 1800), from when it reaches the
service until its response body is sent in full or dropped, loses its
connection, on HTTP/2 with the other requests on it: this covers a body
that never quite stalls, a handler that hangs and a client that stops
reading the response. The default fits the largest request body of the
default `api` limits (about 141 MB) at about 0.63 Mbit/s; raise it with
`api.envelope_max_bytes`. HTTP/1 request heads have 10 s. An HTTP/2
stream whose head never completes never reaches the service, so it is
not in flight and the idle timeout closes a connection that holds
nothing else; the HTTP/2 limits are set explicitly (16 KiB per request
head, 200 streams at once, 20 streams reset before they are served, 1024
reset by the server). `serve` refuses 0 for either timeout. All these
limits are for the TLS listener only, and they are for all clients
together: one client can still hold a connection for up to the request
timeout, and many connections at once. A proxy with per-client limits in
front of a listener exposed to the internet covers that.

### 8.2 `signxline dev certs`

Writes a throwaway CA and a leaf certificate for the given names (default
`localhost` and `127.0.0.1`) to `--out <dir>`, with ECDSA P-256 keys, the
private keys mode `0600`. It refuses to overwrite files without
`--force`. It prints how to trust the CA for each runtime, with the
methods D-0001 recorded as working for the SDKs: Node
`NODE_EXTRA_CA_CERTS`; Python, appending the CA to certifi's
`cacert.pem` (the SDK ignores `REQUESTS_CA_BUNDLE` and `SSL_CERT_FILE`);
Java, a PKCS12 truststore passed with `-Djavax.net.ssl.trustStore`; .NET
and other tools, the system store (`update-ca-certificates` or the
platform's equivalent). It never offers DocuSign host names: those and
their CA exist only inside the test containers (D-0001).

### 8.3 Rate limits

In-process token buckets keyed by account, user and IP as design §5.4
says, where each is known: login by user and by IP; TOTP by user (with
the 5-failure session limit of §7.3); token by integration key, by the
key's account and by IP. The key's and the account's buckets are charged
only once the client has authenticated; a public key, which has no secret
and a public client ID, only has its own bucket checked when it is named,
and charged once its grant has succeeded (D-0128). Login counts by user
for a browser without a valid device cookie for that email; a completed
sign-in sets one, bound to that email, and a browser that sends it counts
in a bucket of its own, so that nobody without it can lock out a browser
that signed in there within 30 days. A new browser is still limited by
the user's bucket (D-0128). The IP is the connection's peer address; a
trusted-proxy setting for `X-Forwarded-For` is left to the plan that
adds a reverse-proxy guide. Over the limit is `429` on the token endpoint and a plain
"try again later" page on the login pages, with `Retry-After`. Buckets are
per process: a deployment with several API processes multiplies the
limit by their number, which the operations guide says (D-0128). The
access-code limit is Plan 1.5's.

## 9. For Plan 1.3: the bearer check

`signxline-oauth` exports an axum extractor that:

1. reads `Authorization: Bearer`, checks the ES256 signature against the
   `token` signing keys by `kid` as §7.6 says, and checks `iss` and
   `exp`;
2. reads the user from the store on each request and refuses a user who
   is no longer active;
3. gives the handler a `Principal` with the user, the scopes and the
   account IDs the user is a member of now, read from the store, not
   from the token (D-0129).

An account guard takes `{accountId}` from the path and answers `401`
`USER_AUTHENTICATION_FAILED` when the principal is not a member (design
§5.4; the error body format is 1.3's error model, so this plan returns the
code through a small error type 1.3 maps). The isolation suite (§11) runs
every OAuth endpoint, and the guard on a test-only route, with
credentials of another user and another account.

## 10. Dependencies

- **`aws-lc-rs`** (ISC AND (Apache-2.0 OR ISC), already in `Cargo.lock`
  through rustls): RSA PKCS#1 v1.5 verification, ECDSA signing and
  verification, HMAC-SHA1 for TOTP, and random bytes. It has no RSA
  private-key path we use, which keeps D-0009.
- **`rustls`, `tokio-rustls`, `hyper-util`** (in the lock already, new as
  direct dependencies) for the TLS listener.
- **`rcgen`** (MIT OR Apache-2.0, to be confirmed in the plan) for
  `dev certs`, with `default-features = false` and its `aws_lc_rs`
  feature. It is the one crate not yet in the lock.
- Every crate that becomes a direct dependency is named in the pull
  request, also when it was already in the lock.
- No JWT library: the two token shapes are fixed, and the alg alias of
  D-0007, should the maintainer confirm it, is not something JWT libraries
  accept.
- Every new crate is checked with `make deny` and `deny.toml` unchanged,
  and named with its licence and reason in the pull request.

## 11. Testing

- **Unit:** PKCE (RFC 7636 appendix B vector), TOTP (RFC 6238 appendix B
  SHA-1 vectors), assertion checks (each claim rule, the leeway edges, the
  refused alg alias, a key of the wrong integration key), scope parsing, redirect
  matching, refresh rotation and family revocation.
- **Store:** `storetest` cases for every new method on SQLite and
  PostgreSQL, including the single-use code, the refresh token and the
  TOTP step under two concurrent connections, and the first-key insert.
- **HTTP:** the router driven in-process: each grant's success and each
  error code, the login and consent pages (CSRF refused, `prompt=login`,
  TOTP replay refused), host routing, headers (CSP, HSTS, `no-store`).
- **Isolation:** every endpoint with a token, code, refresh token,
  session or consent of another user or account.
- **SDK smoke:** a script under `spikes/` (as Spike D) runs the four SDKs'
  JWT grant and `userinfo` in containers against a local instance. Like
  Spike D, it makes its CA and any host mapping inside the containers per
  run and never commits them (D-0001).
  CI runs it only if the maintainer wants it there; it is documented and
  run by hand otherwise.
- **Logs:** a test captures the logs of a full authorization code flow
  and fails if a password, code, token or secret appears.

## 12. Delivery

Like Plan 1.1, the work comes as several pull requests on stacked
branches, each reviewable alone, the last saying `Closes #3`:

1. data and keys: the migration, store methods, the token-signing key and
   `keys rotate`, integration keys in `seed`, `consent grant`;
2. the JWT grant, access tokens, the bearer check and `userinfo`;
3. the authorization code flow: login, TOTP, consent, refresh, logout;
4. TLS serving, `dev certs`, rate limits, the isolation suite and the SDK
   smoke script.

## 13. Decisions to log (D-0120 to D-0129)

| ID | Decision |
|---|---|
| D-0120 | `/oauth/*` and `/logout` on a host that is not a configured OAuth host are `404`. |
| D-0121 | The implicit and client credentials grants are refused (`unsupported_response_type`, `unsupported_grant_type`). |
| D-0122 | TOTP secrets and signing keys are encrypted under the instance master key, with the purpose and the user ID or `kid` as associated data. |
| D-0123 | Refresh tokens last 30 days from the code exchange and rotate on use; a successor keeps its predecessor's expiry unless the family holds `extended`. |
| D-0124 | Unrecognised scopes are accepted, left out of the token and logged once per integration key. |
| D-0125 | TOTP enrolment is by CLI in sub-project 1. |
| D-0126 | `given_name` and `family_name` split `name` at its last space; `created` is added and `organization` left out. |
| D-0127 | Logout (`/logout`, `/oauth/logout`) redirects only with `response_mode=logout_redirect` and only to a registered URI of the named integration key. |
| D-0128 | Rate limits are per process in sub-project 1, keyed by the peer address. |
| D-0129 | The bearer check reads memberships and user status from the store on each request, not from the token. |

Each entry also cites what the public documentation says, or says that it
is silent, as CLEAN_ROOM "Provenance" asks.

## 14. Calls made in this document (open to change)

- Hand-written grants on `aws-lc-rs` rather than a JWT or OAuth library.
- Secrets, codes and tokens hashed with SHA-256, not argon2id.
- The four-pull-request split.
- The rate limit numbers and per-process buckets.
- CLI-only TOTP enrolment.

## 15. Left to the builder

Physical schema and names, page wording and styling within design §5.4,
the token bucket implementation, the clean-up job's schedule, and the
exact module layout of `signxline-oauth`.
