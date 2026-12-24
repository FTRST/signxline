# signxline — Plan 1.8 Design: Conformance and Release

- **Status:** Draft, for the maintainer's review
- **Date:** 2026-12-23
- **Item:** [Plan 1.8](../../paths/plan-1.8-conformance-release.md), issue
  [#10](https://github.com/occupysaas/signxline/issues/10)
- **Parent:** [sub-project 1 design](2026-11-06-signxline-sp1-core-api-design.md)
  ("SP1 design"), §1.1 and §15.2; [roadmap](2026-11-06-signxline-roadmap-design.md)
  §7.1 and §9.1
- **Needs:** Plans 1.4b, 1.5, 1.6 and 1.7, none merged. The harness can be
  built now against what `main` has (§8); the item can't be finished before
  all four are in.

## 1. Purpose

Prove signxline's main promise: software written for DocuSign works with it by
changing only the configuration. Then make a server that people can install.

### 1.1 Done when

1. The 13 scenarios of SP1 design §1.1 pass in Node, Python, Java and C#, with
   DocuSign's example code unchanged: 52 results.
2. For scenarios 1, 2, 10 and 11 a browser signs on a 390×844 viewport, and the
   sealed `combined` PDF gets a full pass in pyHanko and EU DSS, as B-T and as
   B-B: 4 scenarios × 4 languages × 2 levels = 32 sealed files.
3. All of this runs against the Docker image that is released.
4. The matrix and every entry in `decisions.md` are up to date and reviewed.
5. Someone with only Docker can start a server by following the README.
6. The other bars of SP1 design §1.1 hold for the released commit (§7.3).

### 1.2 Out of scope

- PHP and Ruby (2.6); scenarios beyond the 13
- Changing example source
- Publishing. The workflow is built and tested, but nothing goes to a registry
  before the maintainer's trademark search (roadmap §9.1).
- The desktop app's releases (4.1)
- Contact with any DocuSign service. Containers that run examples have no way
  out of their network.

### 1.3 What would make this a failure

- A result says "pass" though the scenario wasn't really run.
- An example was adapted, and nobody notices.
- The server gets a special case that only the examples use.

## 2. Approaches

| Approach | Trade-off |
|---|---|
| **A. Docker Compose, with a small Node program that runs the scenarios and collects results (chosen)** | The signing browser needs Node anyway, and the repository already has `.mjs` scripts. |
| B. A Rust program | One language with the server, but it would still start Node for the browser. |
| C. Shell scripts, as in the spike | Least to write, but results, retries and reports in shell get fragile at 52 cells. |

For scenarios without a suite of DocuSign's own, a driver calls the example's
function directly. The alternative, clicking through each example's web app,
would also test their sign-in and pages, but needs four web servers and breaks
with each change of their layout.

## 3. The harness

`tests/conformance/`:

| Part | Holds |
|---|---|
| `pins.toml` | commit and SDK version of each example repository, image digests |
| `compose.yaml` | server, Gotenberg, test timestamp authority, one runner per language, browser, validators |
| `run.mjs` | the scenarios, their order, the results |
| `node/`, `python/`, `java/`, `csharp/` | image and driver of each language |
| `signer/` | the browser that signs, with Playwright |
| `validate/` | pyHanko and EU DSS |

### 3.1 Two phases

1. **Prepare** (with network, without secrets): fetch the pinned commits,
   install dependencies from lock files, build images.
2. **Run** (without): every container is only on networks that Docker marks
   `internal`, IPv6 included. `account-d.docusign.com` and
   `demo.docusign.net` lead to the signxline container.

Before a run the harness reads the networks of each container back from Docker
and stops if one has another. It also puts a small server of its own on a
normal network, checks from outside that it answers, and from every runner that
it can't be reached. An address on the internet proves less, since it may
simply be down.

Names, certificates and trust are as in D-0001. Authority, keys and accounts
are made for each run and thrown away.

### 3.2 Proof that nothing was changed

- The source is compared with the pinned commit **before** it is compiled, and
  mounted read-only from then on. Build output goes to a folder of its own, so
  the compiled examples come from the checked source.
- Each language has a short list of configuration files that may be added. Any
  other file, also an ignored one, stops the run.
- The list and the commit are in the report.

### 3.3 Settings

- Integration key, user, private key and signer come from the examples' own
  configuration files or environment variables.
- `signxline seed` makes the matching objects, with consent to `signature` and
  `impersonation`. Java asks for a token with `signature` alone, which signxline
  accepts (D-0008). Its suite is the check for that decision.
- The Python suite has `http://localhost:5000/…` as a fixed return address.
  Plan 1.5 allows such an address only in dev mode, so the server under test
  runs the release image **in dev mode**. A smaller run in production mode
  (scenarios 1 to 8 in Node, with an `https` return address) covers what people
  run.
- Mail goes to the `log` driver's folder. Plan 1.5 lets only the owner read
  those files, so the browser container runs as the same user.

## 4. Scenarios

| # | Scenario | Run by | Envelope | Also checked |
|---|---|---|---|---|
| 1 | Embedded signing | suite, driver | own | signs, validates |
| 2 | Signing via email | suite, driver | own | HTML and Word converted; signs by the mail's link; validates |
| 3 | Send binary documents | driver | own | three stored documents, each with its ID and content |
| 4 | List envelopes | driver | 1 | it is listed |
| 5 | Envelope info | driver | 1 | ID and status |
| 6 | Envelope recipients | driver | 2 | signer and carbon copy |
| 7 | List envelope documents | driver | 2 | names, IDs, order |
| 8 | Download a document | driver | 2 | below |
| 9 | Envelope tab data | driver | 10 | the values that were signed |
| 10 | Set tab values | suite, driver | own | salary shown and stored; signs; validates |
| 11 | Access code | driver | own | a wrong code, then the right one; signs; validates |
| 12 | Custom field data | driver | 10 | the salary field |
| 13 | Delete and restore | driver | own, sent and unsigned | in the bin, then in Sent Items, and `voided` (D-0004) |

"Suite" is DocuSign's own test. If the scenario that makes an envelope fails,
those that use it are **not run**, never passed.

- DocuSign's suites check little more than that an ID came back, and stop
  before anyone signs. So the drivers make their own envelope and look at the
  result, also through a second, plain HTTP read.
- **A driver only calls the example.** It gives the arguments that the
  example's own page would give, and contains no copy of its code. Python's
  examples also read a web session; the driver uses Flask's test context.
- **Scenario 8:** the single document, `combined`, `certificate` and `archive`
  are four different files. The document has its known text; `combined` the
  pages of all; the certificate names the envelope; the archive is a ZIP with
  exactly the expected files.
- **Signing.** For a recipient with a `clientUserId` (Node's scenario 10 is one)
  the browser opens the address that the example returned; such recipients get
  no mail. For the others it waits for the invitation. The examples fix their
  own subjects, so a subject doesn't tell envelopes apart. Instead each server
  has a mail folder of its own, suites and drivers run one after another per
  server, and only mails that arrive after the driver's call, to that recipient,
  count. There must be exactly one. After signing, the API must show that
  recipient of that envelope as finished, or the cell fails.
- The browser uses a fresh profile each time. In both cases the harness then
  waits up to 60 seconds for the status `completed`, because sealing comes after
  the signature (Plan 1.6 spec §4.1). Only then does it download anything.
- **Levels.** 1, 2, 10 and 11 run in every language against two servers: one
  with the test timestamp authority and one without.
- **Validators** are set up and judged as in the Plan 1.6 spec, §10. veraPDF's
  verdict is recorded and stops nothing (SP1 design §1.1).

### 4.1 Results

Each cell is `pass`, `fail` or `not run`, with the time and a log. Links, codes
and tokens are removed from logs before they are kept.

- For the suites, `pins.toml` names the exact tests that must run per language
  and scenario, those that reach the server. Each must have run and passed. A
  suite once said "success" in the spike after zero tests, and tests that only
  build an envelope prove nothing here. Node's test of scenario 10 is in
  `test/templateTests.js`.
- The report is JSON. `make conformance-matrix` writes the table in `matrix.md`
  from a **full run of the pins**, and only from that. A person never types a
  "pass".
- A run of one language compares only its own cells with the table. The run
  before a release needs all 52, each once, none skipped. Weekly runs have
  their own report.

## 5. Problems already known

Found by reading the pinned examples (Node `079c5eb`, Python `1795aa6`, Java
`e9aa39e`, C# `523695c`) against `main`. None has been run yet.

| | Problem | Affects | Proposed |
|---|---|---|---|
| a | The C# SDK names the token algorithm with a URI, which signxline refuses (D-0007). It is ordinary RS256. | C#: every program that uses the JWT grant, so all its suites | Accept this URI as another name for RS256, and nothing else. The smoke kit in `spikes/sdk-smoke` expects the refusal and changes with it. |
| b | Field names with capitals: `Status`, `Signers`, `Name`, `DocumentId`. signxline compares names exactly, so the document has no ID and the request is refused. | Node 11 | D-0180: names match in any case |
| c | `Status` is `Sent`. signxline takes only `sent` and `created`. | Node 11, C# 10 and 11 | D-0181: this value matches in any case |
| d | A quote that is never closed: `file; filename="a.pdf;documentid=3`. signxline finds no document ID. | C# 3 | D-0182, below |
| e | The folder is looked up by name: `Sent Items` in C#, `Sent items` in Java, typed by the user in Node. signxline's folders have their IDs as names (D-0136). | Node, Java, C# 13 | D-0183: the names `Draft`, `Inbox`, `Sent Items`, `Recycle Bin`; IDs stay. Java's driver gives the name, which its page also allows. |
| f | `certificate` in the list of documents | 7, 8 | Plan 1.6 spec §7 |

- **D-0180.** Only names that the contract knows are matched, in one place that
  both the parser and the probe of refused fields (`fields.rs`) use. Names
  chosen by callers are left alone. The same name twice in one object, in any
  case, is refused while the text is read, before a map could drop one. So a
  check and its use can't see different values.
- **D-0182.** Only if a header's last quote is never closed, a final
  `;documentid=` with nothing but digits after it counts as the ID. In a correct
  header a semicolon inside quotes stays part of the name, as now.
- a to e are behaviour seen in SDK and example code only. `CLEAN_ROOM.md` wants
  that confirmed by a public page or an authorised account before it is built.
  The plan's first task searches the public pages. For what they don't settle,
  the maintainer decides (§11). **That an example passes against signxline
  confirms nothing about DocuSign.**
- When a scenario fails, the server is fixed. The plan's budget is for small
  fixes. A larger gap is reported, not worked around, and the order of roadmap
  §9.1 applies. If only a change of the example would help, the maintainer
  decides whether to move the pin or drop the cell, with an entry in
  `decisions.md`.

## 6. When it runs

| When | What |
|---|---|
| Pull request that touches the server, the signing app or the harness | Node, all 13, dev mode |
| Each push to `main` | all four languages, side by side, and the production run |
| Before a release | the same, on the exact image to be released |
| Weekly | newest example commits and SDKs; opens an issue on failure, blocks nothing |

- Goal: under 15 minutes for Node on a pull request, images from the cache.
- Every job that fetches, builds, runs or validates has a read-only token and no
  secrets, so it also runs for forks. Only two jobs may write, and neither runs
  the examples' code: the weekly report (`issues: write`), which takes only the
  list of cells from the job before it, and the release (§7.2, step 3).
- `make conformance LANG=node SCENARIO=1` runs one cell on a contributor's
  machine.

## 7. The release

### 7.1 Image

- One multi-stage `Dockerfile`: signing app, server, then a small Debian base
  with the binary, certificates and fonts (Plan 1.6 spec §5.2). For
  `linux/amd64` and `linux/arm64`.
- Runs as a user without rights, with a read-only root and one volume,
  `/data`. `HEALTHCHECK` uses `/readyz`. No default password, key or account.
- `examples/compose.yaml` starts it with PostgreSQL and Gotenberg. Secrets come
  from files that the README shows how to make. Gotenberg gets a network
  without a way out.
- The render worker's limits must hold inside the container. A test starts the
  image and sends a hostile PDF.

### 7.2 Workflow

A tag `server-v*` starts it. The tag must be on `main` and match the version in
`Cargo.toml`.

1. Build both images; run §6 on the `amd64` one, and a short signing on
   `arm64`.
2. Collect the image archives, checksums, a list of contents (SBOM) and all
   licence texts.
3. Make a **draft** release with the digests of the tested images. The
   maintainer checks it, tries the sealed sample file in Adobe Reader (roadmap
   §9.1), and publishes it.

Until the trademark search is done, a repository variable switches off step 3
and the push to a registry. The images then exist only as files of the workflow
run. As in the desktop workflow, actions are pinned by commit, and each job has
only the rights it needs; only step 3 may write.

### 7.3 Before 1.0

`docs/server-release.md` holds the steps for the maintainer, and what must be
true before the first public release:

- the trademark search, and the review of the disclosure and certificate
  wording (roadmap §9.1)
- the checks that other plans own are green **on the released commit**: the PDF
  corpus of at least 200 files and fuzzing (1.4a), size, speed and axe of the
  signing page (1.5), the validators (1.6)
- someone new gets from a clone to green tests with README and CONTRIBUTING
  alone (SP1 design §1.1)

## 8. Order of work

What can start now, on a branch:

1. the harness, pins, isolation, results, and the checks of §3.2
2. Node, then the other languages, for scenarios 4 to 7, 12 and 13, with
   envelopes the drivers make from a plain PDF
3. the fixes of §5 a to e, as they are decided
4. the image, without the signing app

Results with such stand-in envelopes help development only. They are marked as
such and never reach the matrix.

| Then, after | Comes |
|---|---|
| 1.4b | 9, and tabs in 3 and 10 |
| 1.7 | HTML and Word in 2, 3 and 10 |
| 1.5 | signing in 1, 2, 10 and 11 |
| 1.6 | downloads in 8, and the validators |

Everything lands as **one pull request**, when all of it passes. Because the
branch lives long, `main` is merged into it at least after each of the four
plans.

## 9. Reviewing the decisions

Every entry in `decisions.md` gets one of: confirmed by a public page (named),
decided by the maintainer without such a page, or signxline's own choice. An
example that depends on it is named beside that. Entries still
"Proposed" are listed for the maintainer, who settles them before 1.0. Each
difference a caller can notice must be in the matrix.

## 10. Testing the harness itself

A harness that can't fail proves nothing. In CI, these must turn a cell red:

- a server that answers scenario 5 with another envelope's ID
- one changed line in an example
- a suite filter that matches no test, or only tests that never call the server
- a download taken before the envelope is `completed`
- a sealed file with one changed byte
- a runner on a second, normal network

## 11. Decisions

| ID | Decision |
|---|---|
| D-0180 | Field names match in any case; doubles refused (§5) |
| D-0181 | The envelope's `status` in a request matches in any case (§5) |
| D-0182 | The unclosed quote in a multipart header (§5) |
| D-0183 | Names of the system folders (§5); amends D-0136 |
| D-0184 | What counts as a pass, and who runs each scenario (§4) |
| D-0185 | The image: base, user, defaults (§7.1) |

**Questions for the maintainer.** For 1 to 5 the answer is also needed on
whether your decision is enough where no public page settles it, since the
clean-room rule asks for a page or an authorised account.

1. **D-0007, the C# token.** *Proposed: accept the URI.* The C# suites can't
   pass otherwise.
2. **D-0180, names in any case.** *Proposed: yes.*
3. **D-0181, `Sent`.** *Proposed: yes.*
4. **D-0182, the unclosed quote.** *Proposed: yes, in this one form.*
5. **D-0183, folder names.** *Proposed: yes.*
6. **D-0008,** a token request without `impersonation`, is built but still open
   on #3. *Proposed: keep it; Java needs it.*
7. **EU DSS** in CI: the same question as in the Plan 1.6 spec, §13. One answer
   serves both.

## 12. Dependencies

Test and CI only: Playwright (Apache-2.0), pyHanko (MIT), EU DSS (LGPL-2.1,
§11), Gotenberg (MIT; its image contains copyleft programs, used as a separate
process as in Plan 1.7), and the examples with their own packages. Nothing new
is linked into the server. The licence list of the image covers its Debian
packages too.

## 13. Left to the builder

The report's format, how drivers are laid out per language, caching, and the
test timestamp authority.
