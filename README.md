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

## Status

Early development. Sub-project 1 (the core API server) is being built plan
by plan:

- Plan 1.0 (spikes) is complete; see `spikes/` and the
  [implementation record](docs/superpowers/2026-11-06-plan-1.0-implementation-record.md).
- Plan 1.1 (foundation) is complete; see the
  [implementation record](docs/superpowers/2026-12-14-plan-1.1-implementation-record.md).
  The `signxline` binary loads its configuration, refuses to start on a
  database it doesn't match, migrates SQLite or PostgreSQL, stores encrypted
  blobs on disk or S3, runs a durable job queue, and serves `/healthz`,
  `/readyz` and metrics. It has no DocuSign API yet.
- Plan 1.4a (the PDF engine library) is in progress, in
  [`crates/signxline-pdf`](crates/signxline-pdf/README.md). Nothing uses it
  yet.

The desktop app (sub-project 4) has begun too, in
[`apps/desktop`](apps/desktop/README.md). It starts on Linux, macOS and
Windows, shows what it is, and has the code for updates and packages. It
can't open or sign documents yet, and there is no release of it.

Who is working on what, and what is free to pick up, is in
[docs/paths/README.md](docs/paths/README.md).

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
- [apps/desktop/README.md](apps/desktop/README.md): building and changing the
  desktop app.
- [docs/desktop-release.md](docs/desktop-release.md): how the maintainer
  releases the desktop app.

## Security

Until the 1.0 release, report vulnerabilities in a public issue, like any
other bug. From 1.0, report them privately, never in a public issue. See
[SECURITY.md](SECURITY.md).

## Licence

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
