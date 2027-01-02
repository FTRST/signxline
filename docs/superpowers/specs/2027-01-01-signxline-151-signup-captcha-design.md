# A CAPTCHA that can be plugged in for sign-up (#151)

Follow-up to Plan 3.6, §11 ([design](2026-12-30-signxline-plan-3.6-hosted-operations-design.md), §3).

Status: draft of 2027-01-01, on main fc34cb3b. The choices below are the builder's; the maintainer
hasn't seen them. The claim on #151 is unconfirmed. "For the maintainer first" at the end lists
what to look at first.

## Purpose

Sign-up is held back by limits for each client address, each mail address and each day (D-0360).
An operator who sees much abuse may want a CAPTCHA in front of the first step as well.

**Done when:**

- `signup.captcha` in the configuration puts the operator's CAPTCHA on the form that asks for an
  email address, and `POST /oauth/signup` queues no mail unless the provider confirms the answer.
- One configuration shape works with the common "siteverify" providers: hCaptcha, Cloudflare
  Turnstile and Google reCAPTCHA v2. No provider is named in the code.
- Without `signup.captcha` nothing changes: the same pages, the same `Content-Security-Policy`,
  no request to anyone else (tested).
- The page stays usable with a screen reader and keyboard on our side: a heading, a text for
  browsers without script, a clear message when the check fails.

**Out of scope:** a CAPTCHA on the sign-in, the invitation or the link form; a CAPTCHA of our own
(see Approaches, B); scores (reCAPTCHA v3, Turnstile's "action"), which need a threshold per
provider.

**What would make this a failure:** a page that loads something from another site while the
CAPTCHA is off; a secret that reaches a page or a log; a request that gets a mail without a
confirmed answer; a provider that hangs the request; a person with a screen reader who gets no
word about why nothing came.

## Approaches

**A. The siteverify shape (chosen).** The three providers share one protocol: the page loads the
provider's script, a `<div class="…" data-sitekey="…">` inside the form becomes the widget, and
the widget adds a hidden field (`h-captcha-response`, `cf-turnstile-response`,
`g-recaptcha-response`) to the form. The server posts `secret` and `response`
(`application/x-www-form-urlencoded`) to the provider's siteverify address and reads a JSON answer
with `success` and, for all three, `hostname`. Seven values in the configuration cover all three.

**B. A check of our own (proof of work).** The server hands out a puzzle that the browser solves
with WebCrypto, with no other site involved and nothing to see or hear. It loads nothing from
others even when on, and no screen reader problem exists. But it only costs a bot some CPU seconds,
and a phone more than a server. Not built; question 2.

**C. A plug-in interface in Rust (a trait with an implementation per provider).** More code for the
same result as A, and a provider name in the code. Not chosen.

## Configuration

```yaml
signup:
  enabled: true
  captcha:                                           # optional; without it, no CAPTCHA
    script: https://js.hcaptcha.com/1/api.js         # loaded by the email form only
    widget_class: h-captcha                          # class of the <div> the script fills
    site_key: 10000000-ffff-ffff-ffff-000000000001   # public, goes into the page
    field: h-captcha-response                        # form field the widget fills
    verify_url: https://api.hcaptcha.com/siteverify
    secret_file: /run/secrets/captcha                # or `secret:`; exactly one
    sources: [https://hcaptcha.com, https://*.hcaptcha.com]   # added to the page's policy
    send_client_address: false                       # `remoteip`; default false
    timeout_secs: 5                                  # 1 to 30
```

`serve` and `check-config` refuse, with the name of the field:

- `captcha` without `signup.enabled` (nothing would show it);
- `script` and `verify_url` other than `https` without user information or fragment (`http` only
  to a loopback host, for tests, as for `oidc.issuer`);
- `site_key`, `widget_class` and `field` empty or with characters other than ASCII letters, digits,
  `-` and `_` (they go into HTML and a form name);
- both or neither of `secret` and `secret_file`, an unreadable file, an empty secret;
- a source that is not `https://host` or `https://*.host` (no paths, no `'unsafe-…'` words, no
  `*` alone), more than 10 sources.

`docs/hosting.md` shows the values for hCaptcha, Turnstile and reCAPTCHA v2 as examples, taken
from their public guides, and says that picking a provider with an accessible mode is the
operator's task.

## The page

Only `GET /oauth/signup` (the email form) changes, and only with `captcha`:

```html
<h1>Create an account</h1><form method="post" action="/oauth/signup">
<input type="hidden" name="csrf" value="…"><label for="email">Email address</label><input id="email" …>
<h2>Security check</h2><div class="h-captcha" data-sitekey="…"></div>
<noscript><p>This check needs JavaScript. Turn it on to continue.</p></noscript>
<button type="submit">Continue</button></form>
<script src="https://js.hcaptcha.com/1/api.js" async></script>
```

The policy of that response adds the script's origin and `sources` to `script-src`, `frame-src`,
`connect-src` and `style-src`, beside `'self'`. Nothing else in the policy changes: `form-action
'self'`, `frame-ancestors 'none'`, `base-uri 'none'`. Every other page keeps `CSP_SELF`. The
comment at the top of `pages.rs` ("no third-party asset") gets the one exception.

## The request

`POST /oauth/signup`, in this order:

1. The CSRF check, as today.
2. The answer: the form field named `field`, 1 to 2048 bytes (Turnstile's documented maximum).
   Missing or too long: the page "The security check did not pass. Try again." with a link back
   to the form, status 400, and nothing else happens.
3. The limit of five requests at once from a client address (`SignupIp`), as today, so that a
   flood of wrong answers doesn't reach the provider either. Over it: the usual "Check your email"
   page, as today.
4. The siteverify call: `secret`, `response`, and `remoteip` only with `send_client_address`. A
   client that ignores proxy variables and follows no redirects (`oidc::client::direct`), the
   configured time limit, an answer of at most 16 KiB. Passed when the status is 200, the JSON
   has `success: true`, and `hostname`, if present, is the host of `oauth_url`.
   - Not passed: the 400 page of step 2.
   - No answer in time, another status, not JSON: the page "The security check can't be done
     right now. Try again in a few minutes.", status 503 with `Retry-After: 60`, and a warning in
     the log without the answer or the secret. We fail closed: question 1.
5. Only then the job is queued, as today. The page is the same "Check your email" for every
   address, so a passed check tells nothing about who has a user.

The link form (`/oauth/signup/finish`) gets no CAPTCHA: the link already proves the address.

## Storage and upgrade

None. No table, no migration. A server without `captcha` behaves as before; an older server
reading a configuration with `signup.captcha` refuses it (`deny_unknown_fields`), which is what an
operator wants rather than a server without its CAPTCHA.

## Security

- The secret lives in the configuration or a file, is held as `Secret`, and is never in a page,
  a log line or an error text. A test reads the log of a failed call.
- The answer from the browser is a string of at most 2048 bytes, sent form-encoded, never logged.
- `verify_url` and `script` are the operator's, not the user's: no check for private addresses
  beyond `https`.
- A slow provider costs one request at most `timeout_secs`, after the per-address limit.
- Replays are the provider's to refuse (all three say their tokens are single use).

## Tests

- `signxline` config tests: each refusal above by field name; a full example loads.
- `signxline-oauth`: with a local fake siteverify server (a `TcpListener`, as in `oidc/testing.rs`):
  passes → one job queued; `success: false` → 400, no job; wrong `hostname` → 400; missing or
  2049-byte field → 400 and no call to the fake; fake too slow → 503 with `Retry-After`, no job;
  fake answers 500 or HTML → 503; `remoteip` sent only when asked; secret absent from page and log.
- Off: the form page and its policy equal today's, and no request reaches the fake.
- On: the form's policy has the sources in the four directives and nothing else changed; the link
  form and the sign-in page keep `CSP_SELF`.
- Console e2e (`accessibility.spec.ts`): the sign-up form with a fake provider script served by the
  test server, checked with axe; keyboard reaches the widget and the button.
- Each guard broken in turn (no check, `success` ignored, hostname ignored, policy always widened)
  must fail a test.

## Decisions

D-0360 (Plan 3.6, Sign-up) gets a paragraph: an optional CAPTCHA of the siteverify shape on the
email form, failing closed, with nothing loaded while it is off. No new ID is taken: question 3.

## For the maintainer first

1. When the provider can't be reached, should the request be refused (our choice: 503 and "try
   again", since an outage would otherwise switch the CAPTCHA off) or let through on the other
   limits?
2. Is the siteverify shape enough (hCaptcha, Turnstile, reCAPTCHA v2), or do you also want a check
   of our own that loads nothing from others (proof of work, Approaches B)?
3. Amend D-0360 rather than take new IDs: fine? Plan 3.6's block ends at D-0369.
4. Only the email form (our choice), or the link form as well?
