# signxline

signxline is an open-source, clean-room electronic-signature platform that
is wire-compatible with the DocuSign eSignature REST API v2.1. It is
licensed Apache-2.0, so businesses and consumers can use, embed and resell
it freely.

"Wire-compatible" means that an application written against DocuSign's
official, MIT-licensed eSignature SDKs works against signxline by changing
only the OAuth base path, the REST base path and its credentials. No code
changes and no SDK forks are needed. signxline is not affiliated with,
endorsed by, or derived from DocuSign, Inc.

## A look at signing

These pictures show the real server with a
made-up contract.

![A contract on the signing page, on a computer and on a phone. A box is ticked, a phone number and the date are filled in, and it is signed "Jordan Rivera".](docs/images/signing.png)

Signers fill in and sign on a computer or a phone. What they have entered is
saved, so they can go on somewhere else.

<img src="docs/images/adopt-signature.png" width="600" alt="The dialog for a signature, with the choices Draw, Type and Upload. The name Jordan Rivera is typed and shown in a script font.">

A signature can be drawn, typed or uploaded.

## Status

Early development. The
[releases](https://github.com/occupysaas/signxline/releases) are previews.
The newest is `v0.2.0-rc.1`. Its [notes](CHANGELOG.md) say what works, what doesn't
yet, and how to upgrade.

- Plan 1.0 (spikes) is complete; see `spikes/` and the
  [implementation record](docs/superpowers/2026-11-06-plan-1.0-implementation-record.md).
- Plan 1.1 (foundation) is complete; see the
  [implementation record](docs/superpowers/2026-12-14-plan-1.1-implementation-record.md).
  The `signxline` binary loads its configuration, refuses to start on a
  database it doesn't match, migrates SQLite or PostgreSQL, stores encrypted
  blobs on disk or S3, runs a durable job queue, and serves `/healthz`,
  `/readyz` and metrics.
- Plan 1.2 (OAuth and accounts) is complete; see the
  [implementation record](docs/superpowers/2026-12-16-plan-1.2-implementation-record.md).
  The server issues tokens with the authorization code grant (PKCE),
  refresh and the JWT bearer grant, answers `/oauth/userinfo`, signs users
  in with a password and an optional TOTP code, and serves TLS.
- Plan 1.3 (contract and envelopes) is built. The REST API
  (`/restapi/v2.1`) creates, sends, voids and lists envelopes, with their
  recipients, documents, custom fields, folders and audit events, and keeps
  the account's consumer disclosure. The DocuSign SDKs for Node, Python,
  Java and C# get a token with the JWT grant, create a draft, send it, read
  it and its contents, and move it to the recycle bin and back
  ([`spikes/sdk-smoke`](spikes/sdk-smoke/README.md)). In that check the C#
  envelope calls use a token from the authorization code grant, not the SDK's
  own.
  [The matrix](docs/compat/matrix.md) lists what differs.
- Plan 1.7 (Connect and conversion) is built. Webhooks can be set up for an
  account or for one envelope; their JSON messages are signed, kept in order
  and tried again. With a Gotenberg sidecar, HTML, Office and image files are
  converted to PDF when they are sent.
- Plan 1.4b (the PDF engine in the server) is built on the library of Plan
  1.4a, [`crates/signxline-pdf`](crates/signxline-pdf/README.md). Envelopes
  take the 18 tab types, anchors and `transformPdfFields`; pages, page
  images and form data can be read. Every PDF is opened in a separate worker
  process with its own limits (see "Operations notes").
- Plan 1.5 (signing) is built. Recipients open the
  [signing page](apps/signing-ui/README.md) from an email or inside an app.
- Plan 1.6 adds completion. After the last signature the envelope stays
  `delivered` until the worker has stored every sealed PDF. It then becomes
  `completed`. The sender and email signers get download links valid for
  90 days. The sender's app handles embedded signers.
- Plan 1.8 tests the whole server with DocuSign's own example programs for Node,
  Python, Java and C#, unchanged. A browser signs, and two independent
  validators check the sealed files. The results are in
  [the matrix](docs/compat/matrix.md). A release needs the same run on its own
  image. `make conformance-prepare` and `make conformance` run it locally.
- Plan 2.5 (workflows) is built, for the API: pauses, planned and delayed sends,
  reminders and deadlines, conditional signers, signing in person, documents that
  only some recipients see, and bulk sending. There are no pages for it yet.
- Plan 4.4 adds eight [starter agreements](templates/README.md).
  No lawyer has reviewed these texts yet.
- Plan 2.2 (the template format) is built. Contracts with blanks, tables and places
  to sign are files that people can read and write; a library turns them into
  tagged PDFs with their fields. The [guide](docs/template-format/README.md) has an
  example. The page for editing them is Plan 4.3.
- Plan 2.1 (templates) is built, for the API: templates with documents, roles,
  tabs and custom fields, and envelopes made from one template or from several
  (`compositeTemplates`). Sharing templates isn't offered yet.
- Plan 2.4 (responsive signing) is built: a document sent as HTML
  (`documents[].htmlDefinition`) becomes a PDF, and a signer can read and sign it
  as text that fits a phone's screen, with a switch back to the pages. The
  signing page draws that text itself and never shows the sender's HTML.

- Plan 2.3 (the sending console) is built: a web page to prepare, send and follow
  envelopes, which other applications can also open for their users.
- Plan 3.1 lets people sign in with your organisation's OpenID Connect provider.
  See [the guide](docs/sign-in.md).
- Plan 3.2 adds users, groups, permission profiles and shared access to
  the API. See the [spec](docs/superpowers/specs/2026-12-29-signxline-plan-3.2-users-permissions-design.md) and [plan](docs/superpowers/plans/2026-12-29-signxline-plan-3.2-users-permissions.md).
- Plan 3.3 (brands and signing groups) is built. In the sending console, admins
  manage brands and senders choose one for a draft. A brand puts your name,
  logo and colours on mails and the signing page. Use the API for landing pages,
  links, languages and signing groups. Any one member of a signing group signs.
- Plan 3.4 (SMS and phone) is built: invitations by text, and phone checks before
  signing, with a provider that you choose.
- Plan 3.5 (account settings) is built, for the API: signing dates, expiry, access
  codes, types of fields, password rules, and custom fields of the account. There
  is no page for it yet.
- Plan 3.6 is for those who run signxline for others: sign-up, limits, suspension and
  a master key in a KMS. See [the guide](docs/hosting.md).

The desktop app (sub-project 4) has begun too, in
[`apps/desktop`](apps/desktop/README.md), for Linux, macOS and Windows. It opens a
PDF, lets you fill it in and sign it, and saves a flattened copy, with a digital
seal if you like. All of that works without a network. Connected to a server, it can
also send the PDF for signature, follow it and download the result; see [how to
connect it](apps/desktop/README.md#the-server). There is no release of it.

Who is working on what, and what is free to pick up, is in
[docs/paths/README.md](docs/paths/README.md).

To try the latest preview with real email on your own machine, follow
[`e2e-test`](e2e-test/README.md). It needs Docker and Node.

**Releases** of the server are made from the branch `release`
([how](docs/server-release.md)). [CHANGELOG.md](CHANGELOG.md) says what works in
each and what doesn't yet. A version with a hyphen, such as `0.1.0-rc.1`, is a
preview.

Nothing here is ready for production use.

## Quick start

You need Rust (installed with [rustup](https://rustup.rs); the version is
pinned in `rust-toolchain.toml`) and `make`.

```bash
make dev
```

The first run creates a master key in `data/master.key` and a SQLite
database in `data/`, then serves on `127.0.0.1:8080` (metrics on `:9090`).
Check it with `curl -s localhost:8080/readyz`. To add a development account
and user (`admin@example.test`, password `change-me-now`):

```bash
cargo run -p signxline -- --config examples/dev.yaml seed examples/seed.yaml
```

Run the tests:

```bash
make test
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for the other commands.

The desktop app also needs Node and, on Linux, some system packages. The
server needs none of them. See
[apps/desktop/README.md](apps/desktop/README.md).

To try OAuth locally, seed an integration key and a consent with
`examples/seed-oauth.yaml`; its comments show how to add a throwaway RSA
key for the JWT grant.

## Run with Docker

[`examples/compose.yaml`](examples/compose.yaml) runs the server with
PostgreSQL and Gotenberg on one machine. You need Docker 28 or later with
Compose, and nothing else. Each
[release](https://github.com/occupysaas/signxline/releases) has an image: to use
it, `export SIGNXLINE_IMAGE=ghcr.io/occupysaas/signxline:<version>`, with the
examples of the same version. Or build it, which compiles the server and takes a
while:

```bash
docker build -t signxline .
```

Then make the secrets, each a file of its own, and start everything:

<!-- scripts/test-image.sh runs the blocks between these two comments as they are. -->
```bash
cd examples
mkdir -m 700 secrets && (
  docker compose run --rm -T setup keys generate-master > secrets/master_key
  head -c 24 /dev/urandom | base64 > secrets/db_password
  head -c 24 /dev/urandom | base64 > secrets/admin_password
  docker compose run --rm -T certificate | tar -xf - -C secrets
  chmod 444 secrets/*
)
chmod a+r compose.config.yaml
docker compose up -d
curl --cacert secrets/ca.crt --fail --retry 150 --retry-delay 2 --retry-all-errors \
  --retry-max-time 300 --max-time 10 "https://localhost:${SIGNXLINE_PORT:-8443}/readyz"
```

If one of these commands failed the first time, and only while there is no data
yet, run `docker compose down -v`, delete `secrets` and start again: on a real
installation the same steps destroy the documents, the database and the key.

The `curl` command waits up to five minutes and then answers
`{"blobs":"ok","schema":"ok","store":"ok"}`. Add an account and a
user, whose password is the one in `secrets/admin_password`:

```bash
account=$(docker compose run --rm -T server account create --name "Example Co")
docker compose run --rm -T server user create --email admin@example.test --name "Example Admin" \
  --account "$account" --role admin --password-stdin < secrets/admin_password
```
<!-- end of what scripts/test-image.sh runs -->

- **Keep `secrets/master_key` safe, and apart from the backups.** Without it
  nobody can read the stored documents, so the commands make secrets only when
  there is no `secrets` folder yet. The folder is closed to other users;
  the files in it are readable, as the programs in the containers run as users
  of their own.
- The certificate is for `localhost` and for trying things out. For a real
  name put your certificate and key in `secrets/tls.crt` and `secrets/tls.key`,
  the name in `hosts` in `examples/compose.config.yaml`, and change `ports` in
  `examples/compose.yaml`: SDKs are told `https://` and the name, without a
  port, so clients must reach the server on port 443.
- For another port on this machine set `SIGNXLINE_PORT`, and the same port in
  `oauth_url` and `signing.url` in `examples/compose.config.yaml`: signing works only at that
  address, and the links in the emails hold it.
- `docker compose down` stops everything and keeps the data. With `-v` it
  deletes the database and the documents too.
- With Podman: `export BUILDAH_FORMAT=docker
  COMPOSE_FILE=compose.yaml:compose.podman.yaml` before the commands. Its own
  image format has no health check, and it has no isolated gateway. Compose
  needs its socket: `systemctl --user start podman.socket`.
- With SELinux, containers can't read the files in `secrets/` until they are
  labelled for them: `chcon -t container_file_t secrets/*` after the `chmod`.
  The configuration file is labelled by its mount. This example was not yet run
  on a machine with SELinux, nor with Docker's user namespaces
  (`userns-remap`).

The image runs as user 10001, also with a read-only root and without any
capability; it writes to `/data` only. A folder of the host that you mount there
must belong to that user. The configuration is `/etc/signxline/config.yaml`:
mount your own over it. `docker run --rm signxline <command>` runs any other
command. The health check is `signxline healthcheck`, which asks for `/readyz`;
a server with the role `worker` listens on nothing, so switch the check off for
it.

## Account access

For a new membership, `user create --account ID --role ROLE` and the
seed file's `role` accept `admin`, `sender` and `viewer`. These select
DS Admin, DS Sender and DS Viewer. A sender can upload and send, including
in bulk. A viewer can read their own envelopes through the API. Group
profiles can add rights. Check Everyone as well as custom groups.
Seeding again can change the default account. It leaves existing profiles
and membership states alone, including closed memberships. A membership
made here ends an open invitation to the same address and has an entry in
the account's audit log.

An admin can see the account's envelopes, invite and close members,
assign profiles, manage groups and grant shared access through the API.
An admin cannot set another person's password, change their email address,
or rename a person who also belongs to another account. The API protects
the last active admin against closure and loss of admin rights.

If no admin can sign in, use the server CLI with the affected account ID
and a new address you control. Supply a fresh password on standard input.

```sh
signxline user create --account "$account" --role admin --name "Recovery Admin" \
  --email recovery@example.org --password-stdin < recovery-password
```

This creates an active admin immediately. Sign in with that user through
your OAuth client. Restore access for a permanent admin before closing
the recovery membership.

For an open invitation without working mail, use the `userId` returned
when inviting the person.

```sh
signxline user activate --account "$account" --user "$invitation_id"
```

This replaces the link and prints a new one. Deliver it privately. Keep
it out of logs. The recipient still has to accept within seven days.
An access code set on the invitation still applies.

People can also sign in with your organisation's OpenID Connect provider, beside
passwords or instead of them. See [docs/sign-in.md](docs/sign-in.md).

## Operations notes

See [Hosting](docs/hosting.md) for sign-up, quotas and suspension, and
[Check usage](docs/hosting.md#check-usage) for account metrics.

- **Hosts.** `serve` (roles `api` and `all`) needs `hosts.oauth` and
  `hosts.rest`, host names without scheme or port. The OAuth addresses
  answer only on the OAuth hosts (D-0120), the JWT grant accepts only an
  OAuth host as its `aud`, and `base_uri` in `/oauth/userinfo` is
  `https://` and the first REST host. One name may be in both lists.
- **Invitations.** Set optional `oauth_url` to the public sign-in origin, including any port
  (for example `https://accounts.example.com:8443`). Use a host in
  `hosts.oauth`. Invitation mail and `user activate` otherwise use the first
  OAuth host and, in HTTP development mode, the listener port.
  The same URL restrictions apply as for `signing.url`.
- **Signing.** Give signing a host of its own, such as
  `https://sign.example.org`, separate from the API. Route that host to
  the server and keep signing links out of proxy logs. Every role of
  `serve` needs `signing.url`, the scheme, host and
  port that recipients reach the signing pages at. It must be `https`, except on
  a loopback address in `dev` mode. The signing pages answer only on its host.
  `link_days` (120) says how long the link in a mail works and
  `session_idle_minutes` (20) when a session without a request ends.
- **Console in a frame.** Applications can open an envelope for its sender
  (`POST …/envelopes/{envelopeId}/views/sender`, `edit` or `correct`). A page
  of yours may show it in a frame only if `console.frame_ancestors` lists the
  page's exact origin, as `[https://app.example.com]`; the list is empty by
  default and takes no wildcards. The login and the pages of a whole account
  are never framed. A browser that blocks partitioned cookies in frames needs
  the link in a tab of its own.
- **Console records.** The console records who did what in it, denied
  requests included. `console.access_retention_days` (365, from 1 to 3650)
  says how long these rows are kept; the hourly cleanup deletes older ones.
- **TLS.** `serve` terminates TLS itself (TLS 1.2 and 1.3, with HSTS), from
  `server.tls.cert_file` and `server.tls.key_file`. Without `server.tls` it
  refuses to start, except in `dev` mode on a loopback address, which
  serves plain HTTP. The metrics listener is always plain HTTP: keep it on
  loopback. `server.max_connections` (default 512) caps the TLS connections
  served at once; further clients wait until one ends, so keep it below the
  process's open-file limit (`ulimit -n`). `server.idle_timeout_secs`
  (default 60) closes a TLS connection that has had no request in flight
  for that long. `server.request_body_timeout_secs` (default 60) answers
  `408 Request Timeout` to a request whose body stops arriving for that
  long; a body that keeps arriving, however slowly, is not cut off, nor on
  HTTP/2 one that waits while another on the same connection arrives.
  `server.request_timeout_secs` (default 1800) drops the connection of a
  request still in flight after that long, until its response is sent in
  full: a slow body, a hung handler or a client that stops reading the
  response. On HTTP/2 the other requests on that connection end with it.
  The default fits the largest request of the default `api` limits (about
  141 MB) at about 0.63 Mbit/s: when you raise `api.envelope_max_bytes`,
  raise it to the largest request divided by the slowest upload rate you
  want to serve. HTTP/1 request heads have 10 s; HTTP/2 heads are limited
  to 16 KiB, with 200 streams per connection. These limits apply to the
  TLS listener only and are for all clients together: one client can
  still hold connections for up to `server.request_timeout_secs`, so put
  a proxy with per-client limits in front of a listener exposed to the
  internet.
- **Database password.** `store.password_file` names a file with the password
  for a PostgreSQL `store.url` that has none. So it is in no configuration file
  and no environment variable.
- **Envelope expiry.** New sends expire after 120 days by default. Set
  `api.default_expiry_days` to 1–3650 days or 0 to disable the default.
  An admin of an account can set another default for it, and senders can
  override both with `notification.expirations`. No change of a default touches
  sent envelopes.
- **Account settings.** The admins of an account change them over the API
  (`/settings`, `/settings/tabs`, `/settings/password_rules` and `/custom_fields`);
  the [matrix](docs/compat/matrix.md) lists what works. New passwords have to keep
  the rules of every account of the user, with at least six characters. The
  table `account_change` records who changed what. A `date_format` in a seed file
  overwrites the admin's choice on each run, so leave it out if they should choose.
- **Planned sends, delays, reminders and deadlines** need a process of role `worker`
  or `all`. While none runs, they wait and are made up for later; a link stops at
  the deadline all the same. Keep the clocks of all hosts in step. If a mail
  server breaks off just after it took a message, the message goes out again:
  an invitation can come twice, but the envelope is never sent twice.
- **REST API limits.** The `api` section sets the largest document
  (`document_max_bytes`, 25 MiB) and envelope (`envelope_max_bytes`,
  100 MiB, at most 1 GiB), how long a deleted draft can be restored
  (`draft_retention_days`, 30) and how long a send may spend preparing its
  documents (`send_budget_secs`, 30; more for conversion and completion checks, see below). The HTML
  documents of one call get the same budget for their reading, so a create
  that also sends can take it twice. A request body is read into memory
  whole and may be a third larger than `envelope_max_bytes`, as base64
  needs, plus 1 MiB, so plan the memory for several at once. Reading its
  JSON can take up to about 800 MB on top with these defaults. A JSON body
  may hold 2,000,000 names and values, objects and lists counted twice, and
  be nested 1000 levels deep; these two are fixed. The worker
  purges deleted drafts, so a deployment without a process of role `worker`
  or `all` keeps them.
- **PDF worker.** Every PDF is opened, searched and rendered in a child
  process of the `signxline` binary, one per request, with its own limits.
  The `render` section sets how many children may run at once, in three
  kinds of slot, each 1 to 64: `send_workers` (2) for sends, for tabs
  added after a send and for reading HTML documents (`htmlDefinition`) on a
  create or a `PUT …/documents`, `job_workers` (1) for preparing drafts in the
  background, and `image_workers` (2) for page images. It also sets each
  child's limits: `memory_mib` (2048, 256 to 65,536) of address space,
  `prepare_cpu_secs` and `prepare_wall_secs` (20 and 30) to prepare one
  document, and `image_cpu_secs` and `image_wall_secs` (10 and 15) for one
  page request, each 1 to 600 seconds. A page request that finds no free
  slot within `image_wall_secs` gets `503`. Before accepting a send the
  server tries completion with the longest values. Documents share the
  send slots with other requests. One account holds at most half of the send
  slots, rounded up (1 with the default of 2): its sends, its tabs added after
  a send and its trials wait for its own share, so one account cannot hold
  every slot. The trials of a process share a budget of
  1 GiB, estimated from the sizes of the documents and fields and 256 MiB for
  each additional document in flight. So even with more slots one trial
  runs at most four documents at once, and no more than its account's share. The
  certificate and combined files follow in order. The trial adds 50 ms
  per page (up to 100 s) to the send deadline. Waiting for memory and
  slots counts towards that deadline. A timeout while waiting for a slot
  returns `503`, also for tabs added after a send. A process of role
  `api` has the send and image slots, one of role `worker` the job slots,
  and one of role `all` all three, so the children of one process use at
  most the sum of its slots times `memory_mib`: with the defaults 10 GiB
  for `all` (5 × 2 GiB), 8 GiB for `api` and 2 GiB for `worker`. Plan the
  memory for that, beside the request bodies above. **Linux** is the
  platform, where every limit applies. Elsewhere the memory limit is not
  enforced (on Windows only the wall clock is), and `serve` refuses to
  start unless `render.allow_unenforced_memory_limit` is `true` (or
  `SIGNXLINE_RENDER__ALLOW_UNENFORCED_MEMORY_LIMIT=true`), then logs a
  warning. `examples/dev.yaml` does not set it, so `make dev` on another
  system needs it set on purpose. Outside Linux, replacing the binary
  while the server runs stops it from starting children: renders and sends
  fail with `500` until a restart.
- **Orphaned documents.** A crash, or a client that disconnects while its
  documents are stored, can leave a stored object that no envelope uses. With `api.sweep_orphans: true` the worker deletes such objects once a
  day, when they are older than a day and their account is in this database.
  It is off by default. Keep it off while another copy of the database (a
  staging clone, for example) uses the same bucket or directory, and after
  you restore an older backup: the documents added since that backup would
  look orphaned and be deleted.
- **Webhooks (Connect).** The worker sends them, so a deployment needs a
  process of role `worker` or `all`. Receivers must have an `https` URL with a
  public address; `connect.allow_private_targets: true` lifts both rules, for
  development only. No redirect is followed and no proxy used. `connect` also
  sets the time per attempt (`timeout_secs`, 30), the largest message
  (`max_payload_bytes`, 25 MiB, at least 64 KiB), how many are sent at once (`workers`, 8, of which
  one receiver gets at most half, rounded up) and
  how long finished ones are kept (`retention_days`, 30). The metric
  `signxline_connect_deliveries_total` counts them by `result`, and the log has a
  line for each one that was given up or dropped. With several
  hosts keep their clocks in step: the leases of jobs depend on it, and a
  clock that runs ahead makes messages go out twice.
- **Conversion.** `convert.gotenberg_url` names a
  [Gotenberg](https://gotenberg.dev) server that turns other files into PDFs;
  without it only PDFs are accepted. **Run it on a network without a way out:**
  a document can link to addresses and Gotenberg would fetch them, your
  internal ones included. signxline cannot check this. With Docker, use a
  network made with `docker network create --internal -o
  com.docker.network.bridge.gateway_mode_ipv4=isolated`, joined by Gotenberg and
  signxline, and give only signxline a second network. Without the option, which
  needs Docker 28 or later, documents can still reach what the Docker host
  itself serves. `make test-convert` shows such a set-up. HTML that links to a
  picture or style sheet elsewhere can then not be converted; it must hold them
  as `data:` URIs. Set `convert.gotenberg_version` to its version, in any
  form, and change it when you upgrade Gotenberg: drafts are then converted
  again, not sent with pages the old version made. `convert` also sets the time per document (`timeout_secs`,
  30) and the largest PDF taken (`max_output_bytes`, 50 MiB). For more time per
  document raise Gotenberg's own `--api-timeout` (30 s) and
  `api.send_budget_secs` too: a send has that budget plus 20 s for each document
  to convert, 120 s at most before the completion allowance. A shutdown gives running requests 30 s; a send it
  cuts off has sent nothing.
- **Texts and calls.** Leave out `sms` to disable both. With a provider,
  accounts allow text delivery and phone checks by default. Admins can
  turn them off separately. In the console, set delivery and phone checks
  under People in a draft. Providers may charge for each text or call,
  including reminders, resends and repeated requests for a code. Set spending
  limits with the provider. An uncertain send is not retried.
  For Twilio, use for example

  ```yaml
  sms:
    driver: twilio
    account_sid: AC...
    auth_token_file: /run/secrets/twilio
    from: "+14155550100"
    calls: true
  ```

  For texts alone you can use `messaging_service` instead of `from`.
  For your own adapter use `driver: http`, `url` and `secret_file`. The
  adapter receives JSON with a bearer token and an idempotency key.
  Enable `calls` only if it can read codes aloud.

  If a text doesn't arrive, the sender gets a mail. Twilio reports it to
  `/signing/texts/…` on the host of `signing.url`, so that path must be
  reachable from the internet, like the signing pages. signxline checks
  Twilio's signature with `auth_token`, so use the account's own token. Your
  own adapter gets that address as `report` with each text. It can `POST`
  `{"status": "undelivered", "reason": "no_such_number", "code": "…"}` there,
  with the same bearer token. `reason` (or `opted_out`) and `code` are optional.
  For WhatsApp see [docs/whatsapp.md](docs/whatsapp.md).

  **Use `driver: log` only for tests.** It writes full messages, numbers,
  links and codes to `dir` (default `./data/sms`). Keep the directory
  private and delete the files yourself.
- **Mail.** The `email` section says how invitations and notices are sent.
  `driver: smtp` needs `from` and `host`, and usually `user` and `password`
  (`SIGNXLINE_EMAIL__PASSWORD`; put a password of digits alone in quotes).
  `tls` is `starttls` (the default, port 587) or `implicit` (port 465), and the
  server's certificate must be valid for `host` and trusted by the system. A
  server that doesn't offer TLS gets no mail. `tls: none` is for a server on
  a loopback IP address only. `driver: log` sends nothing and writes each mail to
  an `.eml` file in `dir` (`./data/mail`), a folder that nobody else may be able
  to open. It is the default in `dev` mode; in `prod` mode `serve` refuses to
  start until a driver is chosen. **A link in a mail is a key to its envelope.**
  Keep the files and mail archives private. Do not forward invitations.
- **Fonts.** What signers enter will be drawn with bundled fonts for Latin,
  Greek, Cyrillic and Hebrew. `completion.font_dir` names a folder with fonts
  for other scripts (`.ttf`, `.otf`, `.ttc` or `.otc`, not in folders below it),
  used in the order of their file names. `serve` doesn't start with a font file
  that is broken, has a wrong checksum for one of its tables (some fonts are
  shipped that way), has no outlines to draw, or is larger than 128 MiB, or with
  more than 512 MiB of them. Every process keeps all of these files in memory, so
  put only the fonts there that you need. Coloured and picture glyphs, such as
  emoji, aren't used. All processes of a deployment need the same folder. The
  image has Noto fonts for Chinese, Japanese, Korean, Arabic, Indic and more
  scripts in `/usr/share/fonts/signxline`: a configuration of your own must name
  that folder.
- **Test certificates.** `signxline dev certs --out <dir>` writes a
  throwaway CA and a certificate for `localhost` and `127.0.0.1` (or each
  `--name`), and prints how to make each SDK's runtime trust the CA. For
  testing only; it never replaces files without `--force`.
- **Rate limits.** `limits.login_per_minute` (default 10) limits sign-in
  per email address and per client address, and the TOTP step per user;
  `limits.token_per_minute` (default 60) limits the token address per
  integration key, per account and per client address;
  `limits.access_code_per_minute` (default 10) limits the access codes of
  signers per client address; `limits.login_page_per_minute` (default 60)
  limits the sign-in pages that store a pending request (`GET /oauth/auth`
  and `GET /console/login`, in one bucket) per client address. The buckets live in
  each process, so a deployment with several API processes allows that
  many times the limit (D-0128). The client address is the connection's
  peer: behind a reverse proxy every client shares the proxy's address,
  as no `X-Forwarded-For` setting exists yet.
- **Signing keys.** `signxline keys rotate token` makes a new
  access-token signing key and retires the old one, which still verifies
  tokens for 8 hours.
- **Seal keys.** By default each account has its own seal key. At
  first use signxline makes an authority of its own for this, and a
  certificate per account. It replaces both in good time: a certificate a
  year before its end, the authority when it has less than 5 years left.
  Readers may report an unknown signer. Verify the source before
  trusting the authority's certificate, which `signxline keys export-ca` prints. Set `seal.public_url`
  to the address this server has from outside, such as
  `https://sign.example.com`, **before the first envelope is completed**: the
  certificates name the revocation list
  (`<public_url>/seal/<authority>.crl`) and the authority's certificate
  (`<public_url>/seal/<authority>.cer`) there. Existing certificates
  keep their original addresses. Keep the address
  reachable for as long as files are checked. Without it, give
  `signxline keys export-crl` and `keys export-ca` to whoever checks a file.
- **Revoking a seal key.** `signxline keys rotate seal --account <id>`
  makes a new key, and files sealed with the old one stay good. If a key has
  leaked, add `--revoke`: the old key is on the revocation list at once and no
  longer used. Without more, each call revokes the key in use. To revoke a
  certain key, also one that was replaced before, use `--revoke --key <id>`,
  which is safe to repeat. `signxline keys list seal --account <id>` shows
  the IDs of all keys of an account, each with its certificate's serial
  number, dates and state (in use, replaced or revoked), and `keys rotate
  seal` prints the ID of the key that it replaced. With your own seal
  certificate the ID is required, and only signxline's own key is revoked: ask
  your certificate's issuer to revoke that one. Files sealed with a revoked
  key fail a check, as nothing shows that they are older than the revocation.
  For B-T with a timestamp before revocation, DSS can still accept the
  file while pyHanko in our checks rejects it.
- **If a seal key can't be revoked.** The authority signs the revocation list,
  so `--revoke` fails, and changes nothing, if the authority's private key can't
  be opened: its row in the database is damaged, or the master key is lost, in
  which case no command that needs the database works. **The leaked key then
  stays in use.** Stop the workers, so that nothing more is sealed with it.
  Restore the table `seal_authority`, or the whole database, from a backup, with
  the master key that belongs to it, and run the command again. If there is no
  such backup, no list can ever name the key. Then tell everybody who trusts the
  authority's certificate (`keys export-ca`) to stop trusting it, which ends the
  trust in all files sealed under it. To go on without waiting, set your own
  seal certificate, which replaces all of signxline's keys.
- **The clock and the revocation lists.** Keep server and worker clocks
  synchronised. Lists are valid for 30 days and
  renewed weekly by an hourly job of the workers. If the clock was ahead and
  has been corrected, signxline makes no new seal certificate or list that
  would be older than the last; revoking still works. The warning names both
  times, and the metric `signxline_crl_renewal_failed` is 1 until a run finds
  nothing wrong. Each process has its own value of it. For a few minutes'
  difference, wait. Otherwise check the clock and run `signxline keys
  reset-crl`. This preserves revocations and retires certificates that
  start in the future. If the authority changes, check and trust the new
  one separately. Old files may fail until their certificate starts.
- **Your own seal certificate.** `seal.certificate_file` and `seal.key_file`
  (PEM), or `seal.pkcs12_file` with `seal.pkcs12_password_file`, replace
  signxline's for all accounts: ECDSA P-256 or P-384, with the authorities
  between it and its root. `serve` doesn't start if they don't fit each other,
  aren't for signing or aren't valid. It logs the chain and the issuer at which
  that ends: if that issuer isn't a root, its certificate is missing in the
  file. A warning is logged from 60 days before
  the end; after it no envelope can be completed. Restart to read new files.
  The certificate's issuer answers for revocation.
- **Timestamps.** `seal.tsa_url` names an RFC 3161 timestamp authority and
  `seal.tsa_ca_file` the certificates (PEM) to trust for it. Each of
  them needs to be an authority's, or `serve` doesn't start. The timestamp
  authority gets a hash of the signature and nothing else. This is recommended: without a timestamp a
  seal can't be judged with confidence once its certificate has expired. While
  the authority doesn't answer, no envelope is completed.
- **Upgrading to permission profiles.** Allow a short outage. Back up the
  database and blobs. Stop all servers, schedulers and workers before
  running the new `signxline migrate` once. Start only the new binaries.
  Older processes cannot enforce closure or viewer restrictions. Existing
  memberships start active. Admins become DS Admin and senders DS Sender.
- **Upgrades in general.** Back up the database and the blobs. Run the new version's
  `signxline migrate` once, then replace the servers one after the other. Old
  servers go on working meanwhile, and may restart, unless the changelog says
  that all of them must be stopped. Then stop them before `migrate`, those with
  the role `worker` too. One that is too old for the new schema doesn't start. One that
  still runs gets no more jobs. Within seconds it takes no new connections, and
  ends with an error once open requests are done. Its jobs get 30 seconds. Stop it
  yourself all the same: until then it goes on by the old rules, and versions up to
  `0.1.0-rc.2` go on. If the changelog doesn't say otherwise, you can also go back to the
  version before without restoring the database. `0.1.0-rc.2` and earlier don't know this yet: they
  don't start on a newer schema.

## Checking a completed envelope

The seal covers the file made by this server for the account. It detects
changes after sealing. The people named in the file do not sign with this key.
A second PDF worker checks the first worker's output before the server signs.
Someone who controls both workers could get a false file sealed. The original
document hash would still be in the certificate and the audit trail.

Use `signxline envelope verify --id <id>` to check the audit chain and stored
files. Check the PDF signature separately with the trusted authority and
current revocation list. For B-T, also obtain the timestamp issuer's trust
chain and revocation information. Without a timestamp the seal is B-B.

For embedded signing the certificate uses the last view statement recorded
at or before that signer finished. Later read-only views do not count.
If the app created several views, we cannot tell which one the signer used.
The wording awaits maintainer review. No PDF reader has been tried by hand
for this milestone.

The validator table needs Rust, Node and Docker or Podman.

```sh
make signing-ui
(cd apps/signing-ui && node_modules/.bin/playwright install --with-deps chromium)
make test-validators
```

The test starts a local timestamp authority and signs through the browser.
pyHanko and DSS check the downloads offline. Only the certificate must pass
veraPDF's PDF/A-2b check. The log records the other results.

## Documentation

- [CLEAN_ROOM.md](CLEAN_ROOM.md): the clean-room policy every contribution
  follows.
- [CONTRIBUTING.md](CONTRIBUTING.md): how to propose and build changes.
- [AGENTS.md](AGENTS.md): rules for AI coding agents working here.
- [docs/paths/](docs/paths/README.md): the roadmap items contributors can
  claim.
- [docs/superpowers/specs/](docs/superpowers/specs/): the roadmap and
  designs.
- [docs/superpowers/plans/](docs/superpowers/plans/): implementation plans.
- [docs/compat/decisions.md](docs/compat/decisions.md): how undocumented
  behaviour is resolved.
- [docs/compat/matrix.md](docs/compat/matrix.md): what is implemented.
- [docs/sign-in.md](docs/sign-in.md): signing in with your organisation's
  login provider.
- [apps/desktop/README.md](apps/desktop/README.md): building and changing the
  desktop app.
- [CHANGELOG.md](CHANGELOG.md): what changed in each release.
- [docs/server-release.md](docs/server-release.md): how the maintainer
  releases the server.
- [docs/desktop-release.md](docs/desktop-release.md): how the maintainer
  releases the desktop app.

## Security

Until the 1.0 release, report vulnerabilities in a public issue, like any
other bug. From 1.0, report them privately, never in a public issue. See
[SECURITY.md](SECURITY.md).

## Licence

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
