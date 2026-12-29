# Plan 3.1 — Bring-your-own OIDC Implementation Plan

> **For agentic workers:** implement this plan task by task, as CONTRIBUTING §4
> describes. Steps use checkbox (`- [ ]`) syntax.

**Goal:** People sign in to signxline with their organisation's OpenID provider, and SDK
flows, the console and invitations work for them as for anyone.

**Architecture:** `signxline-oauth/src/oidc/` has the provider's client (metadata, keys,
token, ID token) and the two addresses `start` and `callback`. The callback ends in the
same session step as the password. The store maps issuer and subject to a user.

**Spec:** [`2026-12-29-signxline-plan-3.1-byo-oidc-design.md`](../specs/2026-12-29-signxline-plan-3.1-byo-oidc-design.md)
("the spec"). Where the two differ, the spec wins and the plan is corrected.

## Global Constraints

- No token, code, claim, address, `state`, nonce, verifier or secret in a log, an error or
  a page. Logs have the step and a fixed kind.
- No request to the provider before the callback's cookie, `state` and `iss` are checked,
  and none inside a store transaction.
- Lock order as in Plan 3.2: account rights, invitation, user.
- Link, session and rebind are one transaction (spec §5, step 5).
- Times come from the `Clock`. No test depends on speed; count requests, not seconds.
- Store tests run on both databases. New `Tx` methods are listed in
  `crates/signxline-api/tests/common/mod.rs`.
- No new dependency besides `reqwest`, `rustls-native-certs` and `url`, which the
  workspace has, for `signxline-oauth`.
- Without `oidc` in the configuration, every page and answer is byte for byte as before,
  except for unused rules in the stylesheet.
- Each task is test first, ends with its own tests and `make lint`, then one signed-off
  commit with "Part of #17."

## Delivery

One pull request, `Closes #17`. The migration takes its number at the merge; here 0029.

## Review Focus

- Can any claim lead into a user who isn't theirs? (Tasks 1, 4)
- Can a callback be used by another browser, twice, or for another request? (Task 4)
- Is a token accepted that §6 refuses? (Task 3)
- Does a password still open anything with `password_login: false`? (Task 5)
- Can a slow or hostile provider hold up password sign-ins or memory? (Task 3)

---

### Task 1: Migration, store and command line

**Files:** create `migrations/{sqlite,postgres}/0029_identity.sql`,
`crates/signxline-store/src/identity.rs`; modify both drivers, `storetest`,
`apps/signxline/src/{cli,admin}.rs`.

**Interfaces:**

- `user_identity(issuer, subject, user_id, linked_at)`, primary key issuer and subject,
  unique issuer and user; `identity_permit(user_id, expires_at)`;
  `oidc_attempt(state_hash, request_hash, pre_hash, expires_at)`, one per request;
  `force_login_at` on the pending authorization request
- `struct Identity { issuer, subject, user_id, linked_at }`
- `Tx::identity(issuer, subject) -> Option<Identity>`, `Tx::identities_of(user)`,
  `Tx::insert_identity(&Identity) -> bool` (false on a conflict),
  `Tx::delete_identity(issuer, user) -> bool`,
  `Tx::invitation_for(email, now)` (the oldest open one, then read again under its lock),
  `Tx::permit_identity(user, until)`, `Tx::take_identity_permit(user, now) -> bool`,
  `Tx::put_oidc_attempt(..)`, `Tx::take_oidc_attempt(state_hash, pre_hash, now) -> Option<request_hash>`
- `Tx::rebind_auth_request` and `rebind_console_pending` get `now` and refuse a request
  that has run out, and one with `force_login_at` for an older sign-in
- `signxline user identity {list,link,allow,unlink}`

**Tests:** `one_user_per_subject`, `one_subject_per_user_and_issuer`,
`subjects_differ_by_case`, `unlink_ends_sessions`, `a_permit_works_once`,
`an_attempt_is_taken_once`, `no_rebind_after_expiry`, `no_old_session_for_a_forced_login`,
the upgrade from 0028, the four commands with an unknown user, a taken subject and no `oidc` section.

- [x] Tests, code, commit

**Implementation choices.** Both pending tables have nullable `force_login_at`. Console
requests leave it unset. Rebind checks the stored session's original `created_at`.
`invitation_for` returns the account and code hash for `use_invitation`, breaking ties
by invitation ID. Permits cover active users without a link at any issuer. Manual
linking clears the permit. Unlink also revokes access when the link is already gone.
List prints quoted issuer and subject plus link time. Allow prints the eligible count.
Only link and unlink need the issuer.

### Task 2: Configuration

**Files:** create `crates/signxline-oauth/src/oidc/config.rs`; modify
`apps/signxline/src/{config,server}.rs`, `state.rs`.

**Interfaces:** `OidcConfig` as in spec §4, `OidcConfig::check(dev, oauth_url) -> Result<Provider settings, OidcConfigError>`;
`OAuthState.oidc: Option<Arc<Oidc>>`, `Oidc::password_login()`.

**Tests:** each refusal of spec §4 with its message, the environment variables, `Debug`
without the secret, a server that starts while the provider is down.

- [x] Tests, code, commit

**Implementation choices.** Default to Basic and password login on. Keep issuer text
verbatim, allow localhost alongside loopback IPs in dev, strip trailing CR/LF from
secret files and validate PEM bundles locally. The app checks OAuth host membership
and passes the checked settings to the API. Workers need no provider files.

### Task 3: The provider's client and the ID token

**Files:** create `oidc/{client,jwks,id_token}.rs` and the test provider
`oidc/testing.rs` (behind `cfg(test)` or the crate's test feature).

**Interfaces:**

- `Client::authorize_url(&Ask) -> Result<Url, OidcError>`,
  `Client::exchange(code, verifier) -> Result<Tokens, OidcError>`,
  `Client::claims(&Tokens, &Expect) -> Result<Claims, OidcError>`
- `struct Expect { nonce, now, signed_in_after: Option<OffsetDateTime> }`,
  `struct Claims { subject, email, email_verified }`; no `Debug` on tokens and claims
- `enum OidcError { Metadata, Keys, Token, IdToken(&'static str), Late }`

**Tests:** a table with one fault each for metadata, the token answer and every rule of
the ID token in spec §6; too large, redirecting and never-ending answers; key rotation;
unknown `kid` twice in a minute makes one request; ten callbacks at once make one
fetch, also when it fails, and none starts in the 5 seconds after.

- [x] Tests, code, commit

### Task 4: `start` and `callback`

**Files:** create `oidc/{start,callback}.rs`; modify `routes.rs`, `login.rs` (its session
step becomes shared), `limits.rs`, `authorize.rs`, `pages.rs`.

**Interfaces:** `login::begin_session(&mut Tx, …)`, the session step inside the caller's
transaction, used by both ways; `oidc::find_user(&mut Tx, issuer, &Claims, now) -> Result<Found, StoreError>`.

**Tests:** the whole flow for a client and for the console; another browser's cookie;
used, replaced, expired and unknown `state`; one callback twice at once; a request that
runs out during the exchange leaves no link and no session; an unlink at the same time;
a start on another OAuth host; `iss` missing, wrong and not promised; provider error;
each row of spec §7; two first sign-ins at once; TOTP still asked; closed user;
`prompt=login` with old, missing and new `auth_time`; limits; 404 without the section.

- [x] Tests, code, commit

**Implementation choices.** With an `oidc` section the pending request's ID is an HMAC of
its pre-login cookie, so any process can show the form again after a cancelled sign-in.
The 20 seconds end with the provider's part; the database part always answers.

### Task 5: Pages, passwords off and invitations

**Files:** modify `pages.rs`, `pages.css`, `login.rs`, `activate.rs`, `console.rs`.

**Tests:** the three sign-in pages (password, both, provider only) with their policy and
escaping of the name; `POST /oauth/login` refused without a hash check when passwords are
off; an invitation accepted by a new and an existing person each way; an address with an
identity is asked to sign in; no password is ever set when passwords are off, nor with a
form shown before the user got an identity, nor through `user activate`.

- [x] Tests, code, commit

### Task 6: zeroauthy in the harness

**Files:** `tests/conformance/` (compose profile `identity`, seed, `identity.mjs`, signer
action, pin of the image by digest), `CLEAN_ROOM.md`, the workflow's matrix.

**Tests:** the "done when" of the spec, also with TOTP at zeroauthy off and passwords off
at signxline; the check fails when the provider's user is unverified.

- [ ] Tests, code, commit

### Task 7: Documents

`docs/sign-in.md`, README, D-0310 to D-0316, roadmap, paths README.

- [ ] Text, commit
