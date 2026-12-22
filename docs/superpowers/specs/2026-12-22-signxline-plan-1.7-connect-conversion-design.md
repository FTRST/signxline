# Plan 1.7 — Connect and conversion: design

- **Item:** [#9](https://github.com/occupysaas/signxline/issues/9), brief
  [`docs/paths/plan-1.7-connect-conversion.md`](../../paths/plan-1.7-connect-conversion.md)
- **Status:** draft. The claim on #9 is requested and not yet confirmed;
  work goes ahead on the claimant's fork in the meantime, at the
  claimant's own risk of a decline.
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
- **How this was written:** by hand on Claude Opus 5.5, as CONTRIBUTING §3
  asks for the model and effort; the pull request says so.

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
| `apps/signxline` | `connect` and `convert` configuration sections, the worker registering the delivery job, metrics |

`signxline-connect` and `signxline-convert` depend on `signxline-core` and
not on `signxline-api`, so `api` depends on them, not the other way round.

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
  `name`, `urlToPublishTo`, `allUsers`, `userIds`, `allowEnvelopePublish`
  (the enabled switch), `deliveryMode` (`SIM` only), `eventData`
  (`format: json`, `version: restv2.1`, `includeData`), `events`,
  `includeHMAC`, `includeDocuments`, `includeCertificateOfCompletion`,
  `includeEnvelopeVoidReason`, `requiresAcknowledgement` (decides the
  retries, §7.6). `configurationType` must be `custom`. Every other
  field is accepted and ignored (matrix), except the ones that ask for a
  format this plan doesn't send (`useSoapInterface: true`, `deliveryMode`
  other than `SIM`, `eventData.format` other than `json`), which are
  refused (D-0171). `envelopeEvents`/`recipientEvents` (the aggregate
  lists) are refused the same way.
- At most 20 configurations per account (the limit the JSON SIM page
  gives); the 21st is refused (D-0171).
- `connectId` is a positive integer as a string, assigned by the server.
- **HMAC keys** (reference pages `createConnectSecret`,
  `getConnectSecret`, `deleteConnectSecret`):
  - `POST /connect/secret` creates a key and answers `201`. It fails when
    the account already has 2 keys (design §11; the HMAC page allows up to
    100 headers, D-0173).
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
  - The reference pages and the swagger give no response body (`{}` in
    their examples). The bodies are signxline's own and are logged in
    D-0173: `POST` answers `{"keyId": "<index>", "secret": "<full>",
    "createdDateTime": "..."}`, `GET` answers `{"secrets": [{"keyId",
    "secret" (truncated), "createdDateTime"}]}`. The SDKs return these
    operations' bodies untyped, so no SDK depends on a shape.

## 6. Data model

Logical model of design §4, physical schema here. One new migration in
both folders, numbered at merge.

- `connect_config`: `account_id`, `connect_id`, `name`, `url`,
  `all_users`, `user_ids` (JSON), `enabled`, `events` (JSON), `include_data`
  (JSON), `include_documents`, `include_certificate`,
  `include_void_reason`, `hmac`, `created_at`, `updated_at`. Unique
  `(account_id, connect_id)`.
- `hmac_key`: `id` (GUID, internal only), `account_id`, `secret`
  (sealed with the account key, as TOTP secrets are, D-0122), `prefix`
  (the first four characters, for `GET`), `created_at`. The API's `keyId`
  is the row's one-based position by `created_at`, worked out on read.
- `envelope_event_notification`: `envelope_id` (primary key), the same
  fields as a configuration minus the user filter, stored at create.
  `PUT` of the envelope does not change it once sent.
- `connect_delivery`: `id`, `account_id`, `envelope_id`, `target`
  (`config:<connectId>` or `envelope`), `seq` (per envelope and target),
  `event`, `recipient_id`, `occurred_at`, `snapshot_blob` (the envelope
  summary at the time of the event, §7.3), `status` (`pending`,
  `delivered`, `failed`), `attempts`, `last_status`, `last_error`,
  `delivered_at`. Unique `(envelope_id, target, seq)`.
- `document` gains `source_blob_id` (nullable): set only for a converted
  document. `blob_id` stays the PDF everything else reads, so 1.3's and
  1.4b's code keep working; the original is kept for the archive (design
  §7).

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
yields only the effect, so 1.5 calls it rather than inventing its own.

`write.rs` turns each `Effect::Connect` into one `connect_delivery` row
per matching target (§7.2), and one delivery job per (envelope, target)
(§7.5), in the same transaction as the change. Nothing is matched or
built in the worker that the transaction could have decided.

### 7.2 Which targets get an event

- Every enabled account configuration whose `events` list has the event
  and whose user filter matches the envelope's sender (`allUsers`, or the
  sender in `userIds`).
- The envelope's `eventNotification`, if it lists the event. An
  `eventNotification` whose `url` fails the SSRF check is refused at create
  with `INVALID_REQUEST_PARAMETER` rather than failing silently later.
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
  (D-0174). `recipientId` only on recipient events.
- `envelopeSummary` is present when `includeData` asks for any part of
  it, and holds the envelope as `GET /envelopes/{id}` would answer at the
  time of the event, plus the parts asked for: `recipients`, `tabs` (empty
  until 1.4b stores tabs), `custom_fields`, `documents`
  (`includeDocuments`: each document's PDF, base64). That snapshot is
  written to a blob in the event's transaction, so retries and late
  deliveries describe the event, not the envelope as it is later. Document
  bytes are not copied into the snapshot; they are attached when the body
  is built, since a sent envelope's documents don't change.
- A body larger than `connect.max_payload_bytes` (default 25 MB) drops
  the documents and sets a `documentsOmitted` note (D-0175); the summary
  stays.

### 7.4 HMAC

- With `includeHMAC` set and at least one active key, each delivery
  carries `X-DocuSign-Signature-<n>` for the account's active keys in
  creation order: base64(HMAC-SHA256(secret, exact body bytes)).
- The body is built once per attempt (`retryCount` changes), then signed;
  the bytes signed are the bytes sent.
- With `includeHMAC` and no active key, the delivery goes unsigned and a
  warning is logged once per configuration (D-0173).

### 7.5 Delivery and ordering

- One job kind, `connect.deliver`, with dedupe key
  `connect:<envelopeId>:<target>`. It sends that target's pending
  deliveries of the envelope in `seq` order and stops at the first that
  fails, which it retries. So order is kept per envelope and target, and
  a dead receiver never holds up another target.
- `POST`, `Content-Type: application/json`, no redirects followed, no
  proxy. Any 2xx is delivered; anything else, a timeout or a connection
  error is a failed attempt.
- Timeout: `connect.timeout_secs`, default 30 s for the whole exchange
  (design §11). The `create` reference page gives receivers 100 s to
  acknowledge; a receiver built for that may need the setting raised
  (D-0176).
- The handler is idempotent: a delivery already `delivered` is skipped.
  At-least-once means a receiver can see an event twice after a crash
  between the `POST` and the commit; DocuSign documents the same for its
  own retries.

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
  up to 5,115 s; each one after that is 1 h. A delivery job therefore has
  `max_attempts = 33`: the last attempt comes about 23.4 hours after the
  first, the longest schedule within design §11's 24 hours.
- Later deliveries of the same envelope and target wait behind the
  failing one (§7.5). DocuSign holds back the whole configuration;
  signxline holds back only that envelope, so one envelope's bad payload
  can't stop a receiver getting every other envelope's events (D-0178).
- After the last attempt the head delivery is marked `failed`, logged at
  `warn` with the envelope ID, target and last status, counted in
  `signxline_connect_deliveries_total{result="failed"}`, and the job moves
  on to the next delivery of that envelope and target with a fresh attempt
  count.
- The field is required by the reference page. When a caller leaves it
  out, signxline treats it as `true` (D-0178): silently dropping events is
  the worse failure, and design §11 and the brief ask for retries.

### 7.7 SSRF guard

- Only `https` URLs, and `http` only when `allow_private_targets` is on.
- The host is resolved once per attempt, every address is checked, and
  the connection goes to a checked address (no second lookup). Refused:
  loopback, private (RFC 1918, `fc00::/7`), link-local, unspecified,
  multicast, broadcast, `100.64.0.0/10`, and IPv4-mapped forms of these.
- A refused target fails the attempt as permanent; the delivery is
  `failed` at once with `last_error = "target not allowed"`.
- The check runs at configuration save and at envelope create (so the
  caller hears about it) and again on every attempt (DNS can change).

## 8. Conversion

### 8.1 Converter

```rust
#[async_trait]
pub trait Converter: Send + Sync {
    /// Formats this converter accepts, besides `pdf`.
    fn accepts(&self, file_extension: &str) -> bool;
    async fn convert(&self, input: &ConvertInput) -> Result<Bytes, ConvertError>;
}
```

- `NoConverter` (no `convert.gotenberg_url`): accepts nothing, so intake
  keeps refusing every non-PDF with `UNSUPPORTED_FILE_TYPE`, the
  documented fallback (design §7).
- `Gotenberg` (with a URL): accepts `html`, `htm` (Chromium route) and
  `docx`, `doc`, `xlsx`, `xls`, `pptx`, `odt`, `rtf`, `txt`, `png`, `jpg`
  (LibreOffice route; Gotenberg's LibreOffice page lists all of these).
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
coordinates. Finding fields in a picture (OCR, layout detection) is out of
scope.

### 8.2 Gotenberg client

- `POST {gotenberg_url}/forms/chromium/convert/html` with the document as
  `index.html`, and `POST {gotenberg_url}/forms/libreoffice/convert` with
  the document under its name and extension.
- No document may fetch anything (design §7: `data:` URIs only). The
  Chromium call sets `failOnResourceLoadingFailed=true`. That alone isn't
  enough: Gotenberg's docs say LibreOffice reads the format from the
  content, so an `.rtf` holding HTML converts as HTML and requests the
  style sheets it links. The sidecar must therefore run with outbound
  network denied (Gotenberg's "Restrict outbound requests" page, and a
  container network with no egress). signxline can't enforce the
  sidecar's network, so the `convert` docs and the compose example do,
  and `make test-convert` checks that a document linking an outside URL
  fetches nothing.
- 30 s timeout per document. A timeout or a non-2xx answers
  `UNABLE_TO_LOAD_DOCUMENT` with the `documentId` (D-0006's mapping).
- The result must start with `%PDF-`, then goes through the `Preparer`
  like any uploaded PDF.

### 8.3 Where it runs

- Intake asks the converter whether it accepts the extension; that is the
  only change to intake's refusal.
- On send (inline, within the send budget of design §19: 30 s plus 20 s
  per non-PDF document, cap 120 s), each non-PDF document is converted,
  the PDF stored as `blob_id` and the original as `source_blob_id`, then
  all documents go to the `Preparer`.
- A draft keeps its originals until it is sent; `GET` of a draft's
  document returns the original.

## 9. Configuration

```yaml
connect:
  allow_private_targets: false
  max_payload_bytes: 26214400
  timeout_secs: 30
convert:
  gotenberg_url: null          # e.g. http://gotenberg:3000
  timeout_secs: 30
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

1. **HTTP client: `reqwest`.** It is already in `Cargo.lock` (0.13.5,
   through `object_store`), on the same `hyper`, `hyper-util`, `rustls`
   and `tokio` the server uses, so it adds no new package. Only features
   may be added (`multipart` for Gotenberg), checked with `make deny`.
   Tokio is the runtime under both options, not a client. The SSRF guard
   (§7.7) uses reqwest's `dns_resolver` hook to resolve and filter
   addresses itself, `redirect::Policy::none()` and `no_proxy()`, so a
   `HTTPS_PROXY` in the environment can't route around the guard. reqwest
   also leaves room for Connect's mutual TLS and OAuth (later items)
   without changing client.
2. **Images:** through the sidecar (§8.1, D-0177).
3. **Secret responses:** §5.
4. **`requiresAcknowledgement`:** §7.6 (D-0178).

## 12. Decisions to log

| ID | Decision |
|----|----------|
| D-0170 | Connect events are effects of the core state machine; events 1.5 and 1.6 reach are delivered by this plan's code and tested at the core and store level |
| D-0171 | Formats and fields refused vs ignored on a configuration; 20 configurations per account |
| D-0172 | `includeCertificateOfCompletion` is accepted and omitted until Plan 1.6 |
| D-0173 | Two HMAC keys; `keyId` is the one-based index; response bodies of the secret operations; `includeHMAC` with no key sends unsigned and warns |
| D-0174 | `configurationId` absent for envelope-level notifications |
| D-0175 | Payload cap drops documents first |
| D-0176 | Retry schedule: 33 attempts on the store's backoff, ~23.4 h; failure handling; 30 s timeout against the documented 100 s |
| D-0177 | Images go through the sidecar, not a local wrap; `exportFormFields=true`; the sidecar runs without outbound network |
| D-0178 | `requiresAcknowledgement`: false is never retried, true (and absent) uses the 24-hour schedule and holds back per envelope and target, not per configuration |
