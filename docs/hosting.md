# Running signxline for others

Stop all servers and workers before migrating. Older processes can bypass
limits and suspensions. Use the same configuration on every process.
For key storage and recovery, see [Using a KMS](kms.md).

## Open sign-up

Sign-up is off by default. Add these settings to a working installation.
Replace the example hosts and sender, configure your SMTP credentials
if needed and run both the API and workers (`signxline serve --role all`).

```yaml
oauth_url: https://auth.example.org
signing:
  url: https://sign.example.org
email:
  driver: smtp
  host: mail.example.org
  tls: implicit
  from: sign@example.org
abuse_url: mailto:abuse@example.org
quotas:
  api_calls_per_hour: 1000
  api_calls_per_30_seconds: 30
signup:
  enabled: true
  terms_url: https://example.org/terms
  blocked_domains: [disposable.example]
  per_day: 50
  quotas:
    envelopes_per_month: 20
    recipients_per_day: 25
    users: 3
    storage_mib: 500
```

Sign-up requires `email`, the public `oauth_url` and `signup.quotas`.
Use `{}` for no sign-up overrides. The terms link and domain list are
optional. `per_day` caps new accounts across the installation (default 100).
One client can send five requests at once, then one every twelve minutes.

Try `/oauth/signup` on the OAuth host. The form always asks you to check
your mail. A new address gets a one-use link good for a day. Existing users
get sign-in directions. Blocked domains, disabled users and addresses over
the mail limit get no mail.

## Set limits

Each account inherits each missing field from `quotas`. With neither
value it has no limit. Zero allows none. Sign-up copies the values in
`signup.quotas` into the new account. Changing those settings later leaves
existing accounts alone.

Set `ID` to the account ID. These commands change a limit, remove it and
restore the default, in that order.

```sh
signxline account quota set --account "$ID" --envelopes-per-month 500
signxline account quota set --account "$ID" --unlimited envelopes_per_month
signxline account quota set --account "$ID" --default envelopes_per_month
```

| Field | What counts and what happens over the limit |
|---|---|
| `envelopes_per_month` | First dispatch in a UTC calendar month. The send fails with 400 `ENVELOPE_ALLOWANCE_EXCEEDED`. Voiding or deleting gives no credit. |
| `recipients_per_day` | All recipients at dispatch, including copies and later routing steps, per UTC day. Same send error. Corrections can add recipients and count on the day of the change. |
| `users` | Active members and open invitations, even expired ones. Close unused invitations. Each excess user in a list gets `USER_LIMIT_EXCEEDED` in its `errorDetails`, and the others are added. Reopening a single user fails with 400. |
| `storage_mib` | All stored files in MiB. New uploads can fail with 400 `STORAGE_LIMIT_EXCEEDED`. Concurrent uploads and server-made files can take usage over the limit. Space returns on actual deletion. |
| `api_calls_per_hour` | Account API calls per clock hour, counted in the database for all server processes together. Excess calls get 429 `HOURLY_APIINVOCATION_LIMIT_EXCEEDED`. A process takes calls in small blocks, so a few calls left in one process's block can be refused to another until the window ends. During a rolling upgrade from a version before the shared count, the old processes still count in memory: until the last one is gone, its calls aren't in the shared count. |
| `api_calls_per_30_seconds` | Same calls in fixed 30-second windows. Excess calls get 429 `BURST_APIINVOCATION_LIMIT_EXCEEDED`. |

Drafts, schedules and holds count only when the first recipient is sent to.
A refused timed send returns to draft and the sender gets mail. A manual
release leaves the hold in place. Bulk copies can fail individually.

What was sent goes on. The first four limits leave signing, routing,
corrections, reminders, resends, voiding, sealing and downloads available.
API limits include reads by members. Wait for `Retry-After` on a 429.
Signing pages, mail links and the console do not use those calls.

## Suspend and resume

```sh
signxline account suspend --account "$ID" --reason "Unexpected volume" --level sending
signxline account suspend --account "$ID" --reason "Fraud report" --level all
signxline account resume --account "$ID"
```

Both levels block first sends (including scheduled and bulk sends) and new
members with 403 `ACCOUNT_SUSPENDED`. With `sending`, existing invitations,
signing, delivery and other changes still work.

Use `all` to stop fraudulent links. It blocks member changes and invitation
acceptance and stops signing on the next request, even in open sessions.
Mail, texts, phone codes and webhooks end as unsent. Anything already
handed to a provider may still arrive. Members can read and download.
Expiry and sealing continue at both levels. After resume, valid links
work again. Resend missed deliveries. The audit log records suspension
and resume. The reason stays private to operators.

## A login provider for a customer

An account can have a login provider of its own, for the domains that belong to the
customer. See [the guide](sign-in.md#a-provider-for-one-account).

## The operator's page

The console has a page with all accounts: their use, limits and suspension. You can change
limits, suspend and resume there. Only users that you name on the command line see it.

```sh
signxline user totp enable --user "$USER_ID"
signxline operator add --user "$USER_ID"
signxline operator list
signxline operator remove --user "$USER_ID"
```

Someone with a password needs a second factor first, as in the first command. For
people who only use your login provider, ask for one there. An operator doesn't have to
belong to an account, and gets no access to envelopes. Their address can't be in a domain
of a customer's login provider. Removing somebody works
at once. Each change is in the account's audit log with their name.

## Check usage

```sh
signxline account usage
signxline account usage --account "$ID" --month 2026-12 --json
```

The table includes account names. The month selects envelope and recipient
counts. Users, storage, limits and suspension are current. The API call
counts of `/metrics/accounts` are those of each process; the limits are
counted for all processes together.

Keep `server.metrics_listen` (default `127.0.0.1:9090`, plain HTTP) private.
Scrape `GET /metrics/accounts` separately from `/metrics` on API processes.
Each series carries the account ID in `account`. Names and addresses stay out.
Database values refresh at most once a minute. A read error returns 503, and the next request reads again.
Retry on the next scrape.

All names start with `signxline_account_`. The suffixes are
`envelopes_sent_total`, `recipients_total` (lifetime counts), `users`,
`storage_bytes`, `quota` (one `limit` per effective cap) and `suspended`
(1 with `level` while suspended). Before the upgrade only retained recipients
can be counted. Count database values once across replicas.
Sum `api_calls_total` across processes. It includes refused calls and
resets on restart.

## Abuse checklist

- Set `abuse_url` to an https page or a `mailto:` address that somebody reads. It adds
  the link "Report abuse" to mails to recipients and to the help of the signing page.
- Test sign-up mail and the reporting channel before advertising the link.
- Start with low daily sign-up and sending limits. Watch for sudden rises.
- Review reports against account IDs. Suspend promptly and check pending
  deliveries before resuming.

Billing and subscription plans are outside signxline.
