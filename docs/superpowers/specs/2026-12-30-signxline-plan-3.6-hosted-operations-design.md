# signxline — Plan 3.6 Design: Hosted operations

- **Status:** Decided 2026-12-30 under the maintainer's general go-ahead, after a check
  against the code by OpenAI Codex. The
  maintainer hasn't reviewed the choices in §10 one by one and can change any.
- **Item:** [Plan 3.6](../../paths/plan-3.6-hosted-operations.md), issue
  [#22](https://github.com/occupysaas/signxline/issues/22)
- **Parent:** [roadmap](2026-11-06-signxline-roadmap-design.md) §7.3 and §9.1
- **Builds on:** Plans 3.1 (login provider), 3.2 (users, invitations, rights), 3.4 (texts)

## 1. Purpose

Somebody runs one signxline for many organisations that they don't know. People open an
account without asking the operator. No account can use up the server, or use it to send
unwanted mail, and the operator sees who uses what. A stolen database with its
configuration files doesn't give away the documents.

**Done when**

1. Somebody signs up by mail, gets an account of their own as its admin, and sends.
2. Each limit of §4 has a test in which the first request over it is refused.
3. The master key can be kept wrapped by a KMS, and the server doesn't start without it.
4. Metrics and a command show the use of each account.

**For everybody else nothing changes:** without the new sections there is no sign-up, no
limit and no KMS. A self-hosted server behaves as before.

**Not in this plan:** payment and plans with prices, a launch, a page for operators, a
login provider for each account (D-0310), CAPTCHAs, and making integration keys without
the operator. §11 has the tickets.

**Failure would be:** a signer who can't finish because the sender's account is over a
limit; a sign-up page that tells who has a user; a limit that a self-hosted server gets
by surprise; documents lost because a KMS key is gone, without a warning beforehand.

## 2. What the published pages say

Read on 2026-12-30: the eSignature pages on rules and limits, on responses and on error
codes, and the platform's page on resource limits.

- API calls are limited for an account over all its applications: by default 3,000 in a clock
  hour, and in 30 seconds 500 (production) or 200 (developer).
- `X-RateLimit-Limit`, `-Remaining` and `-Reset` (epoch seconds), and `X-BurstLimit-Limit`
  and `-Remaining`. Not every answer has them.
- `HOURLY_APIINVOCATION_LIMIT_EXCEEDED`, `BURST_APIINVOCATION_LIMIT_EXCEEDED`, and
  `ENVELOPE_ALLOWANCE_EXCEEDED` when a plan's envelopes are used up. The pages give no
  status for each code; the list of statuses has `429` for a reached API limit.
- No code is given for too many users, for storage or for a suspended account.
- The API's `accountInformation` has `billingPeriodStartDate`, `-EndDate`,
  `-DaysRemaining`, `-EnvelopesAllowed`, `-EnvelopesSent`, `seatsAllowed`, `seatsInUse`,
  `envelopeSendingBlocked`, `suspensionStatus` and `suspensionDate`.

Their numbers aren't our defaults: ours is no limit.

## 3. Sign-up

```yaml
signup:
  enabled: true                       # default false
  terms_url: https://example.com/terms   # optional
  blocked_domains: [mailinator.example]
  per_day: 200                        # new accounts on this server; default 100
  quotas: { envelopes_per_month: 20, recipients_per_day: 25, users: 3, storage_mib: 500 }
```

`serve` refuses `enabled` without `email` and `oauth_url`, since nobody could finish.
It also refuses it without `signup.quotas`: an open server without limits has to be asked
for, with `quotas: {}`.

1. `/oauth/signup` asks for an email address only. The sign-in page links to it.
2. The answer is always the same page: "look at your mail". A new address gets a link. An
   address that has a user gets a mail that says so, with the way to sign in. A blocked
   domain, a disabled user and an address over its limit get nothing.
3. The link has a token after `#`, 256 random bits, stored as a hash, valid once and for one
   day, as for invitations (Plan 3.2 §3.2).
4. The page behind it asks for the account's name, the person's name and a password. With a
   login provider it offers that instead, or only that if passwords are off. With
   `terms_url` there is a box that has to be ticked.
5. One transaction makes the user, the account with its key and built-in profiles, the
   membership as *DS Admin* and default, and the quotas. The account's audit log gets
   `account.signup` with the time, address of the client and terms URL.

**With the provider** the callback of Plan 3.1 can't be used as it is: it wants a user or an
invitation, and activates by itself. So the state of the sign-in names the sign-up. The callback
checks that the provider gives the same address with `email_verified: true`, keeps the issuer and
`sub` in the sign-up's row for ten minutes, bound to the browser, and goes back to the page of
step 4. Its transaction makes the link together with the user. If the ID is linked to somebody
already, the page says that they have a user.

**If the address gets a user meanwhile**, for example by an invitation, the sign-up ends: its page
says that there is a user now, and to sign in. No second account is made. If the sign-up ends
first, an open invitation goes on as for any existing user, and the default account stays.
Finishing the same link twice at once makes one account; the second gets the same page.

**Limits:** five requests at once from a client address, then one every twelve minutes, in each process, as for the sign-in. Three
mails a day to an address, ten times `per_day` sign-up mails a day in all, and `per_day` new
accounts are counted in the database: a row for each day and kind that is raised only while it is
under its limit, in the transaction that queues the mail or makes the account. Mails to people who
have a user count too. A request over a limit gets the usual page; only the log has the
reason. If the accounts of the day are used up, the page of step 4 says to come back tomorrow,
and the link stays valid.

The mail's job has the token sealed under the master key, and the payload is emptied when the job ends,
whatever the end is, as for `invite_user`. The clean-up that exists deletes sign-ups, used or not, after
seven days, and the day rows after two.

## 4. Quotas

| Field | Counts | Over it |
|---|---|---|
| `envelopes_per_month` | envelopes at their first send, in a calendar month (UTC) | `400 ENVELOPE_ALLOWANCE_EXCEEDED` |
| `recipients_per_day` | recipients of these envelopes, in a day (UTC) | `400 ENVELOPE_ALLOWANCE_EXCEEDED` |
| `users` | active and invited members | `400 USER_LIMIT_EXCEEDED` (ours), per user in the list |
| `storage_mib` | all files stored for the account | `400 STORAGE_LIMIT_EXCEEDED` (ours) |
| `api_calls_per_hour` | calls under `/restapi/…/accounts/{id}`, in a clock hour | `429 HOURLY_APIINVOCATION_LIMIT_EXCEEDED` |
| `api_calls_per_30_seconds` | the same, in 30 seconds | `429 BURST_APIINVOCATION_LIMIT_EXCEEDED` |

A field that is missing means no limit. `0` means nothing is allowed. `quotas` in the
configuration holds for accounts without values of their own, field by field. The operator
sets those with `signxline account quota set --account … --envelopes-per-month 500`,
`--unlimited FIELD` or `--default FIELD`. A sign-up writes `signup.quotas` as its own values.

- **What was sent goes on.** The first four limits are never asked for signing, routing, corrections,
  resending, reminders, voiding, sealing or downloading. A signer never meets one. The limits of API
  calls hold for every call of a program, reading too, as the pages say, and end by themselves.
- **When an envelope counts:** when it first leaves, that is in the transaction in which the first
  recipient gets out of `created`. Not when it is only scheduled, held or waiting, although it has the
  status `sent` then. The envelope keeps the time in a column of its own (`counted_at`), so a return to
  draft, a hold or a later routing step never counts it again. A voided or deleted one stays counted.
- **How:** the last transaction of the send makes sure that the account's row for the month exists, locks it,
  reads the month and the day, and decides *before* it writes any effect. The order of locks is
  rights, envelope, usage. Two sends at once can't both take the last one, on different days
  neither.
- **Refused:** a request gets the error and changes nothing. Without a caller (a schedule, a timed
  release), the transaction takes the way that exists for a sender who lost the right: a draft again, the
  reason in its history, a mail to the sender, no second try. An admin who releases a hold by hand
  gets the error, and the hold stays.
- **Bulk:** the worker looks at the limits before it copies anything, and the copy fails alone with the
  error. If the last one is taken in between, the send refuses and the copy is settled like any
  other failed send.
- **Recipients** are those of the envelope when it counts, carbon copies and later ones too. Those added
  by a correction count when they are added, but are never refused for it.
- **Users** are rows of members that are active or invited, counted under the account's rights lock. An
  invitation that ran out counts until it is closed. Accepting one changes nothing; inviting again after closing, and
  opening a member again, take a place. Operators' commands aren't limited.
- **Storage** is the sum of the account's rows in `blob`. It is asked when a request brings bytes that weren't
  stored before: documents, attachments, brand files and uploads of the console, once each, and
  the copies of a bulk send. Requests at the same time can each pass. What the server makes itself (page
  images, sealed files) counts but is never refused. Space is free again when the file is really deleted:
  for a draft in the recycle bin after its time there, not at once.
- **API calls** are counted in each process, as the other limits are (D-0128), after `AccountGuard` has
  found the caller to be a member, so that nobody can use up another account's calls. An account with
  such a limit gets the headers of §2 in its answers; a refusal has `Retry-After` too. The console, the
  signing pages and the download link of a mail don't count.

`GET /accounts/{id}` returns the fields of §2 only for an account that has a limit or a
suspension, so that all others get the answer they get today. A single *allowed* field without a
limit is left out. The period is the calendar month.

## 5. Against abuse

`signxline account suspend --account … --reason "…" --level sending|all`, and
`signxline account resume`. Both are in the account's audit log; the reason is for the
operator and isn't shown.

| | `sending` | `all` |
|---|---|---|
| First dispatch, also of schedules and bulk; new members | `403 ACCOUNT_SUSPENDED` (ours) | the same |
| Any other change through the API or console | works | `403 ACCOUNT_SUSPENDED` |
| Accepting an invitation that is open | works | says that the account can't be used; the link stays |
| Reading and downloading by members | works | works |
| Signing pages, every request, reading too | work | say that the envelope isn't available now |
| Mails, texts, phone codes, webhooks | go out | end as not sent, reason `account suspended` |
| Expiry and other times | go on | go on, silently |

`all` is for an account that sends fraud: its links have to stop working. Members can still get
their documents out. Signing sessions that are open are refused at the next request. After
`resume` links work again, and a sender can resend what wasn't delivered.
An envelope that is waiting for its seal gets it in both cases.

**Where it is asked:**

- *Changes by members:* beside the check of rights, in the same transaction.
- *Signing:* on entry by link, embedded view or in person, and with the session on each request. A
  signing action asks again inside its transaction, so an open page can't finish afterwards. Expiry
  and sealing don't ask.
- *Delivery:* in each worker at the last step before it calls out: envelope mails, mails to senders,
  invitations, authorizations, texts, phone codes and webhooks. A reservation (a text, a code) is settled as
  not sent. What was handed to a provider already stays as it is, unclear results too.

`accountInformation` shows `envelopeSendingBlocked` and `suspensionStatus`.

**A way to complain:** `abuse_url` (https or mailto) is a link "Report abuse" in the mails to
recipients and in the signing page's help. Without it nothing is shown.

## 6. The KMS

Today each file has a data key, wrapped by its account's key, wrapped by the instance's
master key, which is in a file or variable. The master key also seals other secrets and
derives keys.

| Approach | Trade-off |
|---|---|
| **A. The KMS wraps the master key (chosen)** | One call at start. Every data key and every sealed secret hangs on it. No change to stored data, so it can be switched on and off. Taking the KMS key away works at the next start only. |
| B. The KMS wraps each account's key | One account could be cut off alone. But the secrets under the master key stay outside, every process needs a cache and calls while it serves, and an outage of the KMS stops signing. |
| C. The KMS wraps each data key | A call for each file; the slowest and most expensive. |

```yaml
crypto:
  wrapped_master_key_file: /etc/signxline/master.wrapped
  kms:
    vault:                       # Vault or OpenBao, transit engine
      url: https://vault.example.com:8200
      key: signxline
      mount: transit             # default
      token_file: /run/secrets/vault-token
      # ca_file, namespace
    # aws: { key_id: "arn:aws:kms:…", region: eu-central-1, endpoint: … }
```

`wrapped_master_key_file` can't stand beside `master_key` or `master_key_file`, and needs exactly
one KMS. Loading refuses that by the name of the field. A configuration without any key still loads, as
today; only a command that needs the key refuses it.

- **Commands:** `signxline keys wrap-master` reads the plain key that is configured, wraps it,
  unwraps it again to compare, and writes a new file; it never overwrites one.
  `keys generate-master --wrapped FILE` makes a new one that is never printed.
  `keys rewrap-master` renews the file after a rotation at the KMS.
- **The file** is JSON: a version, the KMS and key it was made with, the master key's ID and the
  wrapped key. The ID is checked after unwrapping, and the database's own check stays.
- **Bound to its purpose:** AWS gets an encryption context, transit `associated_data`: the word
  `signxline-master-key` and the key's ID. Both transit pages have the field for encrypting and
  decrypting (read on 2026-12-30) but not for `rewrap`, so `rewrap-master` unwraps and wraps again.
- **Calls:** ten seconds each, three tries with growing pauses, no redirects, https only unless
  the host is a loopback address. An error names the KMS, the step and the status, never the token
  or the answer's body.
- **AWS** credentials are found as for S3 today: environment, web identity, container or instance
  role. `object_store` signs the request, so there is no new dependency.
- **Losing the KMS key loses every document.** The guide says so first, and tells to keep the plain key
  offline in a second place.
- `healthcheck`, `version` and other commands without a master key don't call the KMS.

## 7. Use of each account

`GET /metrics/accounts` on the metrics listener, in the same text format. A path of its own,
because an account is a label there, and not every operator wants thousands of series.

| Metric | |
|---|---|
| `signxline_account_envelopes_sent_total` | counted in §4, since the start of the account |
| `signxline_account_recipients_total` | the same; for the time before the upgrade those who are left |
| `signxline_account_users` | active and invited |
| `signxline_account_storage_bytes` | |
| `signxline_account_api_calls_total` | of this process, since it started |
| `signxline_account_quota` | label `limit`; missing without one |
| `signxline_account_suspended` | 1 if so, label `level` |

The label is `account`, the ID; no names or addresses. The numbers of the database are read at
most once a minute. `signxline account usage [--account …] [--month 2026-12]` prints a table or
`--json`, with names: envelopes and recipients of that month, and users, storage, limits and
suspension as they are now. API calls live in the serving processes, so it hasn't those.

## 8. Data

Migration (number at merge time):

- `account_month (account_id, month, envelopes)`, the row that a send locks, and
  `account_day (account_id, day, recipients)`
- `envelope.counted_at`. All three are filled from the envelopes that have a recipient who was sent to
  already; the first such time counts.
- `account_quota (account_id, field, value)`, `value` null for unlimited
- `account_suspension (account_id, level, reason, since)`
- `signup (id, email, token_hash, created_at, expires_at, used_at)` with the provider's ID while one
  waits, and `signup_day (day, kind, key, count)`, whose key for an address is a keyed hash
- an index on `blob (account_id, size)`

Servers and workers that are older don't know suspensions and limits, so all are stopped
before the migration, as in the last ones.

## 9. Tests

- Each row of §4 at the limit, one over, with `0`, and without a value; the last envelope taken by
  two sends at once on PostgreSQL; a draft that is sent later; a schedule, a hold
  by hand and one by time; bulk; a month's end; two days of one month at once.
- A signer finishes in an account that is over every limit.
- Every row of §5, each level, and `resume`; a session that was open; a mail waiting in the outbox.
- Sign-up from the form to the first envelope, in the browser and with axe; the same answer for new,
  known, blocked and limited addresses, compared byte by byte; a used, expired and changed token;
  two clicks at once; a provider instead of a password.
- KMS: a small server of our own speaks both protocols; wrong key, wrong context, a refusal,
  an outage, an answer that is too long. OpenBao (MPL-2.0) in a container on GitHub, named in
  `CLEAN_ROOM.md` if it isn't yet. AWS itself isn't tested, and the guide says so.
- A server without the new sections: the answers of the existing tests don't change.
- Isolation: one account's use, limits and suspension never touch another.

No test measures time.

## 10. Choices for the maintainer

1. The KMS wraps the master key, not each account's key (§6). Vault/OpenBao and AWS first.
2. No limits unless configured; a sign-up needs limits or an explicit `{}` (§3).
3. Calendar months in UTC as the period; API calls counted in each process.
4. Two levels of suspension, and members of a suspended account can still read (§5).
5. Error codes of our own for users, storage and suspension, since the pages give none.

Decisions: D-0360 sign-up; D-0361 what quotas count; D-0362 API calls and headers; D-0363
suspension; D-0364 the KMS; D-0365 metrics; D-0366 our own error codes.

## 11. Follow-up tickets

A login provider for each account; integration keys made by an account's admin; an operator's page;
a CAPTCHA that can be plugged in; other KMS (Google, Azure, PKCS#11); API limits shared by processes.
