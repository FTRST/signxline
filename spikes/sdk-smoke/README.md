# SDK smoke kit (Plan 1.2, Task 17; Plan 1.3, Task 14)

A hand-run check that DocuSign's official SDKs, used as test clients, can
get a token from signxline, read `/oauth/userinfo` with it and work with an
envelope, and that a plain HTTP client can complete signxline's authorization
code flow. It is the "SDK smoke" item of the Plan 1.2 spec (§11) and of the
Plan 1.3 spec (§10).

## What it checks, and why

- **JWT grant and userinfo, per SDK.** For Node (`docusign-esign` 8.5.0),
  Python (`docusign-esign` 5.4.0), Java (`docusign-esign-java` 6.4.0) and
  C# (`DocuSign.eSign.dll` 8.5.0), a small client program of our own asks
  the SDK for a JWT user token (scopes `signature impersonation`, user A,
  the integration key as client ID, this run's RSA private key) and then
  calls the SDK's userinfo method with that token. It passes when userinfo
  names user A (`sub`) and lists the seeded account. These are the same
  SDK versions Spike D used (`docs/superpowers/spikes/2026-11-06-spike-d-sdk-hosts.md`).
  DocuSign's example suites are not run.
- **Envelope calls, per SDK (Plan 1.3).** With that token each client creates
  a draft with a one-page PDF made in the program, one signer and one custom
  field, sends it, gets it, lists the status changes of the last hour, lists
  the envelope's recipients, documents and custom fields, moves it to the
  recycle bin and moves it back to `sentitems`. It checks each answer: the
  statuses, the signer, the document and the field it sent, that the list
  leaves the envelope out while it is in the bin and `folder_ids=recyclebin`
  shows it, and that it comes back `voided`, as D-0004 decides for an envelope
  in process. Nothing is mailed. For Node, Python and Java this is part of the
  one `PASS`.
- **C# and D-0007.** Spike D recorded that the C# SDK 8.5.0 labels its
  RS256 signature with the `alg` value
  `http://www.w3.org/2001/04/xmldsig-more#rsa-sha256`. Under D-0007 as
  ruled on 2026-12-16, signxline accepts `RS256` only, so the expected
  answer to the C# grant is `invalid_grant`. The kit checks for exactly
  that answer and reports `EXPECTED-REFUSAL`. That result is **never a
  pass** of the C# SDK, and it is not a failure to be fixed in the code. A
  successful C# grant is reported as `UNEXPECTED-PASS` and fails the run.
  So the C# SDK cannot get a token itself. For its envelope calls `run.sh`
  first runs the plain-HTTP code flow for user A
  (`run-codeflow.sh handoff`), and the client sets that access token as the
  bearer header. Their result is a line of its own, `SMOKE csharp-envelopes`.
- **Consent (D-0008).** The JWT grant needs the user's consent to cover
  `impersonation`. The seed records both users' consent to
  `signature impersonation` for the integration key.
- **Authorization code flow.** `codeflow/codeflow.py` (Python standard
  library only) runs the browser flow with PKCE S256 for user A (password
  only) and for user B (password, then an RFC 6238 TOTP code computed from
  B's per-run secret): `/oauth/auth`, the login form, the TOTP form, the
  consent form if shown, the code taken from the redirect's `Location`
  (never followed) with its `state` checked, the code exchange with the
  client authenticated by HTTP Basic, a refresh, and userinfo with the new
  access token.
- **Host names and TLS (D-0001).** The SDKs talk to
  `account-d.docusign.com` and `demo.docusign.net`. Those names, and a CA
  that vouches for them, exist only inside the kit's containers: the
  signxline container answers for both names through network aliases on
  an internal network, and its certificate comes from
  `signxline dev certs --name account-d.docusign.com --name demo.docusign.net`,
  run inside that container on every run. signxline is configured with
  `hosts.oauth: [account-d.docusign.com]` and `hosts.rest: [demo.docusign.net]`,
  so the assertions' `aud` is the OAuth host.

## Isolation

The kit's network, `signxline-smoke-net`, is created per run with
`docker network create --internal`: nothing on it has a route off it.
Before any SDK call, every runner checks that both names resolve to a
private address on that network (the same address), and that
`https://example.com` cannot be reached; if either check fails it stops.
No request can reach a DocuSign host. Nothing touches the host's
`/etc/hosts` or trust store: each runner trusts the per-run CA only inside
its own throwaway container, the way Spike D found works for that runtime:

| Runner | How it trusts the per-run CA |
|---|---|
| Node | `NODE_EXTRA_CA_CERTS` |
| Python | the CA appended to certifi's bundle (the SDK reads certifi) |
| Java | a PKCS12 truststore passed with `-Djavax.net.ssl.trustStore` |
| C# | the container's system store (`update-ca-certificates`) |
| code flow | `ssl.create_default_context(cafile=...)`: that CA only |

## Secrets and certificates

Everything secret is made per run inside the containers, into the Docker
volume `signxline-smoke-state` (the C# runner's access token into
`signxline-smoke-handoff`), and removed with it (`docker volume rm`) at
the end of every run, also a failed one: the master key, the configuration, the
SQLite database, the CA with its key and the server certificate, the JWT
RSA key pair, both users' passwords, user B's TOTP secret and the client
secret. The JWT private key is made by a one-shot `setup` container with no
network (`openssl genrsa` in the python image, PKCS#1 as Spike D used); signxline
gets only its public half (`integration-key rsa add`). Nothing generated is
written into the repository. The clients and the set-up print no key,
password, TOTP code, secret, code or token; the kit does not check its logs
for them itself, so after a run check by hand, for example
`grep -l -E 'eyJ[A-Za-z0-9_-]{10,}|BEGIN RSA PRIVATE|BEGIN PRIVATE|otpauth://|client_secret=' "$SMOKE_LOGS"/*.log`
(no output expected). Each runner mounts the whole state volume read-only;
it is a throwaway test client on the internal network. Only the container
that gets the C# runner's token can write the handoff volume; the C# runner
mounts it read-only and the others do not mount it.

## Prerequisites

- The plain Docker CLI (`docker build`, `run`, `exec`, `logs`, `network`,
  `volume`); Compose is not needed. Set `DOCKER` to use another command
  with the same interface.
- The signxline debug binary, built on the host first:
  `cargo build -p signxline`. It is mounted read-only into the server
  container (`maven:3-eclipse-temurin-17`, Ubuntu-based; its glibc must be at
  least the one the binary needs, 2.38 for the build tested; `server.log`
  prints it, 2.43 on 2026-12-16). Set
  `SIGNXLINE_BIN` if the binary is elsewhere.
- The internet, for building the runner images and pulling the base images
  only (npm, PyPI, Maven Central, NuGet, the two registries). `run.sh` pulls
  every image before the run starts; the runs themselves are offline.
- The plain Docker CLI; Compose is not needed. Plan 1.2's Task 17 asked for
  a compose file reusing Spike D's images; the machine it was built on has
  no Compose, so the kit uses `docker network create --internal`,
  `docker volume create` and `docker run` instead, with its own small
  Dockerfiles that install only the SDK. Tested with Docker 29.1. Older
  Docker versions may forward DNS queries from an internal network to the
  host's resolvers; the isolation check still requires that no host and no
  literal address (1.1.1.1) off the network is reachable.

Images used: `docker.io/library/node:22`, `docker.io/library/python:3.12`,
`docker.io/library/maven:3-eclipse-temurin-17`,
`mcr.microsoft.com/dotnet/sdk:8.0`.

## How to run

```bash
cargo build -p signxline
bash spikes/sdk-smoke/run.sh                 # all: node python java csharp codeflow
bash spikes/sdk-smoke/run.sh node codeflow   # some only (never a full result)
```

`run.sh` builds the runner images (`docker build -t signxline-smoke-<lang>`),
removes anything an earlier run left, creates the network and the volumes,
runs `setup`, starts signxline (container `signxline-smoke-server`, with
the network aliases), runs each runner in turn in a `--rm` container (before
`csharp`, the code flow that gets its token), saves
the logs to `${SMOKE_LOGS:-${TMPDIR:-/tmp}/signxline-sdk-smoke}`
(`build.log`, `setup.log`, `server.log` from `docker logs`, `cleanup.log`,
`csharp-token.log`, one log per runner), removes the containers, the network
and the volumes
(also when the run fails), and prints the `SMOKE` lines. Exit status: `0` only for a full
run in which node, python, java and both code flows pass, csharp is
`EXPECTED-REFUSAL invalid_grant` and csharp-envelopes is `PASS`; `1` when a
runner did not meet that; `2` when the kit could not run; `3` when only some
runners were named and all of them met it.

The kit is run by hand, one run at a time (the names are fixed, so a second
run at the same time would remove the first one's containers). CI runs it
only if the maintainer asks for that. The images (`signxline-smoke-*`, the
base images) and the build cache stay on the host; remove them with
`docker image rm` when no longer needed.

The C# line counts as `EXPECTED-REFUSAL` on any `invalid_grant` answer to
the JWT grant; the server does not log why it refused. That the cause is
D-0007's `alg` rule rests on node, python and java passing in the same run
with the same key, user and consent.

## Files

- `run.sh`: the host wrapper; it creates and removes the network, the
  volumes and every container with the plain Docker CLI.
- `setup-keys.sh`: the JWT key pair; `server.sh`: signxline's per-run
  set-up, then `serve --role api` on `0.0.0.0:443` with TLS.
- `common.sh`: the start of every runner (wait, isolation, TLS pre-check);
  `run-<name>.sh`: one per runner.
- `Dockerfile.<lang>`: the runner images; each installs only its SDK at
  build time. `node/`, `python/`, `java/`, `csharp/`: our client programs;
  `codeflow/`: the code-flow client.

## Clean room

The SDKs are MIT-licensed and run here as test clients only, as
`CLEAN_ROOM.md` permits. The client programs, scripts and this text are
our own; no DocuSign code or text is copied into the kit. No DocuSign
account or service is contacted.

## Results

Filled in after each run by hand.

Plan 1.3 (Task 14), the envelope calls: signxline at commit fdde31a (debug
build), `bash spikes/sdk-smoke/run.sh`, exit 0, 2026-12-21 (UTC). The same run
repeated the token and userinfo results of the Plan 1.2 table below.

| SDK | Version | Envelope calls |
|---|---|---|
| Node `docusign-esign` | 8.5.0 | PASS, all nine steps |
| Python `docusign-esign` | 5.4.0 | PASS, all nine steps |
| Java `docusign-esign-java` | 6.4.0 | PASS, all nine steps |
| C# `DocuSign.eSign.dll` | 8.5.0 | PASS, all nine steps, with the code flow's token; its own JWT grant stays `EXPECTED-REFUSAL` |

The nine steps: create a draft, send, get, list status changes, list
recipients, list documents, list custom fields, move to the recycle bin, move
back.

Plan 1.2 (Task 17, Step 2): signxline at commit b07e80c (debug build), `bash spikes/sdk-smoke/run.sh`, exit 0.

| SDK / client | Version | Result | Date |
|---|---|---|---|
| Node `docusign-esign` | 8.5.0 | PASS: JWT grant, then `getUserInfo` names user A and the account | 2026-12-16 |
| Python `docusign-esign` | 5.4.0 | PASS: JWT grant, then `get_user_info` names user A and the account | 2026-12-16 |
| Java `docusign-esign-java` | 6.4.0 | PASS: JWT grant, then `getUserInfo` names user A and the account (after declaring the SDK's runtime dependencies in `java/pom.xml`) | 2026-12-16 |
| C# `DocuSign.eSign.dll` | 8.5.0 | EXPECTED-REFUSAL: the JWT grant gets HTTP 400 `invalid_grant`, as D-0007 decides (RS256 only). Not a pass of this SDK. | 2026-12-16 |
| Code flow, password only | Python standard library | PASS: PKCE S256 code, token, refresh, userinfo | 2026-12-16 |
| Code flow, with TOTP | Python standard library | PASS: the same with the TOTP step | 2026-12-16 |
