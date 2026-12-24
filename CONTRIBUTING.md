# Contributing to signxline

Thanks for your interest in signxline. This guide covers how to propose
changes and what every contribution must agree to.

## Before you start

1. **Read [`CLEAN_ROOM.md`](CLEAN_ROOM.md).** signxline is a clean-room,
   DocuSign-compatible implementation. Every contribution must follow that
   policy, and the pull request template asks you to confirm it.
2. **Agree on the work first.** Open an issue, or ask the maintainer, before
   starting anything substantial, so effort isn't spent on changes that
   can't be merged. Reviews may take a while. Roadmap items are claimed on
   their GitHub issue before work starts: comment `claiming`, and the
   maintainer confirms it. Every item, what it needs and who has it are
   listed in [`docs/paths/README.md`](docs/paths/README.md).

## Prerequisites

- **Rust**, installed with [rustup](https://rustup.rs). The version is
  pinned in `rust-toolchain.toml`, and rustup installs it on first use.
- **cargo-deny**, for the licence and advisory checks:
  `cargo install --locked cargo-deny`.
- **Docker** (or Podman), for the PostgreSQL and S3 tests (`make test-pg`, `make test-s3`), and Docker 28
  or later for `make test-convert`.
- **make**.

Only the desktop app in `apps/desktop` needs more: Node 22.12 or later, on
Linux the development packages of GTK and WebKitGTK, and `cargo-about` to make
packages. [`apps/desktop/README.md`](apps/desktop/README.md) has the list for
each platform. The server and its checks need none of it.

## Commands

| Command | What it does |
|---------|--------------|
| `make dev` | Runs the server with `examples/dev.yaml` |
| `make test` | Runs all tests; those that need PostgreSQL, S3 or Gotenberg are skipped, and it says so |
| `make test-pg` | Runs all tests against a throwaway `postgres:15` container |
| `make test-s3` | Runs the blob tests against a throwaway SeaweedFS S3 container |
| `make test-convert` | Runs the conversion tests against throwaway Gotenberg containers |
| `make test-corpus` | Fetches the PDF corpus of `signxline-pdf` at pinned commits and runs it |
| `make fuzz` | Fuzzes `signxline-pdf`, one minute per target; needs a nightly toolchain and cargo-fuzz (see the `Makefile`) |
| `make lint` | `cargo fmt --check` and `cargo clippy` with warnings as errors |
| `make deny` | `cargo deny check` (licences, advisories, sources) |
| `make desktop-dev` | Runs the desktop app, with live reload of its page |
| `make desktop-lint` | Formatting, clippy and the type check of the desktop app |
| `make desktop-test` | Runs the tests of the desktop app |
| `make desktop-deny` | Checks the licences of its Rust and npm packages, and the advisories and sources of the Rust ones |
| `make desktop-page` | Builds its page, which `cargo` needs in `apps/desktop/src-tauri` |
| `make desktop-notices` | Collects the licence texts that come with a package |
| `make desktop-package` | Makes the packages for this platform, unsigned |
| `make desktop-start-test` | Starts the built app and checks that its page works |
| `make desktop-update-test` | Builds two versions and tries an update; read [what it does on Windows](apps/desktop/README.md#the-update-test) first |

The commands without `desktop-` never build the desktop app. When you change
something in `apps/desktop`, also run `make desktop-lint`, `make desktop-test`
and `make desktop-deny`.

Test suites that run for more than a few minutes follow the etiquette in
[`AGENTS.md`](AGENTS.md).

## How work is planned and built

signxline is built with AI coding agents, following a roadmap Claude
created:
[`docs/superpowers/specs/2026-11-06-signxline-roadmap-design.md`](docs/superpowers/specs/2026-11-06-signxline-roadmap-design.md).
Section 7 of the roadmap splits the project into sub-projects, which are
broken down further into numbered plans. Specs and plans that already exist
are under `docs/superpowers/specs/` and `docs/superpowers/plans/`.

Several people work on the roadmap at once, so each plan is an item you
claim. [`docs/paths/README.md`](docs/paths/README.md) lists the items, which
are free, and the claim rules. Claim a free item rather than starting
something new; its brief says where the spec and plan go.

### 1. Set up Claude Code with the Superpowers plugin

Install [Claude Code](https://claude.com/claude-code), then install the
Superpowers plugin, which provides the brainstorming and planning skills:

```
/plugin install superpowers@claude-plugins-official
```

### 2. Write a spec and an implementation plan for each roadmap item

For each item, in roadmap order:

1. **Spec:** run the brainstorming skill (`superpowers:brainstorming`) to
   produce a design spec in `docs/superpowers/specs/`.
2. **Implementation plan:** turn the reviewed spec into a step-by-step plan
   in `docs/superpowers/plans/` using the writing-plans skill
   (`superpowers:writing-plans`).

Follow the existing naming pattern (`YYYY-MM-DD-signxline-<topic>.md`).

### 3. Use a strong model for specs and plans

Write and review every spec and every implementation plan with a strong
model at **medium effort or higher**. Strong models are Claude Opus 5.5 or
later, Claude Fable 5.2 or later, Astra, or newer models. Address the review
findings and commit the result before continuing.

### 4. Implement the reviewed plan

Implement the reviewed plan with Sol or Opus, for example using
`superpowers:subagent-driven-development` or `superpowers:executing-plans`.

### 5. Review the implementation

A strong model should review the code, but this is recommended rather than
required. Either option is fine:

- **Review it now** with a strong model, ideally a different one from the
  model that wrote the code. A second model brings a different perspective.
- **Finish the implementation and open the pull request.** A strong model
  can review it later, before it is merged.

## Workflow

Contributors work from a fork. Nobody pushes directly to this repository.

1. Fork the repository and create a branch from `main`.
2. Claim the item or bug (see [`docs/paths/README.md`](docs/paths/README.md#claiming)),
   then make your change. Keep each pull request focused on one thing.
   A roadmap item lands as **one pull request**: don't split a plan into
   stacked or partial pull requests, and don't plan for that in a spec or
   plan. Split the work into commits for review instead. Only the
   maintainer can ask for a split.
3. Run `make lint`, `make deny` and `make test` (and `make test-pg` and
   `make test-s3` when you touch storage), plus the relevant spike tests (see
   `spikes/README.md`), and note the commands and results in the pull
   request.
4. Sign off every commit (see below).
5. Open a pull request against `main` and complete the template, including
   the clean-room checklist. Write `Closes #<issue>` in it, so merging
   closes the item's issue.

### Migration numbers

Database migrations live in `crates/signxline-store/migrations/sqlite/` and
`crates/signxline-store/migrations/postgres/`, named `NNNN_<name>.sql`. The
store applies only migrations numbered above the highest one a database has
recorded, so a lower number merged later would be skipped.

A new migration takes its number when your branch merges: the next one after
the latest on `main`, the same number in both folders. Don't reserve a
number while you work. If `main` gains a migration first, rename yours
before merging. Never edit or delete a migration once it has merged:
databases in use have already run it, so put the change in a new one. A
change of line endings alone (CRLF to LF, or back) counts as an edit too,
although the store's checksum reads CRLF as LF: the check compares the
file's bytes. Name
a migration in lower case letters, digits and underscores; the numbers in each folder
run from `0001` without gaps or repeats. The `migrations` check catches a
stale number, an edited or deleted merged migration, a bad name, a repeat,
a gap and a number in only one folder on the pull request. It checks your
branch as it is, so bring it up to date with `main` before you renumber. To
run it yourself, with `upstream` pointing at this repository:

```bash
git fetch upstream
scripts/check-migrations.sh upstream/main HEAD
```

## Licence and sign-off (DCO)

signxline is licensed under the [Apache License 2.0](LICENSE). Under section 5
of that licence, any contribution you submit is licensed under the same
terms.

Every commit must also carry a `Signed-off-by` line certifying the
[Developer Certificate of Origin 1.1](https://developercertificate.org/):
that you wrote the change, or otherwise have the right to submit it under
the project's licence. Add it with `-s`:

```bash
git commit -s -m "your message"
```

which appends:

```
Signed-off-by: Your Name <you@example.com>
```

Use your real name and an email address you control. Pull requests with
unsigned commits will not be merged. To sign off commits you've already made,
run `git rebase --signoff main`.

## Dependencies

Everything signxline includes must be free for personal and commercial use,
without limitations: no fees, no paid commercial licence, no limits on who
may use it. New dependencies must use a licence listed under "Third-party
licences" in `CLEAN_ROOM.md`, which also explains how to ask for another
one. Strong copyleft code never links into signxline binaries.
