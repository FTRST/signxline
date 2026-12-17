# Compatibility Matrix

What signxline implements of the DocuSign eSignature REST API v2.1, and
where it knowingly differs. Decisions about undocumented behaviour are in
[decisions.md](decisions.md).

| Surface | Status | Notes |
|---------|--------|-------|
| Storage drivers: SQLite, PostgreSQL 15+ | Implemented | Plan 1.1. One shared test suite runs on both. Not an API surface: the storage behind every API. |
| OAuth: authorization code grant with PKCE, refresh, `/oauth/userinfo` | Implemented | Plan 1.2. Built-in users sign in with a password and, optionally, a TOTP code (enrolled by the command line, D-0125). Refresh tokens rotate; reusing one revokes its family (D-0123). |
| OAuth: JWT bearer grant (RFC 7523) | Implemented, differs | Plan 1.2. The header `alg` must be `RS256`; the C# SDK's alias URI is refused with `invalid_grant` until it is confirmed (D-0007). `impersonation` need not be in the requested scope, but the user's consent must cover it; an assertion valid for more than 7200 s is refused (D-0008). |
| OAuth: implicit grant, client credentials grant | Not offered | D-0121. `response_type=token` redirects with `unsupported_response_type`; other grant types get `unsupported_grant_type`. |
| OAuth: hosts | Differs | `/oauth/*` and `/logout` answer only on configured OAuth hosts; other hosts get `404` (D-0120). |
| OAuth: scopes | Differs | `signature`, `impersonation` and `extended` are recognised; every other scope, `openid` and `cors` included, is accepted, left out of the token and logged (D-0124). No 24-hour refresh variant for single-page apps (D-0123). |
| OAuth: `/oauth/userinfo` fields | Differs | `organization` is left out; `created` is the user's creation time in RFC 3339 with `Z`; `given_name` and `family_name` are split from `name` (D-0126). |
| OAuth: logout | Differs | Only `response_mode=logout_redirect` with a registered redirect URI redirects; otherwise a plain "signed out" page, never the sign-in page (D-0127). |
| OAuth: rate limits | Differs | Per process, on sign-in, TOTP and the token address; several processes multiply them. The hourly `/oauth/userinfo` limits are not adopted (D-0128). |
