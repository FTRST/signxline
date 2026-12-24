# Plan 1.7 — Connect and conversion: design

- **Item:** [#9](https://github.com/occupysaas/signxline/issues/9), brief
  [`docs/paths/plan-1.7-connect-conversion.md`](../../paths/plan-1.7-connect-conversion.md)
- **Status:** implemented. The claim on #9 is confirmed.
- **Sources:** [sub-project 1 design](2026-11-06-signxline-sp1-core-api-design.md)
  §2.2, §2.3, §3, §4, §7, §11, §13, §14, §16 and §17;
  [breakdown §2](2026-11-06-signxline-breakdown-estimates.md); the
  [Plan 1.3 design](2026-12-18-signxline-plan-1.3-contract-envelopes-design.md)
  §2, §8.1 and §8.4, and the code merged up to upstream `main` at `2f6c2f4`;
  DocuSign's MIT-licensed `esignature.rest.swagger-v2.1.json` and
  `connect.schema-v2.json` at `docusign/OpenAPI-Specifications` commit
  `858a3ae59b0edbc8beea4fa3a6d7fe803833dd68` (the swagger's SHA-256 matches
  `api/README.md`); the public pages "JSON SIM event model (Connect 2.0)"
  and "Using HMAC Security with Docusign Connect" under
  `developers.docusign.com/platform/webhooks/connect/`, the Connect
  category page and the `ConnectConfigurations` reference pages `create`,
  `createConnectSecret`, `getConnectSecret` and `deleteConnectSecret` under
  `developers.docusign.com/docs/esign-rest-api/reference/connect/`, and
  "How to set up HMAC security with your app", all read 2026-12-22;
  Gotenberg's public documentation (Gotenberg is MIT and runs only as a
  separate process).
- **Decision IDs:** D-0170 to D-0179.
- **How this was written:** drafted and then reviewed against the code with
  Claude Opus 5.6, without the Superpowers plugin; the pull request says so.

## 1. Goal

After this plan an account can register Connect configurations and HMAC
keys, an envelope can carry its own `eventNotification`, and every envelope
and recipient event of design §11 is delivered as a JSON SIM message, signed
and retried. Documents in HTML, Word, Excel and the other formats of design
§2.3 are converted to PDF through a Gotenberg sidecar when one is
configured, and are refused with the documented error when not.

**Done when:**

1. `api/esignature.yaml` gains the Connect operations of §5, extracted by
   `make api` from the pinned spec, each with `x-source`; the route/contract
   test of Plan 1.3 passes with them.
2. **Events, end to end:** over HTTP, against a test receiver on loopback
   (`connect.allow_private_targets: true`), `envelope-sent`,
   `recipient-sent` and `envelope-voided` arrive from both an account
   configuration and an envelope's `eventNotification`, each with
   `X-DocuSign-Signature-1` (and `-2` with two keys) equal to
   base64(HMAC-SHA256(key, raw body)).
3. **Events, from the state machine:** `envelope-delivered`,
   `envelope-completed`, `envelope-declined`, `recipient-delivered`,
   `recipient-completed`, `recipient-declined` and
   `recipient-authenticationfailed` are produced as effects by the core
   state machine and delivered by the same worker path, tested by driving
   the core actions and the store directly, because no operation reaches
   them before Plans 1.5 and 1.6 (D-0170).
4. **Retries:** a receiver that answers `500`, or does not answer within
   the timeout, gets the same event again on the backoff schedule of §7.6;
   a delivery that never succeeds is marked failed after about 24 hours and
   counted in the metrics; a later event of the same envelope and target
   is not delivered before an earlier one.
5. **Conversion:** with a Gotenberg container (`make test-convert`), an
   HTML, a `docx` and an `xlsx` document are converted on send; the stored
   original and the PDF both exist, and the envelope sends. Without
   `convert.gotenberg_url`, the same documents are refused with
   `UNSUPPORTED_FILE_TYPE` at intake, exactly as today.
6. The isolation suite covers every new operation, as Plan 1.3's does.
7. `make lint`, `make deny`, `make test`, `make test-pg` and
   `scripts/check-migrations.sh upstream/main HEAD` pass, and `storetest`
   covers every new store method on both drivers.

## 2. Non-goals

- Everything the brief lists as out of scope: Connect XML and SOAP, any
  copyleft converter linked into the binary, anything learned from a
  DocuSign account, web app, signing page or email.
- **The other Connect operations** in the spec (logs, failures, retry
  queue, historical publish, OAuth for Connect, `users`/`all/users`). They
  are not in design §2.2.
- **Events outside design §11:** `envelope-created`, `envelope-resent`,
  `envelope-corrected`, `envelope-deleted`, `envelope-purge`,
  `recipient-resent`, template, click, SMS and the rest. They are accepted
  in a configuration's `events` list and never fire (matrix).
- **OCR or field detection in images.** An image is placed on a page as it
  is; its text is never read (§8.1).
- **The certificate of completion** in a payload: accepted and left out
  until Plan 1.6 builds the certificate (D-0172).
- **Triggering** delivered, completed, declined or authentication-failed:
  Plans 1.5 and 1.6 own the operations that reach them. This plan only
  makes sure the state machine's effects for them are delivered.
- **PDF normalisation, page sizes and anchors** of a converted document:
  the converted PDF goes through the same `Preparer` as an uploaded PDF,
  which 1.4b replaces with the render worker.

**Anti-goals** (a failure even if every test passes):

- A delivery to a private, loopback or link-local address while
  `connect.allow_private_targets` is off, including through a DNS name that
  resolves to one, or a redirect to one.
- An HMAC secret, a document's bytes or a delivery's body in a log line, an
  error message or `Debug` output.
- A Connect configuration, HMAC key or delivery of one account readable or
  changeable with another account's token.
- An event that a committed state change caused and no delivery was
  enqueued for, or a delivery enqueued for a change that rolled back
  (outbox, design §3.3).
- A non-PDF document parsed or opened by the server process itself.

## 3. Coordination with other items

- **1.4b (claim requested by dneidig on 2026-12-22)** replaces
  `HeaderCheck` with the render worker and probably adds the normalised
  working copy of design §7. This plan adds conversion in front of the same
  `Preparer` hook (§8.3) and a second blob column on `document` (§6). Both
  pull requests touch `prepare.rs`, `intake.rs` and the `document` table;
  under the paths README, whichever merges second rebases. To keep that
  small, conversion is a separate `Converter` trait that runs before the
  `Preparer`, not a change inside it.
- **1.5 and 1.6** call the core actions `Delivered`, `Completed` and
  `Declined` (and 1.5 adds the authentication failure of design §9). Their
  Connect effects come for free from §7.1; they need no Connect code. 1.6
  fills `includeCertificateOfCompletion` (D-0172).
- **Migrations** take their number at merge (§6).

## 4. Crates

| Crate | What it gets |
|-------|--------------|
| `signxline-core` | `Effect::Connect { event, recipient_id }` from the state machine; the event names; the matching of a configuration's or `eventNotification`'s event list to an event (pure) |
| `signxline-connect` (new) | payload building (JSON SIM), HMAC signing, the delivery client with the SSRF guard, the delivery job handler |
| `signxline-convert` (new) | the `Converter` trait, the Gotenberg client, the no-sidecar converter |
| `signxline-store` | tables and methods of §6 on both drivers, `storetest` |
| `signxline-api` | the `/connect` operations, `eventNotification` parsing and storage, turning `Effect::Connect` into deliveries in the write's transaction, wiring the `Converter` into intake and send |
| `apps/signxline` | `connect` and `convert` configuration sections, the worker registering the delivery job, metrics; `connect_configs` in `signxline seed` (design §5.4), known by account and name, each entry the whole configuration |

`signxline-connect` depends on `signxline-core` and `signxline-store`;
`signxline-convert` on no other signxline crate. Neither depends on
`signxline-api`, which depends on them.

## 5. Operations

Added to `api/operations.yaml` and extracted (design §2.2):

| Method and path | operationId |
|-----------------|-------------|
| `GET /connect` | `Connect_GetConnectConfigs` |
| `POST /connect` | `Connect_PostConnectConfiguration` |
| `PUT /connect` | `Connect_PutConnectConfiguration` |
| `GET /connect/{connectId}` | `Connect_GetConnectConfig` |
| `DELETE /connect/{connectId}` | `Connect_DeleteConnectConfig` |
| `GET /connect/secret` | `ConnectHMAC_GetConnectSecret` |
| `POST /connect/secret` | `ConnectHMAC_CreateConnectSecret` |
| `DELETE /connect/secret/{keyId}` | `ConnectHMAC_DeleteConnectSecret` |

- All need an account admin (`USER_LACKS_PERMISSIONS` otherwise), as the
  disclosure writes of Plan 1.3 do. Reads too: a configuration names a
  receiver URL, and a key list is account security.
- **Configurations** (`connectCustomConfiguration`): honoured fields are
  `name`, `urlToPublishTo`, `allUsers`, `userIds`, `allUsersExcept`,
  `allowEnvelopePublish` (the enabled switch, default false),
  `deliveryMode` (`SIM` only), `eventData` (`version: restv2.1`, `format`
  absent or `json`, `includeData`), `events`,
  `includeHMAC`, `includeDocuments`, `includeCertificateOfCompletion`,
  `includeEnvelopeVoidReason`, `requiresAcknowledgement` (decides the
  retries, §7.6). `configurationType` must be `custom`. Every other
  field is accepted and ignored (D-0171), except the ones below and those that ask for a
  format this plan doesn't send (`useSoapInterface: true`, `deliveryMode`
  other than `SIM`, `eventData.format` other than `json`), which are
  refused (D-0171). `envelopeEvents`/`recipientEvents` (the aggregate
  lists) are refused the same way, and so is a missing `version`, which
  the published spec defines as XML. The code is
  `NOT_IMPLEMENTED_IN_THIS_RELEASE`, naming the field.
- **`PUT` changes the fields it is given** and keeps the others, `eventData`
  as a whole. The reference page doesn't say (D-0171). Replacing everything
  would switch a configuration off, and drop its waiting events, whenever
  `allowEnvelopePublish` is left out of a rename. An unknown `connectId` is
  `INVALID_REQUEST_PARAMETER`.
- **Security settings are refused, not ignored,** when they ask for
  something: `requireMutualTls`, `signMessageWithX509Certificate`,
  `includeOAuth`, `enableOAuthPerConfiguration`, `oAuthConfiguration`,
  `password`, `includeCertSoapHeader`, `integratorManaged`, and their
  `eventNotification` counterparts. A caller must not believe a delivery is protected in a way
  it is not. `pausePublish` and `groupIds` are refused for the same reason:
  ignoring them would send what the caller meant to hold back.
- **`allUsersExcept: true`** turns `userIds` into an exclusion list.
  Ignoring it would send exactly the wrong users' envelopes. `allUsers`
  false with no `userIds` is `INVALID_REQUEST_PARAMETER`.
- **`eventNotification`** follows the same rules. It is read by the create
  only; `PUT` of an envelope and of its documents still ignore it. An empty
  object asks for nothing. D-0005 accepts and ignores
  it today, so a create that carries a legacy (aggregate or XML)
  `eventNotification` succeeds now and is refused after this plan, as design
  §11 asks. D-0171 records the change to D-0005.
- An `includeData` entry that is empty (the documentation's own example has
  `[""]`) is skipped. URLs are at most 4096 bytes and hold no user name or
  password.
- At most 20 configurations per account (the limit the JSON SIM page
  gives); the 21st is refused (D-0171).
- `connectId` is a positive integer as a string, assigned by the server from
  a counter on the account that never goes back. A reused ID would send a
  deleted configuration's waiting events to the new one's receiver.
- **HMAC keys** (reference pages `createConnectSecret`,
  `getConnectSecret`, `deleteConnectSecret`):
  - `POST /connect/secret` creates a key and answers `201`. It fails when
    the account already has 2 keys (design §11; the HMAC page allows up to
    100 headers, D-0173).
  - The key is the secret's text as shown, not the bytes it encodes.
  - `GET /connect/secret` lists the account's keys, "truncated to
    preserve security": each secret shows only its first four characters,
    as the HMAC set-up page says the UI does. The full secret is shown only
    once, in the `POST` answer.
  - `DELETE /connect/secret/{keyId}`: `keyId` is not an ID but the
    one-based index of the key in the account's list, oldest first. So
    `1` is the oldest key, and after it is deleted the next key becomes
    `1`. An index past the end answers `INVALID_REQUEST_PARAMETER`.
    Deliveries stop signing with a deleted key at once; the key row is
    deleted, not kept inactive.
  - The reference pages and the eSignature swagger give no response body. The
    published Admin API spec has the same operations for an organization, and
    its `{"secrets": [string]}` is used here (D-0173): `GET` lists the start of
    each secret, oldest first, and `POST` the new one alone, in full.
  - Deleting by index is not safe to retry: a repeated `DELETE …/1` removes
    the next key. That is the documented behaviour, noted in the matrix.
  - The two-key limit is checked with the account's row locked, so two
    concurrent creates can't both pass.

## 6. Data model

Logical model of design §4, physical schema here. One new migration in
both folders, numbered at merge.

- `connect_config`: `account_id`, `connect_id`, `name`, `enabled`,
  `all_users`, `users_excluded`, `user_ids` (JSON), `settings` (JSON),
  `generation` (§7.5), `created_at`, `updated_at`. Primary key
  `(account_id, connect_id)`.
  `settings` holds the URL, events, include options, HMAC and
  acknowledgement flags. The store never reads it, and an
  `eventNotification` is stored in the same form.
- `hmac_key`: `id` (GUID, internal only), `account_id`, `secret`
  (sealed with `KeyRing::seal_secret` under a new `SecretPurpose`, owner the
  key's `id`, D-0122), `prefix` (the first four characters, for `GET`),
  `seq`, `created_at`. The API's `keyId` is the row's one-based position by
  `seq`, worked out on read; two keys can share a `created_at`.
- `envelope_event_notification`: `envelope_id` (primary key) and
  `settings` (JSON), stored at create.
  `PUT` of the envelope does not change it.
- `connect_stream`: `envelope_id`, `target` (`config:<connectId>` or
  `envelope`), `next_seq`. Primary key `(envelope_id, target)`. Its row is
  the lock of §7.5.
- `connect_snapshot`: `id`, `envelope_id`, `summary` (JSON text). One per
  transition, shared by all its deliveries: a send to 1000 recipients makes
  1001 events, and a copy of the summary for each would be hundreds of
  megabytes in one transaction. It is a column, not a blob, because blobs
  are never written while a transaction is open.
- `connect_delivery`: `id`, `account_id`, `envelope_id`, `target`,
  `generation`, `seq`,
  `event`, `recipient_id`, `occurred_at`, `snapshot_id`, `status`
  (`pending`, `delivered`, `failed`, `dropped`), `attempts`, `last_status`,
  `last_error`, `job_id`, `finished_at`. Unique
  `(envelope_id, target, seq)`.
- Finished deliveries and their snapshots are deleted after
  `connect.retention_days` (30) by a daily job.
- `account` gains `next_connect_id`, and `job` gains `lane` (§7.5).
- `document` gains `source_blob_id` (nullable, unique) and
  `source_extension`. After conversion `size`, `sha256` and `file_extension`
  describe the PDF. Until the send, a non-PDF draft document has its
  original in `blob_id`. The send puts the PDF in `blob_id` and the original
  in `source_blob_id`. This needs its own store write:
  `replace_document` returns the old blob for deletion, which here would
  delete the original.

## 7. Connect behaviour

### 7.1 Events come from the state machine (D-0170)

`signxline-core`'s transition function gains `Effect::Connect { event,
recipient_id }` next to the audit effects, for each event of design §11:

| Transition | Effects |
|------------|---------|
| send (draft → sent) | `envelope-sent`; `recipient-sent` per activated recipient |
| routing reaches the next order | `recipient-sent` per newly activated recipient |
| `Delivered` | `recipient-delivered`; `envelope-delivered` the first time |
| `Completed` | `recipient-completed`; `envelope-completed` when the last one completes (carbon copies complete with it and get `recipient-completed`) |
| `Declined` | `recipient-declined`; `envelope-declined` |
| void | `envelope-voided` |
| access-code lockout (1.5) | `recipient-authenticationfailed` |

The last row needs an action 1.5 doesn't have yet; this plan adds
`Action::AuthenticationFailed { recipient_id }`, which changes no status and
yields the Connect effect and an audit effect (design §9.4), so 1.5 calls it
rather than inventing its own.

Cases the table above does not show, each with a core test:

- A certified delivery completes on view, so its `Delivered` yields
  `recipient-delivered`, `envelope-delivered` (the first time),
  `recipient-completed`, and what routing does next, `envelope-completed`
  included.
- Adding, changing or removing a recipient of an open envelope can activate
  others: `recipient-sent` for each. A recipient put back to `created` and
  activated again gets a second `recipient-sent`.
- Moving an open envelope to the recycle bin voids it: `envelope-voided`.
- A carbon copy never reached before the envelope completes gets
  `recipient-sent`, then `recipient-completed`.

**Order within one transition:** recipients first, as the public page "Webhook
event triggers" has it ("Timing of envelope and recipient events"): what the
acting recipient did, then `recipient-sent` by routing order and recipient ID,
then carbon copies' completion. Then the envelope's own event or events:
`sent`, `delivered`, `completed`, `declined` or `voided`.

A request that adds, changes or removes several recipients makes one
transition for each, and a later one can undo what an earlier one did. Its
events are those between the state before the first and after the last.

Effects are consumed in **two** places today: `write.rs` for existing
envelopes, and the create in `envelopes.rs`, which is the usual way to send.
`audit_rows` refuses any effect but an audit one, so an unhandled Connect
effect would fail every create with `status=sent`. Both call one function
that writes the delivery rows and jobs in the transaction of the change.
Targets are matched in that transaction, never in the worker.

### 7.2 Which targets get an event

- Every enabled account configuration whose `events` list has the event
  and whose user filter matches the envelope's sender (`allUsers`, or the
  sender in `userIds`, or not in it with `allUsersExcept`).
- The envelope's `eventNotification`, if it lists the event. Its
  `url` is checked at create as §7.7 says.
- The same receiver URL configured twice gets the event twice; signxline
  does not deduplicate by URL.

### 7.3 Payload (JSON SIM)

Following `connect.schema-v2.json` and the JSON SIM page:

```json
{
  "event": "envelope-sent",
  "apiVersion": "v2.1",
  "uri": "/restapi/v2.1/accounts/<accountId>/envelopes/<envelopeId>",
  "retryCount": 0,
  "configurationId": 3,
  "generatedDateTime": "<RFC 3339, UTC>",
  "data": {
    "accountId": "...",
    "userId": "<sender>",
    "envelopeId": "...",
    "recipientId": "1",
    "envelopeSummary": { }
  }
}
```

- `configurationId` is the `connectId`, or absent for `eventNotification`
  (D-0174). `recipientId` only on recipient events; it is the caller's
  `recipientId`, as in the page's `recipient-sent` example, not the GUID.
- `retryCount` is the delivery's attempts so far, 0 on the first.
  `generatedDateTime` is the time of the event and does not change.
- `envelopeSummary` is present when `includeData` asks for any part of
  it, or when documents or the void reason are asked for, and holds the envelope as `GET /envelopes/{id}` would answer at the
  time of the event, plus the parts asked for: `recipients`, `tabs` (empty
  until 1.4b stores tabs), `custom_fields`, `documents`
  (`includeData` has `documents`, or `includeDocuments` is true: each
  document's PDF, base64). That snapshot is stored in the event's
  transaction (`connect_snapshot`), so retries and late
  deliveries describe the event, not the envelope as it is later. Document
  bytes are not copied into the snapshot; they are attached when the body
  is built, since a sent envelope's documents don't change.
- One snapshot serves every target of a transition, so it holds all that any
  of them asked for. Each body is then cut down to what its own target asked
  for. `voidedReason` is left out unless `includeEnvelopeVoidReason` is true.
- A body larger than `connect.max_payload_bytes` (default 25 MB) drops
  the documents' bytes and sets `data.documentsOmitted` (D-0175); the
  summary stays, with the documents' names, unless it is too large itself:
  then it goes too and `data.summaryOmitted` is set. A summary of more than
  2 MiB is not stored at all, with the same result. The bytes are in
  `envelopeDocuments[].PDFBytes`, as on the JSON SIM page.

### 7.4 HMAC

- With `includeHMAC` set and at least one active key, each delivery
  carries `X-DocuSign-Signature-<n>` for the account's active keys in
  creation order: base64(HMAC-SHA256(secret, exact body bytes)). The secret is the key's
  text in UTF-8, as in the samples of "How to validate an HMAC signature".
- The body is built once per attempt (`retryCount` changes), then signed;
  the bytes signed are the bytes sent.
- With `includeHMAC` and no active key, the delivery goes unsigned and a
  warning is logged once per configuration (D-0173).

### 7.5 Delivery and ordering

- **One job per delivery, chained.** The obvious design, one job per
  (envelope, target) with a dedupe key, loses events: a dedupe key also
  matches a *running* job, so an event committed just after that job's last
  read enqueues nothing and is never sent. Instead:
  - The rule: a stream's *head*, its first pending delivery, has a job that is
    queued or running, and no other delivery has.
  - Writing a delivery locks the `connect_stream` row, takes `next_seq`, then
    restores the rule: it enqueues a `connect.deliver` job if the head has no
    live one.
  - Finishing a delivery (delivered, failed or dropped) locks the same row
    and restores the rule in the same transaction. So does the repair job of
    §7.6, and any new event does for its own stream.
  - Both hold the lock, so one of them always sees the other. On SQLite the
    single writer gives the same guarantee. A `storetest` case runs the two
    against each other on both drivers.
- Order is therefore kept per envelope and target.
- **Fair shares.** Workers that take the oldest job first would all end up
  with one dead receiver that has many envelopes waiting. Each job has a
  *lane* (`job.lane`): its account and target, where all `envelope` targets
  of an account are one lane, since senders choose their URLs. A lane gets at
  most half of `connect.workers`, rounded up and counted over all processes, and the lanes
  with the fewest running go first, in random order among equals
  (`Store::claim_jobs_shared`). With dead lanes on every worker a healthy one
  waits a few attempts, however long the backlogs. Within the
  `envelope` lane a dead receiver can still delay the others of its account.
- **Its own worker pool.** `serve` runs four workers for every job kind, and
  four receivers that hang would stop all other jobs for 30 s at a time.
  Connect jobs get a second `WorkerPool` of `connect.workers` (default 8).
- **Configuration changes:** each attempt reads the configuration as it is
  then (URL, HMAC). Pending deliveries are `dropped` when it was deleted or
  turned off, or its users changed, since the event: the receiver may be
  another one by now. Reading `enabled` and the users at the attempt is not
  enough, because a change can be undone before it. So a configuration has a
  `generation` that goes up with each such change, a delivery keeps the one it
  was matched under, and an attempt needs both to be equal
  (`DeliveryRow::may_go_to`, which also looks at the sender again). The change
  makes the lane's waiting jobs due, so the dropped ones don't hold up new
  events of their streams. So do a deletion, and a change of the URL, which
  may be the correction the messages waited for. A line in the log names each
  dropped message.
- **Leases:** each transaction of an attempt locks the job's row and checks the
  lease token (`ConnectTx::holds_job`). A run that lost its lease writes
  nothing, even if its message was delivered: another run may be sending the
  same one, and the next event must not overtake it.
- `POST`, `Content-Type: application/json`, no redirects followed, no
  proxy. Any 2xx is delivered; anything else, a timeout or a connection
  error is a failed attempt.
- Timeout: `connect.timeout_secs`, default 30 s for the whole exchange
  (design §11). The `create` reference page gives receivers 100 s to
  acknowledge; a receiver built for that may need the setting raised
  (D-0176). Reading the documents from storage has the same limit of its own.
- The handler is idempotent: a delivery already `delivered` is skipped.
  At-least-once means a receiver can see an event twice after a crash
  between the `POST` and the commit. The compatibility docs tell receivers
  to expect that.

### 7.6 Retries (D-0176, D-0178)

Whether a failed delivery is retried depends on the target's
`requiresAcknowledgement` (`requireAcknowledgment` on an
`eventNotification`). The `create` reference page says:

- **false:** a failure is not retried; the integrator handles it.
- **true, with SIM:** the configuration is marked down, the message is
  retried once a day up to ten times, later messages queue behind it
  untried, and when one succeeds the queue is sent in order.

signxline follows the first rule as written. For the second it keeps the
documented guarantees (retried, nothing lost, order kept) with design
§11's schedule instead of the daily one:

- The store's backoff is `min(5 s × 2^(n−1), 1 h)`. The first 10 waits add
  up to 5,115 s; each one after that is 1 h. 33 attempts therefore put
  the last one about 23.4 hours of waiting after the first (23.7 with every
  attempt timing out), the longest schedule within design §11's 24 hours.
- The 33 are counted in the delivery's own `attempts`, not the job's. A job
  whose lease runs out on its last attempt is failed by the store without
  its handler running, which would leave the delivery pending and block its
  stream for ever. The job's `max_attempts` is 168, like the purge's.
- The attempt is counted and the message's parts are read in one
  transaction, so an error of the store costs no attempt. Past three days
  the message is given up instead.
- That alone isn't enough: a run that dies is claimed again when its lease
  ends, with no backoff, so 168 crashes take under three hours. Two rules
  close the gap. An attempt is counted *before* its `POST`, so a message that
  kills the worker still ends as `failed` after 33. And a repair job, every
  five minutes, finds streams whose first pending delivery has no queued or
  running job and, with the stream locked, enqueues one. The handler never
  ends its job for good while its delivery is pending.
- Later deliveries of the same envelope and target wait behind the
  failing one (§7.5). DocuSign holds back the whole configuration;
  signxline holds back only that envelope, so one envelope's bad payload
  can't stop a receiver getting every other envelope's events (D-0178).
- A daily `connect.cleanup` job deletes deliveries finished more than
  `connect.retention_days` ago, their snapshots, and the ended jobs of every
  `connect.` kind. Nothing else deletes ended jobs, and Connect adds one per
  message.
- After the last attempt the head delivery is marked `failed`, logged at
  `warn` with the envelope ID, target and last status, counted in
  `signxline_connect_deliveries_total{result="failed"}`, and the next
  delivery's job is enqueued, with attempts of its own.
- An event more than three days old is given up at its next failure. Without
  that, a dead receiver of an envelope with many events would get 23.4 hours
  of attempts for each in turn, and their rows would stay for years.
- The field is required by the reference page. When a caller leaves it
  out, signxline treats it as `true` (D-0178): silently dropping events is
  the worse failure, and design §11 and the brief ask for retries.

### 7.7 SSRF guard

- Only `https` URLs, and `http` only when `allow_private_targets` is on.
- **Two checks, because one is not enough.** The client's DNS hook filters
  the addresses a name resolves to, and the connection goes to one of those
  (no second lookup). But for a URL whose host is already an IP address,
  `hyper-util` skips the resolver, so `https://169.254.169.254/` would pass
  a guard that lives only there. The parsed URL's host is therefore checked
  first, before every request.
- IPv4: every range that IANA's special-purpose registry lists as not
  globally reachable is refused, and so are multicast, `240.0.0.0/4` and the
  deprecated `192.88.99.0/24`.
- IPv6: only `2000::/3` is allowed, less `2001::/23`, `2001:db8::/32`,
  `2002::/16` and `3fff::/20`. That leaves out `::`, `::1`, `fc00::/7`, `fe80::/10`,
  `fec0::/10`, multicast, IPv4-mapped and both NAT64 prefixes.
- If any address of a name is refused, the target is refused.
- Certificates are checked against the system's roots by `rustls`, not by the
  operating system: on macOS, and it seems Windows, that fetches the issuer's
  URL a certificate names, which the receiver chooses.
- No connection is kept after a message. Senders can name any number of
  receivers, and idle connections to each would use the process's files up.
- The scheme is checked on every attempt too, so an `http` URL saved while
  private targets were allowed stops working once they are not.
- An attempt also fails, and counts, when the message can't be put together:
  an HMAC key, a document or the stored settings can't be read. A message is
  never sent unsigned because its key can't be opened.
- A refused target is `failed` at once with
  `last_error = "target not allowed"`.
- When a configuration is saved or an envelope created, the URL's form and an
  IP host are checked and refused with `INVALID_REQUEST_PARAMETER`. Names
  are not looked up then, so a DNS outage can't fail a create; every
  attempt checks them.
- The guard is for Connect only. `convert.gotenberg_url` is the operator's
  setting and is normally a private address.

## 8. Conversion

### 8.1 Converter

```rust
#[async_trait]
pub trait Converter: Send + Sync {
    /// Formats this converter accepts, besides `pdf`.
    fn accepts(&self, file_extension: &str) -> bool;
    async fn convert(&self, input: &ConvertInput, max_bytes: u64) -> Result<Bytes, ConvertError>;
}
```

- `NoConverter` (no `convert.gotenberg_url`): accepts nothing, so intake
  keeps refusing every non-PDF with `UNSUPPORTED_FILE_TYPE`, the
  documented fallback (design §7).
- `Gotenberg` (with a URL): accepts `html`, `htm` (Chromium route) and
  `docx`, `doc`, `xlsx`, `xls`, `pptx`, `odt`, `rtf`, `txt`, `png`, `jpg`,
  `jpeg` (LibreOffice route; Gotenberg's LibreOffice page lists all of these).
  Images go through the sidecar too, so the server never decodes an
  uploaded image (design §13, D-0177).

**What the converted PDF holds.** Office and HTML documents come out as
ordinary PDFs with a text layer, not page images. That is what anchor
tabs (`anchorString`, Plans 1.4a/1.4b) search, so a sender can place tabs
by text in a converted Word file as in an uploaded PDF. The LibreOffice
call sets `exportFormFields=true` (Gotenberg's default, set explicitly),
so a Word form's fields become AcroForm fields, which
`transformPdfFields` turns into tabs. An image has no text: its PDF is one
picture per page, anchors find nothing, and tabs on it are placed by
coordinates. signxline never runs OCR or layout detection: it costs a lot
of computing, and a misread word in an agreement is worse than none. Images
are accepted only because design §2.3 lists `png` and `jpg`.

### 8.2 Gotenberg client

- `POST {gotenberg_url}/forms/chromium/convert/html` with the document as
  `index.html`, and `POST {gotenberg_url}/forms/libreoffice/convert` with
  the document as `document.<extension>`.
- No document may fetch anything (design §7: `data:` URIs only). The
  Chromium call sets `failOnResourceLoadingFailed=true`. That alone isn't
  enough: a page's address is fetched before it can fail, and its scripts
  run. LibreOffice reads the format from the content, so an `.rtf` holding
  HTML converts as HTML; Gotenberg 9.16 refuses the style sheets such a
  file links, which earlier versions may not. The sidecar must therefore run with outbound
  network denied (Gotenberg's "Restrict outbound requests" page, and a
  container network with no egress). signxline can't enforce the
  sidecar's network, so the README says how,
  and `make test-convert` checks that a document linking an outside URL
  fetches nothing.
- 30 s timeout per document. A timeout or a non-2xx answers
  `UNABLE_TO_LOAD_DOCUMENT` with the `documentId` (D-0006's mapping).
- The multipart body is built in `signxline-convert`, with file names of
  signxline's own (`document.<extension>`), never the caller's.
- The answer is read up to `convert.max_output_bytes` (50 MB), must start
  with `%PDF-`, then goes through the `Preparer` like any uploaded PDF.

### 8.3 Where it runs

- Intake (`intake.rs`) and the single-document `PUT` (`documents.rs`) ask
  the converter whether it accepts the extension, and check how a document
  begins by that extension: PDFs, the zipped Office formats and pictures.
- On send, inline. The budget becomes `api.send_budget_secs` (30) plus 20 s
  per non-PDF document, capped at 120 s (design §6.2); today it is the fixed
  setting. Each non-PDF document is converted,
  then all go to the `Preparer`, then the PDF is stored as `blob_id` and the
  original as `source_blob_id`.
- Less than 1 KB of HTML can make a PDF of 48 MB, so the PDFs of an envelope,
  converted ones included, keep to `api.envelope_max_bytes` together. Each
  conversion gets what is left as its limit.
- The converted PDFs' blobs are put before the transaction and deleted if
  it fails before its commit. A document keeps its name (`a.docx`).
- A draft keeps its originals until it is sent; `GET` of a draft's
  document returns the original, as `application/octet-stream` when it isn't
  a PDF. A send of such a draft when the sidecar is
  no longer configured is `UNSUPPORTED_FILE_TYPE`.

## 9. Configuration

```yaml
connect:
  allow_private_targets: false
  max_payload_bytes: 26214400  # at least 65536
  timeout_secs: 30
  workers: 8
  retention_days: 30
convert:
  gotenberg_url: null          # e.g. http://gotenberg:3000
  timeout_secs: 30
  max_output_bytes: 52428800
```

With `SIGNXLINE_*` overrides as for every section. `examples/dev.yaml`
gets both sections with the defaults.

## 10. Testing

- **Unit (core):** every transition's Connect effects, including the ones
  1.5 and 1.6 will reach (done-when 3); event-list matching.
- **Unit (connect):** HMAC against fixed vectors; payload JSON for each
  event against a checked-in example; the SSRF classifier over a table of
  addresses; body size cap.
- **Store:** `storetest` for every new method on SQLite and PostgreSQL.
- **HTTP:** the `/connect` operations against the contract; isolation for
  each; envelope create with `eventNotification`; a loopback receiver for
  done-when 2 and 4, with time controlled through the job's `run_at`
  rather than waiting.
- **Conversion:** unit tests with a fake converter for intake and send;
  `make test-convert` runs a pinned Gotenberg image in Docker for
  done-when 5, like `make test-pg`. Not part of `make test`.
- **Logs:** a test, like `logs_envelopes.rs`, that sends an HMAC secret
  and a document through Connect and checks neither appears in the logs.

## 11. Open questions

None left. Settled 2026-12-22:

1. **HTTP client: `reqwest`** (§14 has the reasons for the pull request).
   It is already in `Cargo.lock` (0.13.5, through `object_store`), on the
   `hyper`, `rustls` and `tokio` the server uses. Its `multipart` feature is
   *not* turned on: it would add `mime_guess` and `unicase`, for the one
   small form §8.2 sends. The client uses `redirect::Policy::none()` and
   `no_proxy()`, so an `HTTPS_PROXY` in the environment can't route around
   the guard of §7.7.
2. **Images:** through the sidecar (§8.1, D-0177).
3. **Secret responses:** §5.
4. **`requiresAcknowledgement`:** §7.6 (D-0178).

## 12. Decisions to log

| ID | Decision |
|----|----------|
| D-0170 | Connect events are effects of the core state machine; events 1.5 and 1.6 reach are delivered by this plan's code and tested at the core and store level |
| D-0171 | Formats and fields refused vs ignored, security settings refused; amends D-0005 for a legacy `eventNotification`; 20 configurations per account |
| D-0172 | `includeCertificateOfCompletion` is accepted and omitted until Plan 1.6 |
| D-0173 | Two HMAC keys; `keyId` is the one-based index; response bodies of the secret operations, after the Admin API's; `includeHMAC` with no key sends unsigned and warns |
| D-0174 | `configurationId` absent for envelope-level notifications |
| D-0175 | Payload cap drops documents first |
| D-0176 | One chained job per delivery; retry schedule: 33 attempts on the store's backoff, ~23.4 h; failure handling; 30 s timeout against the documented 100 s |
| D-0177 | Images go through the sidecar, not a local wrap; `exportFormFields=true`; the sidecar runs without outbound network |
| D-0178 | `requiresAcknowledgement`: false is never retried, true (and absent) uses the 24-hour schedule and holds back per envelope and target, not per configuration |

## 13. Follow-ups

Tasks that don't block this plan:

1. **Bodies of `/connect/secret`.** Settled for now with the maintainer: the
   Admin API's published shape (D-0173). A public source for the eSignature
   operations themselves would still be better.
2. **More than two HMAC keys.** Design §11 says 2, the HMAC page up to 100.
   Raising the limit is the maintainer's call.
3. **Legacy Connect messages** (`envelopeEvents`/`recipientEvents`,
   aggregate). Refused in this plan; support is proposed in a separate pull
   request after this one merges.
4. **When an envelope becomes `delivered`.** The maintainer settled it on
   2026-12-23: when all recipients who can act have opened it. Plan 1.5
   changes the state machine, and this plan's event follows the status.
5. **A sender who leaves the account.** Nothing removes a membership yet. The
   plan that adds it should decide what happens to the `eventNotification` of
   that person's open envelopes, which goes on.
6. **Retries over 15 days,** as the public page has them, with the three-day
   age limit. The maintainer kept the 24 hours of design §11 for this plan.
7. **Claiming with a large backlog.** `claim_jobs_shared` ranks every due job
   at each claim: about 80 ms with 100,000 of them.

## 14. Notes for the pull request

**Why `reqwest` for outgoing HTTP:**

- No new package: it is already built into the server through
  `object_store`, on the same `hyper`, `rustls` and `tokio`. The pull
  request shows that `Cargo.lock` gains only signxline's own two crates.
- One HTTP stack to patch and audit, and none of our own connection code.
- Room for what Connect may need later: mutual TLS, OAuth and proxies.
- It allows the SSRF guard: a DNS hook, no redirects, no proxy.
