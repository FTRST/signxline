# A CAPTCHA that can be plugged in for sign-up (#151)

Follow-up to Plan 3.6, §11 ([design](2026-12-30-signxline-plan-3.6-hosted-operations-design.md), §3).

Status: agreed, 2027-01-02, on main 4e7477c2. The maintainer answered the four questions of the
first draft and added four points on 2027-01-02 08:15 UTC; "The maintainer's answers" at the end
records them, and each is written into the section it changes. The claim on #151 is still
claim-requested (no `claimed` label yet). The provider guides read for this draft, on 2027-01-02:
the hCaptcha developer guide (docs.hcaptcha.com, "Content-Security-Policy Settings"),
Cloudflare's Turnstile "Content Security Policy" reference
(developers.cloudflare.com/turnstile/reference/content-security-policy/) and Google's reCAPTCHA
FAQ (developers.google.com/recaptcha/docs/faq, the CSP question).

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
and a phone more than a server. Not built (maintainer, 2027-01-02: proof of work costs people with old phones more than a bot).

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
    policy:                                          # added to the email form's policy only
      script: [https://hcaptcha.com, https://*.hcaptcha.com]
      frame: [https://hcaptcha.com, https://*.hcaptcha.com]
      style: [https://hcaptcha.com, https://*.hcaptcha.com]
      connect: [https://hcaptcha.com, https://*.hcaptcha.com]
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
- a source that is not `https://host`, `https://*.host` or `https://host/path/` (a path must end
  in `/`, as reCAPTCHA's guide writes its sources), any keyword (`'unsafe-inline'`,
  `'unsafe-eval'`, `'strict-dynamic'`, `*` alone, `data:`), more than 10 sources in a directive.

`docs/hosting.md` shows the values for hCaptcha, Turnstile and reCAPTCHA v2 as examples, taken
from their public guides, and says that picking a provider with an accessible mode is the
operator's task.

### What each provider's guide asks of the policy

Each directive gets only what the provider's own guide names (maintainer, 2027-01-02):

| Provider | `script-src` | `frame-src` | `style-src` | `connect-src` |
|---|---|---|---|---|
| hCaptcha | `https://hcaptcha.com https://*.hcaptcha.com` | the same | the same | the same |
| Turnstile | `https://challenges.cloudflare.com` | the same | – | – |
| reCAPTCHA v2 | `https://www.google.com/recaptcha/ https://www.gstatic.com/recaptcha/` | `https://www.google.com/recaptcha/ https://recaptcha.google.com/recaptcha/` | – | `https://www.google.com/recaptcha/` |

All three accept their sources as hosts (reCAPTCHA with paths), so the configuration needs no
keyword. Turnstile and reCAPTCHA recommend a nonce on `api.js` as the first choice; a nonce alone
would need `'strict-dynamic'`, which the configuration refuses, so we use the listed sources. None
of the three guides asks for `'unsafe-inline'` in `style-src`. hCaptcha asks not to pin its asset
subdomains, hence the wildcard. Turnstile's pre-clearance mode needs `'self'` in `connect-src`,
which the form's policy already has. If an operator's provider needs a keyword the configuration
refuses, `docs/hosting.md` says so: such a provider can't be used.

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

The policy of that response adds each `policy` list to its directive, beside `'self'`, and the
origin of `script` to `script-src`. Nothing else in the policy changes: `form-action
'self'`, `frame-ancestors 'none'`, `base-uri 'none'`. Every other page keeps `CSP_SELF`. The
comment at the top of `pages.rs` ("no third-party asset") gets the one exception.

### Referrer

Our pages send `Referrer-Policy: no-referrer`. None of the three guides names a referrer
requirement for the widget: hCaptcha's and reCAPTCHA's guides don't mention one, and Turnstile's
CSP page names `Referer-Policy` only for Cloudflare's own challenge pages, not for the widget. The
widgets are scripts in our page and learn the page's host from it, not from a `Referer` header.
So the email form keeps `no-referrer`.

This is the point the public guides settle least. Before the pull request, each provider is
tried by hand with its public test keys (the PR names which ones); if a widget then fails to
load or to pass with `no-referrer`, the email form's response alone gets
`Referrer-Policy: strict-origin`, as the maintainer allowed. A limit of the test: the public test
keys skip the provider's hostname check, so a key bound to a host would be the stronger test, and
the PR says whether one was used.

## The request

`POST /oauth/signup`, in this order:

1. The CSRF check, as today.
2. The answer: the form field named `field`, 1 to 2048 bytes (Turnstile's documented maximum).
   Missing or too long: the form again, as after a failed check (below), status 400, and no call
   to the provider.
3. **The limit on checks** (maintainer, 2027-01-02): a new limit of its own, `SignupCheckIp`,
   counts calls to the provider for each client address, 20 an hour (ours), refilled like
   `SignupIp`. Over it: status 429 with `Retry-After` and the page "Too many security checks from
   your network. Try again later." It doesn't say "Check your email", because no mail is coming.
   It comes before the call, so a flood of wrong answers doesn't reach the provider.
4. The siteverify call: `secret`, `response`, and `remoteip` only with `send_client_address`. A
   client that ignores proxy variables and follows no redirects (`oidc::client::direct`), the
   configured time limit, an answer of at most 16 KiB. Passed when the status is 200, the JSON
   has `success: true`, and `hostname`, if present, is the host of `oauth_url`.
   - Not passed: **the form again, with the email address filled in** (maintainer, 2027-01-02),
     status 400, a new CSRF value and a fresh widget, and above the form the message "The
     security check did not pass. Try again." in an element with `role="alert"`, so that a
     screen reader announces it; focus stays in the page's order, the address is escaped as in
     every other page. No page with a link back.
   - No answer in time, another status, not JSON: the page "The security check can't be done
     right now. Try again in a few minutes.", status 503 with `Retry-After: 60`, and a warning in
     the log without the answer or the secret. We fail closed (agreed, 2027-01-02).
5. Only after a passed check, the limit of five from a client address (`SignupIp`) takes one
   try, and the rest is as today (maintainer, 2027-01-02): a wrong answer or an outage no longer
   uses up one of the five, so after a short outage a person who tries again gets a mail.
6. Then the job is queued, as today. The page is the same "Check your email" for every address,
   so a passed check tells nothing about who has a user.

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
- A slow provider costs one request at most `timeout_secs`, after the limit on checks.
- Replays are the provider's to refuse (all three say their tokens are single use).

## Tests

- `signxline` config tests: each refusal above by field name; a full example loads.
- `signxline-oauth`: with a local fake siteverify server (a `TcpListener`, as in `oidc/testing.rs`):
  passes → one job queued; `success: false` → 400, the form with the address filled in and the
  `role="alert"` message, no job; wrong `hostname` → 400; missing or 2049-byte field → 400 and no
  call to the fake; fake too slow → 503 with `Retry-After`, no job; fake answers 500 or HTML →
  503; `remoteip` sent only when asked; secret absent from page and log.
- Limits: the 21st check in an hour from one address → 429 with `Retry-After`, the fake not
  called; five failed checks and then a passed one still queue a mail (`SignupIp` untouched by
  failures and outages); five passed checks, then the sixth gets today's "Check your email"
  without a job.
- Policy: each directive gets only its own list; a path source without a final `/` and a keyword
  are refused by field name.
- Off: the form page and its policy equal today's, and no request reaches the fake.
- On: the form's policy has the sources in the four directives and nothing else changed; the link
  form and the sign-in page keep `CSP_SELF`.
- Console e2e (`accessibility.spec.ts`): the sign-up form with a fake provider script served by the
  test server, checked with axe; keyboard reaches the widget and the button.
- Each guard broken in turn (no check, `success` ignored, hostname ignored, policy always widened)
  must fail a test.

## Decisions

D-0360 (Plan 3.6, Sign-up) gets a paragraph (maintainer, 2027-01-02: amending it is fine): an
optional CAPTCHA of the siteverify shape on the email form only, failing closed, with nothing
loaded while it is off; provider calls counted under a limit of their own, and a try of
`SignupIp` taken only after a passed check; the form shown again with the address after a failed
check.

## The maintainer's answers (2027-01-02 08:15 UTC)

1. **Provider can't be reached: refuse**, as proposed. An operator who turns this on wants it to
   hold.
2. **The siteverify shape is enough.** No check of our own for now: proof of work costs people
   with old phones more than it costs a bot.
3. **Amending D-0360 is fine.**
4. **Only the email form.** The link already proves the address.

And four points, each now in its section: a limit of its own for provider calls, with
`SignupIp` taken only after a passed check (The request, 3 and 5); the form again with the
address and an announced message (The request, 4); the referrer checked against the guides
(Referrer); the policy taken from each provider's guide, and `docs/hosting.md` to say what the
configuration refuses (What each provider's guide asks of the policy). CI can't reach a real
provider, so the pull request says which providers were tried by hand with their public test
keys.
