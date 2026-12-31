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
  or later for `make test-convert` and the `conformance` commands.
- **make**.

The `conformance` commands also need Node 22.12 or later, and Linux;
Podman must run without root for them. Otherwise only the desktop app in
`apps/desktop` needs more: Node 22.12 or later, on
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
| `scripts/test-image.sh` | Builds the Docker image and tests it, `examples/compose.yaml` and the README's commands; needs Python 3, `curl` and `openssl`. |
| `scripts/check-release.sh` | Checks that `CHANGELOG.md`, `Cargo.toml` and the lock files name the same version, and says what a push to `release` would publish ([how releases are made](docs/server-release.md)) |
| `make conformance-prepare` | Fetches DocuSign's example programs at pinned commits, and builds the server's image. Repeat it after each change of the server: an older image is refused. Add `LANG=node` for one language |
| `make conformance` | Starts the server from that image without a way out to the internet, and runs those programs against it unchanged. Takes `LANG` and `SCENARIO`. The report and its logs go to `tests/conformance/.cache/report`. Scenarios that need an unfinished plan are not run, and the others use envelopes that the harness makes, so until then a run without a failure ends with status 3 |
| `make conformance-test` | Tests that harness itself, after `make conformance-prepare`, or after that command with `LANG=node`, with `LANG=python`, with `LANG=java` and with `LANG=csharp` |
| `make test-corpus` | Fetches the PDF corpus of `signxline-pdf` at pinned commits and runs it; `make test-corpus-pdf` and `make test-corpus-complete` run one part |
| `make test-validators` | Seals test files and judges them with pyHanko, EU DSS and veraPDF in containers |
| `make fuzz` | Fuzzes `signxline-pdf` and the JSON bodies of `signxline-api`, one minute per target; needs a nightly toolchain and cargo-fuzz (see the `Makefile`) |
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

### Where the full suites run

The full suites take a lot of memory and processor time, so they run on
GitHub Actions. While you work, run the tests of what you change, for example
`cargo test -p signxline-core`. Pushing a branch named `plan-*` runs all of
the CI workflow on it, in your fork too, once Actions are enabled there.
Other branches get the same checks with their pull request.

Each job should take less than 15 minutes. When one comes close, split it
into jobs that run side by side, or find out what makes it slow, before you
add to it. A new kind of suite gets a job of its own. This is a rule for
planning: the `timeout-minutes` of a job is higher, and only ends one that
hangs.

The Rust tests are divided into tracks, one job for each and per database.
`scripts/test-track.mjs` has the list. `node scripts/test-track.mjs --list`
shows what each runs, and `node scripts/test-track.mjs api` runs one. A new
crate or test file gets into a track by itself; move it when that track comes
close to 15 minutes. The signing page's browser tests run in two halves per
browser, and the PDF corpus in two parts.

### Tests that depend on speed

How long something takes depends on the processor, the memory and what else
the machine is doing. So a test must never fail because something was slow:

- **No required check has a time limit as its result.** That goes for
  `make test` and the other suites, and for CI.
- **Test a bound by what doesn't vary:** the bytes read, the rows, the number
  of steps, the size of a file, or that input over a limit is refused.
- **Measuring speed is optional.** Such a test is marked
  `#[ignore = "speed: run by hand"]`, or has a command of its own that no
  other command runs. It prints its figures and doesn't judge them. Locally
  it helps to compare two versions while you make something faster.
- **Real performance tests run on hardware like that of production,** with
  nothing else running. Give the hardware with every figure you publish.

Timeouts are something else. A test may check that a time limit of the server
takes effect, that it isn't cut short, or that nothing hangs. Its own limit
is then only there to end a test that hangs, so make it generous.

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
3. Run `make lint`, `make deny` and the tests of what you changed, plus the
   relevant spike tests (see `spikes/README.md`), and note the commands and
   results in the pull request. The full suites run on GitHub, see
   [Where the full suites run](#where-the-full-suites-run).
4. Sign off every commit (see below).
5. Open a pull request against `main` and complete the template, including
   the clean-room checklist. Write `Closes #<issue>` in it, so merging
   closes the item's issue.

### The changelog

If your change matters to people who run the server or write programs for it, add
a line under "Unreleased" in [`CHANGELOG.md`](CHANGELOG.md), in plain words. The
maintainer makes [releases](docs/server-release.md) from the branch `release`.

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

### Migrations and running servers

An upgrade runs the new version's `signxline migrate` and then replaces the
servers one by one. Until the last one is replaced, old servers work on the new
schema, and they may also restart. So each new migration says in its first line
how old a server may be:

```sql
-- oldest-server: 0012
```

This means: a server whose latest migration is 0012 or a later one still works
after this migration has run. Write the same in both folders. Servers read the
strictest of these numbers from the database. One that is too old doesn't
start. `-- oldest-server: this` says that no older server works. The `migrations`
check asks for the line.

That is no lock. A server that runs already gets no more jobs from the database,
asks every five seconds, and shuts down when it is too old, as after SIGTERM: open
requests end, and running jobs get 30 seconds. Until then it goes on by the old rules.
Versions up to `0.1.0-rc.2` don't ask. So everything must be stopped before a migration that some running server
doesn't cope with.

**What old servers usually cope with:** new tables, new indexes that aren't unique,
and new columns that may be `NULL` or have a default. Look at the queries of the
old version all the same: an `INSERT` without column names or a new trigger or
foreign key can break them.

**What they don't cope with:**

- a table or column that is dropped, renamed or has another type
- a new `NOT NULL`, `UNIQUE` or `CHECK` on what they write, also as a unique index
- a new kind of value where they read one, such as another `status`, or a new
  format in a column, a job's payload or a blob

Do these in two releases. The first one adds the new form and stops using the
old one, or learns to read the new values without writing them. The second one
does the rest and names the last migration of the first release. If the first one
has no migration of its own, give it one that only says what it is for: servers
are told apart by their latest migration.

Old workers leave jobs of a kind that they don't know. That is fine while newer
ones run beside them. After going back to the old version these jobs wait until
the next upgrade, so say in the changelog what stops then.

From 1.0 on, `this` is only for a new major version, and a release must work next
to the minor version before it. Until then it is allowed, but the changelog has
to say that all servers must be stopped for the upgrade.

A migration holds its locks until it ends: on PostgreSQL `CREATE INDEX` stops
writes to its table, on SQLite every migration stops all writes, and a server
gives up after five seconds. If a table can be large, say so in the changelog.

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
