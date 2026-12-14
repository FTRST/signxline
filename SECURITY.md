# Security policy

signxline signs documents, holds the keys that seal them and keeps their
audit trail, so we take vulnerability reports seriously and are grateful for
them.

## Supported versions

signxline has not published a release yet. Security fixes land on `main`.
Once the first preview is released, fixes will be released for the latest
preview release; older prereleases will not be patched separately.

| Version | Supported |
|---|---|
| `main` (until the first release) | Yes |
| Latest preview release, once published | Yes |
| Earlier prereleases and old commits | No |

## Reporting a vulnerability

**Please do not open a public issue, discussion or pull request for a
security problem.**

Report it privately through GitHub's private vulnerability reporting:
open <https://github.com/occupysaas/signxline/security/advisories/new>
(the **Security** tab of the repository, then **Report a vulnerability**).

If you cannot use GitHub, email **security@occupysaas.com** instead.

Please include:

- the signxline commit and relevant configuration (with secrets removed);
- the steps to reproduce, and what an attacker gains;
- whether you believe it is being exploited.

Never include real signers' documents or personal data, live access tokens,
private keys or the master key. If a PDF triggers the problem, make a
minimal file that contains nothing private.

If you would like to send a fix, attach it to the private advisory (GitHub
offers a temporary private fork there) rather than opening a public pull
request.

## What to expect

- We aim to acknowledge your report within 3 working days.
- We aim to send an initial assessment (confirmed or not, and a severity)
  within 10 working days.
- We aim to fix critical and high-severity issues within 30 days of
  confirmation, and keep you informed until then.
- We publish a GitHub security advisory with the fix and credit you, unless
  you prefer otherwise. Please keep the issue confidential until the advisory
  is published.

This is a volunteer-maintained project before its first release, so these
are targets, not contractual guarantees.

## Scope

In scope:

- the signxline server (`apps/signxline`, `crates/...`): the eSignature REST
  API, OAuth login and token issuance, account and user isolation,
  envelopes, documents and recipients, signing pages and their links,
  access codes, Connect webhooks, and secret and key storage;
- signatures and seals: forging, altering or stripping a signature, a seal
  or the audit trail without it being detected;
- handling of uploaded files, including the PDF engine (`signxline-pdf`)
  and document conversion;
- database migrations and the roles they create;
- the desktop app and its update signatures, once they are on `main`;
- release artefacts and their build pipeline, once releases exist.

Out of scope:

- vulnerabilities in third-party dependencies that signxline does not
  expose (report them upstream; tell us if signxline is affected);
- issues that need a malicious operator or someone who already holds the
  master key, the seal key or database superuser access;
- the spikes and test tooling under `spikes/`, `scripts/` and `examples/`,
  unless they ship in a release;
- features the README, roadmap or [compatibility matrix](docs/compat/matrix.md)
  lists as not yet supported;
- denial of service by sheer traffic volume. Single requests that cost far
  more to process than to send, such as a small file that takes a long time
  or a lot of memory to open, are in scope.

Behaviour that differs from DocuSign's documentation but is not a security
problem is a normal bug: please open a public issue.

Never test against DocuSign's services to find or confirm a problem in
signxline; see [CLEAN_ROOM.md](CLEAN_ROOM.md).
