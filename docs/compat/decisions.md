# Compatibility Decisions

Behaviors not specified by public documentation, and how signxline resolves
them. Each entry: context, sources consulted, decision, rationale.

D-0003 to D-0006 are reserved by design §16 for later plans and are not yet
written: D-0003 tab default sizes, D-0004 recycle-bin semantics edge cases,
D-0005 ignored request fields, D-0006 error codes where the docs list none.

From D-0100 on, IDs are taken from blocks, so parallel branches don't
collide: Plan N.M owns D-0NM0 to D-0NM9. See
[docs/paths/README.md](../paths/README.md#decision-ids).

<!-- Template:
## D-0001: <title>
- **Context:**
- **Sources:**
- **Decision:**
- **Rationale:**
-->

## D-0001: Test-network host mapping and per-language trust

- **Context:** DocuSign's MIT example suites hard-code
  `account-d.docusign.com` (OAuth) and `https://demo.docusign.net/restapi`
  (REST), and their source must not change. Design §15.2 and roadmap §9.1
  fallback 3 run them in containers on a private network whose DNS maps those
  names to the signxline test instance, which serves a certificate from a
  throwaway test CA. Each language needs its own way to trust that CA, and
  the prescribed ones did not all work.
- **Sources:** `docs/superpowers/spikes/2026-11-06-spike-d-sdk-hosts.md`;
  design §15.2; pinned example commits node `079c5eb2`, python `1795aa63`,
  java `e9aa39ed`, csharp `523695c8`; Python SDK `docusign-esign` 5.4.0
  `client/api_response.py` (urllib3 pool built with
  `ca_certs=certifi.where()`); Java pinned pom (`junit-jupiter-api` without
  `junit-jupiter-engine`, surefire 2.22.2).
- **Decision:** The mapping and the test CA exist only inside the test
  containers, are generated per run, are never committed, are never offered
  outside tests, and signxline never presents those names anywhere else.
  Trust mechanisms:
  - Node: `NODE_EXTRA_CA_CERTS`.
  - Python: append the test CA to the container's certifi bundle
    (`site-packages/certifi/cacert.pem`). `REQUESTS_CA_BUNDLE` and
    `SSL_CERT_FILE` are ignored by the SDK and fail with
    `CERTIFICATE_VERIFY_FAILED`.
  - Java: a PKCS12 truststore via `-Djavax.net.ssl.trustStore` on the test
    JVM.
  - .NET: the container's system store (`update-ca-certificates`).

  Java also runs the unmodified, compiled example tests with the JUnit
  Platform Console Launcher (1.8.2, matching the managed jupiter-api 5.8.2),
  because `mvn -Dtest=... test` runs 0 tests on the pinned pom.
- **Rationale:** Appending to the certifi bundle is container TLS
  configuration inside fallback 3, not a source change. The console launcher
  is a harness runner choice over unmodified compiled tests, so "unmodified"
  holds. Both were observed passing in Spike D; Node and Java need
  `demo.docusign.net` mapped as well because they use a hard-coded REST base.

## D-0002: Coordinate units and rotated pages

- **Status:** Proposed: confirm against developers.docusign.com before Plan 1.4
  builds on it. Design §8 asks for a doc-confirmed D-0002, and no DocuSign
  doc page is cited yet.
- **Context:** Tab and anchor positions are DocuSign 72-DPI pixels, measured
  from the top-left. PDF user space is in points with y up, and pages may
  carry `/Rotate` and a crop box offset. The pinned example PDFs have no
  rotated pages, so DocuSign's behaviour there could not be observed.
- **Sources:** `docs/superpowers/spikes/2026-11-06-spike-a-anchors.md`
  ("Coordinate frames"); controller ruling for Task 6.
- **Decision:** Anchor and tab coordinates are in the displayed (rotated)
  page frame, which is what a sender sees: origin at the top-left, y down,
  crop box offset removed, `/Rotate` applied, 1 unit = 1 point = 1 DocuSign
  pixel. Let the CropBox be (llx, lly, urx, ury) with height
  `crop_h = ury - lly`. For `/Rotate 0`, mapping from PDF user space is a
  y-flip relative to the CropBox: `x = pdf_x - llx` and
  `y_top = crop_h - (pdf_y - lly)`. For `/Rotate 90` on a CropBox of width
  `crop_w` and height `crop_h` (displayed `crop_h` wide, `crop_w` tall),
  `displayed_x = pdf_y - lly` and `displayed_y_down = pdf_x - llx`; for the
  612 x 792 test page (llx = lly = 0) this is `displayed_x = pdf_y` and
  `displayed_y_down = pdf_x`. The vertical reference point of a text run is
  the top of its glyph box: the font descriptor `/Ascent` scaled by the font
  size above the baseline, falling back to the glyph outline top when the
  descriptor has no `/Ascent`. Raw user-space values are kept for diagnostics
  only.
- **Rationale:** Consistent with a synthetic /Rotate 90 test in Spike A; a
  non-zero CropBox origin and /Rotate 180/270 are untested and are Plan 1.4
  test cases. If DocuSign uses the unrotated frame, only rotated pages are
  affected and the fix is local to Plan 1.4.

## D-0007: JWT header alg alias for RS256

- **Status:** Proposed by Plan 1.2's brief ("Decisions needed"), not
  confirmed, and not built. The public documentation does not mention the
  alias, and CLEAN_ROOM ("Confirm before building") asks for behaviour
  learned only from SDK code to be confirmed before it is built. The
  maintainer was asked on #3 (2026-12-16); while that waits, the
  contributor's ruling of 2026-12-16 lets Plan 1.2 go ahead without the
  alias (Decision). The pull request says so and that #3 is open.
- **Context:** The C# SDK labels its RS256 JWT with the header
  `alg` `http://www.w3.org/2001/04/xmldsig-more#rsa-sha256` (the
  System.IdentityModel URI). The signature verified as RSASSA-PKCS1-v1_5 with
  SHA-256 against the generated key.
- **Sources:** `docs/superpowers/spikes/2026-11-06-spike-d-sdk-hosts.md`
  (Results, Findings); C# example `code-examples-csharp` commit `523695c8`
  with `DocuSign.eSign.dll` 8.5.0. The alg URI is set inside the compiled
  package (no readable source, and the example repo has no occurrence of it),
  so: observed in stub log, Spike D (`spikes/.cache/logs/stub-csharp.log`,
  `TOKEN jwt header (raw)` lines). developers.docusign.com `/platform/auth/jwt-get-token`, read
  2026-12-15: the JWT header names the type `JWT` and the algorithm
  RS256, which a service integration should always use; the page says
  nothing about any other value of `alg`.
- **Decision:** The JWT grant accepts only the header `alg` `RS256`. The
  C# URI is refused with `invalid_grant`, as are `none` and every other
  value. The alias can be added if the maintainer confirms it.
- **Rationale:** The alias was seen only in the C# SDK's traffic, so
  CLEAN_ROOM asks for confirmation before it is built. The cost is known:
  until then, the C# SDK's JWT grant is refused, as Spike D showed it
  sends the URI. The alias would be the same algorithm, so adding it later
  widens acceptance only slightly.

## D-0008: JWT grant: impersonation not required in the request; consent, assertion and token lifetimes

- **Status:** The scope rule is binding for Plan 1.2 by its brief
  ("Decisions needed") but contradicted by the public documentation (see
  Sources); the maintainer was asked on #3 (2026-12-16). While that
  waits, the contributor's ruling of 2026-12-16 builds it as the brief
  decides: the consent must cover `impersonation`, which keeps what the
  documentation protects. The pull request says so and that #3 is open.
  The lifetimes and the consent rule: decided (Plan 1.2).
- **Context:** The Java example's eSignature API type requests the scope
  `"signature"` only (`src/main/java/com/docusign/core/model/ApiType.java:8`,
  used by `src/test/java/tests/common/JWTLoginMethodTest.java:31` in
  `code-examples-java` @ `e9aa39ed`). The same test builds its consent URL
  with `impersonation` (`JWTLoginMethodTest.java:54`). Node, Python and C#
  send `"signature impersonation"`. Plan 1.2 also has to bound how long an
  assertion may be valid (`exp` − `iat`) and choose how long the token it
  yields lasts.
- **Sources:** `docs/superpowers/spikes/2026-11-06-spike-d-sdk-hosts.md`
  (Results, Findings); Java example `code-examples-java` commit `e9aa39ed`
  with `docusign-esign-java` 6.4.0. developers.docusign.com `/platform/auth/jwt-get-token`, read
  2026-12-15: for this grant the scope list *should* include
  `impersonation`, every example sends `signature impersonation`, and the
  advice for `consent_required` is to check that the scope is `signature
  impersonation`; that error stands for missing consent to impersonation
  or a missing scope. `/platform/auth/reference/scopes` (same date) calls
  `impersonation` required for applications that act for users and ties
  it to the JWT grant: a contradiction of this entry's scope rule. Neither
  page says what happens to a request without it. `exp` is required and "defaults" to one hour
  after `iat`, but the examples put it 4000, 6000 and 7000 seconds after
  `iat`; no maximum is stated. The page and `/platform/auth/jwt` (same
  date) say the access token of this grant expires after one hour, with no
  refresh token. RFC 7523 §3 leaves such limits to the server.
- **Decision:** The JWT grant does not require `impersonation` in the
  requested scope. It does require the user's consent for the integration
  key to cover `impersonation`, as well as every recognised scope the
  request names; otherwise `consent_required`. An assertion whose `exp` lies more than 7200 seconds
  after its `iat` is refused (`invalid_grant`). The access token it yields
  lasts one hour (`expires_in` 3600).
- **Rationale:** Requiring the scope in the request would reject the
  Java example's JWT request. Requiring it in the consent keeps what the
  documentation protects: a user who only consented to `signature`, for
  example through the code grant, cannot be acted for by the JWT grant
  without being present. The Java example asks for consent with
  `impersonation`, so it still works. An integration key whose allowed
  scopes leave out `impersonation` can then never use the JWT grant, which
  is intended.
  7200 seconds is the smallest round limit that accepts every documented
  example, and it still bounds how long a captured assertion can be
  replayed. The one-hour token follows the documentation.

## D-0009: Sub-project 1 key algorithms and RUSTSEC-2023-0071

- **Status:** Decided (controller ruling, Plan 1.0 final review).
- **Context:** The `rsa` crate carries RUSTSEC-2023-0071 (Marvin timing
  side channel), which affects RSA decryption and signing with private keys.
- **Sources:** `docs/superpowers/spikes/2026-11-06-spike-c-pades.md`; design
  §5.3 and §10 step 3 (revised after Plan 1.0 review).
- **Decision:** In sub-project 1, seal keys and access-token signing keys are
  ECDSA only (P-256 default, P-384 allowed). Operator-supplied RSA seal keys
  are deferred to a later plan that adopts a constant-time RSA backend. RSA
  is used only to verify RS256 JWT-grant assertions (public-key operations).
- **Rationale:** With no RSA private-key operations, `deny.toml` may ignore
  RUSTSEC-2023-0071 with that justification (Plan 1.1), and must avoid the
  `cms` "builder" RSA signing paths. Cost if wrong: operators holding
  RSA-only seal certificates wait for a later plan.

## D-0120: OAuth addresses only on OAuth hosts

- **Status:** Decided (Plan 1.2).
- **Context:** One listener may serve OAuth and REST hosts together
  (design §5.1). Plan 1.2 decides what a REST host answers on the OAuth
  addresses.
- **Sources:** developers.docusign.com, read 2026-12-15:
  `/platform/auth/jwt-get-token`, `/platform/auth/reference/user-info` and
  `/platform/auth/reference/logout` put `/oauth/token`, `/oauth/userinfo`
  and `/logout` on the account hosts (`account-d.docusign.com`,
  `account.docusign.com`), which are not REST hosts; what a REST host
  answers there is not documented. Spec §7.1.
- **Decision:** `/oauth/*` and `/logout` answer only when the request's
  host (the HTTP/2 authority, else `Host`, port removed, compared without
  case) is a configured OAuth host. Any other host gets `404` with an
  empty body.
- **Rationale:** Login pages, cookies and token issue then live on one
  kind of host only, and a client that sends OAuth calls to a REST host
  fails plainly instead of half working.

## D-0121: No implicit and no client credentials grant

- **Status:** Decided (Plan 1.2).
- **Context:** RFC 6749 defines four grants. signxline offers the
  authorization code grant (with PKCE), refresh and the JWT bearer grant
  (RFC 7523).
- **Sources:** developers.docusign.com, read 2026-12-15:
  `/platform/auth/choose` and `/platform/auth/implicit` say the implicit
  grant is supported for clients that cannot keep a secret but is not
  recommended, and point such clients to the public authorization code
  grant; the pages describe no client credentials grant for eSignature.
  RFC 6749 §4.2 and §4.4.
- **Decision:** `/oauth/auth` with `response_type=token`, once the client
  and redirect URI are known, redirects with `unsupported_response_type`.
  `/oauth/token` with `grant_type=client_credentials`, or any grant type
  it does not offer, answers `400` `unsupported_grant_type`.
- **Rationale:** The implicit grant hands the token over in the URL, where
  browser history and logs can keep it; the documentation itself
  recommends the public code grant instead, which signxline offers. A
  known difference.

## D-0122: TOTP secrets and signing keys are sealed

- **Status:** Decided (Plan 1.2).
- **Context:** The store holds TOTP secrets and the private keys that sign
  access tokens.
- **Sources:** The public documentation is silent: it describes no server
  storage. Design §5.3 (the instance master key); spec §5.
- **Decision:** Both are encrypted under the instance master key, with
  the purpose and the user ID (TOTP) or the `kid` (signing key) as
  associated data. They are never logged or shown again after they are
  made.
- **Rationale:** A copy of the database alone reveals neither, and the
  associated data stops a sealed value from being moved to another row.

## D-0123: Refresh-token lifetime and rotation

- **Status:** Decided (Plan 1.2).
- **Context:** The authorization code grant returns a refresh token.
  Plan 1.2 decides how long it lasts and what each use does.
- **Sources:** developers.docusign.com, read 2026-12-15: `/platform/auth/confidential-authcode-get-token` and `/platform/auth/public-authcode-get-token`
  say a refresh token lasts "typically around 30 days" after the first
  sign-in, and every use returns a new one: with the `extended` scope the
  new token gets a full lifetime, without it the new token keeps the
  expiry of the original. The public-client page adds that for an
  application registered as a single-page app the new token lasts 24
  hours and cannot be extended.
  `/platform/auth/reference/scopes` (same date) ties `extended` to the
  code grant. RFC 6749 §6 and §10.4.
- **Decision:** A refresh token issued by the code exchange expires 30
  days later. Each use marks it used and issues a successor of the same
  family. The successor keeps the used token's expiry, unless the
  family's scopes hold `extended`: then it expires 30 days after that
  refresh. Presenting a used token revokes the whole family. Sub-project 1
  has no single-page-app registration, so there is no 24-hour variant.
- **Rationale:** This follows the documentation. Rotation with family
  revocation shows a stolen refresh token as soon as two parties use it.

## D-0124: Unrecognised scopes

- **Status:** Decided (Plan 1.2).
- **Context:** Clients may ask for scopes of APIs signxline does not have.
  Design §2.1 asks for each one to be logged as a decision; this entry is
  that decision, for all of them.
- **Sources:** developers.docusign.com `/platform/auth/reference/scopes`,
  read 2026-12-15: `signature`, `extended` and `impersonation` serve the
  eSignature API and the grants; `openid` and `cors` are also listed for
  it; the other scopes belong to other DocuSign APIs (Click, CLM, Admin,
  Rooms and more). The page does not say what a server does with a scope
  it does not know.
- **Decision:** `signature`, `impersonation` and `extended` are
  recognised. Any other scope is accepted, left out of the token, and
  logged once per integration key and scope name in each process (at
  most 32 names per key, names over 64 characters cut, control characters
  escaped). A recognised scope
  outside the integration key's allowed scopes is `invalid_scope`.
- **Rationale:** Refusing unknown scopes would break clients written for
  a wider DocuSign set; the log line shows the operator what was asked.
  `openid` and `cors` have no effect in sub-project 1, so they are treated
  as unrecognised.

## D-0125: TOTP enrolment by the command line

- **Status:** Decided (Plan 1.2).
- **Context:** Built-in users may have a second factor (RFC 6238 codes).
- **Sources:** The public documentation is silent: DocuSign's own sign-in
  and its second factors are not part of the documented API. Spec §7.3.
- **Decision:** `signxline user totp enable --user <id>` prints an
  `otpauth://` URI once; `signxline user totp disable --user <id>` removes
  it. Sub-project 1 has no self-service enrolment page.
- **Rationale:** The smallest surface that is safe: no page can enrol a
  factor for someone else. A page can follow with the console.

## D-0126: User information fields

- **Status:** Decided (Plan 1.2).
- **Context:** signxline stores one `name` per user.
- **Sources:** developers.docusign.com `/platform/auth/reference/user-info`, read 2026-12-15: the
  answer holds `sub`, `name`, `given_name`, `family_name`, `created`,
  `email` and `accounts`; each account has `account_id`, `is_default`,
  `account_name`, `base_uri` and, optionally, `organization`. It
  describes `created` as an ISO 8601 time at which the account was
  created, and its example has fractions of a second and no time zone.
  The page does not say how `given_name` and `family_name` relate to
  `name`.
- **Decision:** `given_name` is `name` up to its last space and
  `family_name` the rest; a name without a space is all `given_name`,
  with an empty `family_name`. `created` is the user's creation time (the
  page's "account holder" is read here as the user; signxline's accounts
  are shared by several users) in RFC 3339 with `Z`, a form of ISO 8601 that
  names its time zone, unlike the example. `base_uri` is `https://` and the first REST host.
  `organization` is left out: sub-project 1 has no organisations.
- **Rationale:** The same field set as the documentation. The split is a
  simple rule, and `name` itself is returned unchanged.

## D-0127: Logout

- **Status:** Decided (Plan 1.2).
- **Context:** Design §5 names `GET /oauth/logout`, which ends the login
  session and redirects to an allowed address.
- **Sources:** developers.docusign.com `/platform/auth/reference/logout`,
  read 2026-12-15: the address is `/logout` on the account host, with
  `client_id` and, optionally, `redirect_uri`, `response_type`, `scope`
  and `response_mode=logout_redirect`. The redirect URI must match one
  registered for the client. With `logout_redirect` the browser goes
  straight to it, with `error=logout_request` added, which means success;
  without it the browser is sent to the sign-in page and the normal flow
  follows later.
- **Decision:** `GET /logout` and `GET /oauth/logout` are one handler, on
  OAuth hosts only (D-0120). It deletes the login session and clears its
  cookie. It redirects to `redirect_uri`, with `error=logout_request`
  added to its query (after `?`, or `&` when it has a query already), only
  when `response_mode` is `logout_redirect`, `client_id` names
  an integration key and `redirect_uri` is exactly one of that key's
  registered URIs. In every other case it shows a plain "signed out" page.
  The variant that sends the browser on to the sign-in page is not
  offered in sub-project 1.
- **Rationale:** Documented clients that use `logout_redirect` work, and
  logout can never redirect to an address the client did not register.

## D-0128: Rate limits per process

- **Status:** Decided (Plan 1.2).
- **Context:** The sign-in and token addresses need limits against
  guessing (design §5.4).
- **Sources:** The pages read on 2026-12-15 for D-0120 to D-0127 describe
  no limit on the sign-in or token addresses. `/platform/auth/jwt-get-token`
  and `/platform/auth/reference/user-info` mention hourly limits on
  `/oauth/userinfo` per user and per integration key, without numbers on
  those pages; sub-project 1 does not adopt them. Spec §8.3.
- **Decision:** Token buckets live in each process: sign-in by email address and by
  client address, TOTP by user, the token address by integration key, by
  its account and by client address. The client address is the
  connection's peer; an IPv6 peer counts by its /64 prefix, the block one
  client usually holds. The token address takes from the integration
  key's and its account's buckets only once the client is authenticated
  (its secret matched, or its assertion's signature verified), since a
  client ID is public: failed attempts count against the client address
  only. A public key has no secret and its client ID is public, so naming
  it only checks that its own bucket is not empty; the bucket is charged
  once its grant has succeeded (a code redeemed, a refresh token rotated),
  and its account's not by these grants. A JWT bearer grant, which proves
  the key by its signature, charges both like any authenticated client.
  Grants served together past an empty bucket are all counted. Charged
  when named, its bucket could be drained by anyone who knows the ID,
  shutting its real users out (review
  of PR 50, 2026-12-17); failed grants of a public key count against the
  client address only.
  Sign-in counts by email address for a browser without a valid device
  cookie for that address, and there every attempt counts, whether a
  user has the address or not, so that a `429` tells nothing of who
  exists. A completed
  sign-in (the password, and TOTP where the user has it) sets a device
  cookie (30 days, an HMAC that binds it to the stored address byte for
  byte, since a store may keep apart addresses that differ only in case);
  a browser that sends one for the address it signs in with counts in a
  bucket of its own for that cookie instead. Counted by address alone,
  anyone who knows an address could keep its bucket empty and lock its
  user out with no end (review of PR 50, 2026-12-17). Charging only
  failed attempts would not prevent that, and never refusing a correct
  password would let guessing go on past the limit: a device cookie
  keeps the limit for everyone without one and spares the user's own
  browsers (OWASP, "Slow down online guessing attacks with device
  cookies"). A new browser, or one whose cookie is for another address,
  is still limited by the address's bucket. What is left: the cookie is
  not stored, so a password change or a disabled user does not void it,
  and logout leaves it; each cookie held gives `login_per_minute`
  guesses a minute of its own. Getting one needs a completed sign-in at
  that address; only a new master key voids them all.
  Over the limit is `429` with `Retry-After` on the
  token address and a "try again later" page on the sign-in pages. The
  token address's body is the usual OAuth error with
  `temporarily_unavailable`, the nearest registered code (RFC 6749
  §4.1.2.1); RFC 6749 names none for its token endpoint.
- **Rationale:** No shared store is needed in sub-project 1. Several API
  processes multiply the limit by their number, which the operations guide
  says.

## D-0129: The bearer check reads the store

- **Status:** Decided (Plan 1.2).
- **Context:** An access token carries the user's account IDs at issue
  time and lasts up to 8 hours.
- **Sources:** The pages read on 2026-12-15 for D-0120 to D-0127 do not
  say whether disabling a user or removing them from an account takes
  effect before a token already issued expires. Design §5.3.
- **Decision:** On each request the bearer check verifies the token's
  signature, expiry and signing key, then reads the user's status and
  memberships from the store. The token's account IDs are informational.
- **Rationale:** A disabled user or a removed membership stops working at
  once instead of hours later, at the cost of one indexed read per
  request.

## D-0140: Coordinates confirmed, and the top of an anchor

- **Status:** Proposed. Completes D-0002 for Plan 1.4.
- **Context:** D-0002 asked for the coordinate unit to be confirmed against
  the public docs before Plan 1.4 builds on it. An anchor also needs a
  vertical reference point.
- **Sources:** developers.docusign.com, eSignature concepts, `tabs/fixed/`
  and `tabs/auto-place/` (read 2026-12-03); Plan 1.4 design §5 and §6.2;
  Spike A.
- **Decision:** The docs confirm that positions are in 1/72 inch, measured
  from the top-left of the page, and that a tab's upper-left corner is
  placed at the point. They say that an anchor tab starts at the first
  character of the anchor string. They don't mention rotated pages, crop
  boxes or the vertical reference point, so D-0002 stands for those: the
  displayed page frame, and the font's `/Ascent` above the baseline. An
  `/Ascent` that isn't above 0, or is above 2000 thousandths of an em, counts
  as missing. Then, or when the font that drew the glyph can't be told apart
  from another with a different `/Ascent`, the top of the glyph's ink is used.
- **Rationale:** The ascent keeps the position the same whichever letter the
  anchor starts with. The choice is in one function, so a correction is
  small.

## D-0141: Anchor matching where the docs are silent

- **Status:** Proposed.
- **Context:** The published specification describes case, whole-word and
  extra-whitespace matching. It doesn't say what happens across lines, in
  annotations or with ligatures, and it contradicts itself on the
  whole-word default.
- **Sources:** `docusign/OpenAPI-Specifications` commit `858a3ae5`,
  `esignature.rest.swagger-v2.1.json`, definition `signHere`
  (`anchorCaseSensitive`, `anchorMatchWholeWord`,
  `anchorAllowWhiteSpaceInCharacters`); Plan 1.4 design §6.
- **Decision:**
  - Whole-word matching is off by default. The property's description says
    so, although one of its examples calls `true` the default.
  - An anchor doesn't match across a line break, or across a gap wider than
    3 em, such as between table columns. A move of more than 0.5 em backwards
    or across the writing direction counts as a line break.
  - A gap wider than 0.2 em counts as one space, unless there is whitespace
    beside it.
  - Extra whitespace is allowed by default: one whitespace character between
    two characters of the anchor, and any number where the anchor has some.
  - Matching isn't case-sensitive by default. Each character is lower-cased by
    itself.
  - For a whole word, the characters beside the match must not be letters or
    digits.
  - Matches don't overlap. Matches of a one-character anchor with nothing
    between them count as one.
  - Whitespace at either end of an anchor is ignored. All whitespace
    characters are equal.
  - Text in annotations and form-field values isn't searched.
  - Hidden, white and tiny text is searched.
  - Ligatures match their letters. Composed and decomposed accents aren't
    unified.
  - Punctuation in the document isn't skipped inside a match. The
    specification says that matching ignores punctuation. This is our
    reading of it, based on its example (`water` matches `water.`).
  - The same text drawn twice within 1 point counts once.
- **Rationale:** Each rule avoids a tab the sender can't explain, such as
  one anchored to the end of one line and the start of the next. Hidden
  text must match because the docs recommend invisible anchors.

## D-0142: Encrypted and damaged PDFs

- **Status:** Proposed.
- **Context:** The public docs read for Plan 1.4 don't say how protected or
  damaged PDFs are handled. The sub-project 1 design §7 refuses PDFs that
  need a password and files that can't be repaired.
- **Sources:** sub-project 1 design §7; Spike B ("Gaps for Task 4"); Plan
  1.4 design §4.
- **Decision:** A PDF that opens with the empty password is accepted, even
  if it restricts editing. Files we write from it aren't encrypted. A PDF
  that needs a password, or uses unknown encryption, is refused. So is a file
  that can't be shown to be plain or decrypted: one with an encryption
  dictionary among its objects that its trailer doesn't name, or with the name
  `/Encrypt` before anything that a reader could take for its value, even in
  the text of a page. The name alone doesn't make a file encrypted. A damaged
  file is accepted if the parser can rebuild it and the file can also be
  rewritten, because stamping and sealing need that. Opening a file checks
  only the first. It is refused if its page tree shows that a page is
  missing or in the wrong place, as after a wrong offset. Plan 1.4b has to
  check the second when it prepares the file, by trying a stamp (Plan 1.4
  design §13).
- **Rationale:** Such a PDF can be read by anyone who has it, and the sender
  has chosen to send it for signature. A stamped or sealed file can't keep
  the old encryption without its owner's key. Nobody would notice a page that
  is missing from a contract without an error.

## D-0143: The look of the envelope-ID stamp

- **Status:** Proposed.
- **Context:** The specification says that an envelope can be stamped with
  its ID. The public docs read for Plan 1.4 don't describe the stamp's
  position, size or wording.
- **Sources:** `docusign/OpenAPI-Specifications` commit `858a3ae5`,
  definition `envelopeDefinition` (`envelopeIdStamping`); sub-project 1
  design §8; Plan 1.4 design §9.
- **Decision:** One line of 7-point Helvetica in black at the top-left of
  every page: left edge 18 points in, top of the capitals 12 points down,
  upright as displayed. The caller supplies the wording, which is our own.
- **Rationale:** The design asks for small text at the top-left. 18 and 12
  points stay inside most printers' margins.

## D-0144: Unusual page boxes, and removing signed fields

- **Status:** Proposed.
- **Context:** The public docs read for Plan 1.4 don't say how pages with
  unusual entries are measured, or what happens to a signature in a form field
  that becomes a tab. Each choice changes where a tab goes, which files are
  refused or what is lost.
- **Sources:** ISO 32000-2, page boxes and rotation, interactive forms;
  hayro-syntax 0.9.0 `src/page.rs`; Plan 1.4 design §5 and §9.
- **Decision:**
  - `/UserUnit` is ignored, for the page size and for positions.
  - A page whose visible box has no area is A4. Sides are at least 1 point.
  - A box with a corner or size that isn't finite makes the whole file
    malformed, and it is refused.
  - A `/Rotate` that isn't a multiple of 90 counts as 0.
  - Removing the form fields also deletes the signatures in them. The caller
    can ask beforehand whether the file has signatures.
- **Rationale:** Positions must fit the page image. hayro renders with these
  boxes and rotations and doesn't apply `/UserUnit`, so any other rule would
  put tabs off the image. Rewriting a file breaks its signatures anyway, and a
  signature that is left in it would look valid to a reader who doesn't check.
