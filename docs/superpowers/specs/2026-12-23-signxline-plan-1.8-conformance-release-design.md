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
   B-B.
3. All of this runs against the Docker image that is released.
4. The matrix and every entry in `decisions.md` are up to date and reviewed.
5. Someone with only Docker can start a server by following the README.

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

1. **Prepare** (with network): fetch the pinned commits, install dependencies
   from lock files, build images.
2. **Run** (without): an internal network on which only the harness's own
   containers exist. `account-d.docusign.com` and `demo.docusign.net` lead to
   the signxline container. Every run first proves that an outside address
   can't be reached.

Names, certificates and trust are as in D-0001. Authority, keys and accounts
are made for each run and thrown away.

### 3.2 Proof that nothing was changed

The runner copies the pinned source, adds only the documented configuration,
and compares with the pin after the run. Any other difference fails the run.
The list of added files is in the report.

### 3.3 Settings

- Integration key, user, private key and signer come from the examples' own
  configuration files or environment variables.
- `signxline seed` makes the matching objects, with consent given.
- The Python suite has `http://localhost:5000/…` as a fixed return address.
  Plan 1.5 allows such an address only in dev mode, so the server under test
  runs the release image **in dev mode**. A smaller run (scenarios 1 and 3 to 8
  in Node, with an `https` return address) uses production mode, because that
  is what people run.
- Mail goes to the `log` driver's folder. Plan 1.5 lets only the owner read
  those files, so the browser container runs as the same user.

## 4. Scenarios

| # | Scenario | Run by | Also checked |
|---|---|---|---|
| 1 | Embedded signing | DocuSign's suite, then a driver | signs, validates |
| 2 | Signing via email | DocuSign's suite, then a driver | HTML and Word converted; signs by the mail's link; validates |
| 3 | Send binary documents | driver | the three stored documents |
| 4 | List envelopes | driver | the new envelope is listed |
| 5 | Envelope info | driver | ID and status |
| 6 | Envelope recipients | driver | signer and carbon copy |
| 7 | List envelope documents | driver | names and IDs |
| 8 | Download a document | driver | a document, `combined`, `archive`, `certificate`; each opens |
| 9 | Envelope tab data | driver | the values that were signed |
| 10 | Set tab values | DocuSign's suite, then a driver | salary shown and stored; signs; validates |
| 11 | Access code | driver | a wrong code, then the right one; signs; validates |
| 12 | Custom field data | driver | the field of scenario 10 |
| 13 | Delete and restore | driver | in the bin, then in Sent Items |

- DocuSign's suites check little more than that an ID came back, and stop
  before anyone signs. So the drivers make their own envelope and look at the
  result, also through a second, plain HTTP read.
- Node's test of scenario 10 is in `test/templateTests.js`, not with the
  envelope tests.
- Scenarios 4 to 9 and 12 use envelopes from 1, 2 and 10 of the same language.
  If one of those fails, they are reported as **not run**, never as passed.
- **A driver only calls the example.** It gives the arguments that the
  example's own page would give, and contains no copy of its code. Python's
  examples also read a web session; the driver uses Flask's test context.
- B-T runs in all four languages. B-B is sealed once per language, from
  scenario 1, by a second server without a timestamp authority.

### 4.1 Results

Each cell is `pass`, `fail` or `not run`, with the time, a log, and for the
suites the number of tests that ran. A suite that runs no tests is a failure:
the spike met one that said "success" after zero tests.

The report is JSON. `make conformance-matrix` writes the table in `matrix.md`
from it, with commits and SDK versions, and CI fails if the file differs. A
person never types a "pass".

## 5. Problems already known

Found by reading the pinned examples against `main`. None has been run yet.

1. **C# can't sign in.** Its SDK names the token algorithm with a URI that
   signxline refuses (D-0007). All 13 C# scenarios depend on it. The signature
   is ordinary RS256.
2. **Node's access-code example writes field names with capitals:** `Status`,
   `Signers`, `Name`, `AccessCode`. signxline compares names exactly and
   ignores unknown ones, so it would make an empty draft, without a word.
   *Proposed (D-0180):* names in request bodies match without regard to case.
   The same name twice in one object, in any case, is refused, so that the check
   and the use can't see different values. This goes into `parse_json` and the
   probe of refused fields (`fields.rs`), for every operation.
3. **Folder names.** The Node, Java and C# examples look for a folder called
   `Sent Items`. signxline gives folders their IDs as names (D-0136), so
   nothing is found. *Proposed (D-0181):* the names `Draft`, `Inbox`,
   `Sent Items` and `Recycle Bin`; IDs stay.
4. **`certificate` in the document list** (scenario 7 and 8): see the Plan 1.6
   spec, §7.

Points 1 to 3 are behaviour seen only in SDK and example code, which
`CLEAN_ROOM.md` wants confirmed before it is built. The plan's first task
searches the public pages; what they don't settle is for the maintainer (§11).
All three are useful to real programs, not only to the examples.

When a scenario fails, the server is fixed. The plan's budget is for small
fixes. A larger gap is reported, not worked around. The order of roadmap §9.1
applies.

## 6. When it runs

| When | What |
|---|---|
| Pull request that touches the server, the signing app or the harness | Node, all 13, dev mode |
| Each push to `main` | all four languages, side by side, and the production run |
| Before a release | the same, on the exact image to be released |
| Weekly | newest example commits and SDKs; opens an issue on failure, blocks nothing |

- Goal: under 15 minutes for Node on a pull request, images from the cache.
- Workflows have a read-only token and no secrets, so they also run for forks.
  Only the weekly one may write issues.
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
3. Make a **draft** release. The maintainer checks it, tries the sealed sample
   file in Adobe Reader (roadmap §9.1), and publishes it.

Pushing the image to a registry is a separate job that is switched off by a
repository variable until the trademark search is done. As in the desktop
workflow, actions are pinned by commit, and each job has only the rights it
needs.

### 7.3 Before 1.0

`docs/server-release.md` holds the steps for the maintainer, and what must be
true before the first public release: the trademark search, and the review of
the disclosure and certificate wording (roadmap §9.1).

## 8. Order of work

What can start now, on a branch:

1. the harness, pins, isolation, results, and the checks of §3.2
2. Node, then the other languages, for scenarios 4 to 7, 12 and 13, with
   envelopes the drivers make from a plain PDF
3. fixes for §5(2) and (3), and (1) once decided
4. the image, without the signing app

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
confirmed by an example that passes, or signxline's own choice. Entries still
"Proposed" are listed for the maintainer, who settles them before 1.0. Each
difference a caller can notice must be in the matrix.

## 10. Testing the harness itself

A harness that can't fail proves nothing. In CI, these must turn a cell red:

- a server that answers scenario 5 with another envelope's ID
- one changed line in an example
- a suite filter that matches no test
- a sealed file with one changed byte
- a runner with a way out to the internet

## 11. Decisions

| ID | Decision |
|---|---|
| D-0180 | Field names match in any case; doubles refused (§5) |
| D-0181 | Names of the system folders (§5); amends D-0136 |
| D-0182 | What counts as a pass, and who runs each scenario (§4) |
| D-0183 | The image: base, user, defaults (§7.1) |

**Questions for the maintainer**

1. **D-0007, the C# token.** *Proposed: accept the URI as another name for
   RS256, and nothing else.* It is the same algorithm. Without it no C# program
   that uses the JWT grant works, and §1.1(1) can't be met.
2. **D-0180 and D-0181**, if no public page settles them. *Proposed: yes to
   both.*
3. **EU DSS is LGPL-2.1**, which `CLEAN_ROOM.md` allows only for system
   libraries. The same question is in the Plan 1.6 spec. *Proposed: allow it in
   CI containers that are never shipped.*

## 12. Dependencies

Test and CI only: Playwright (Apache-2.0), pyHanko (MIT), EU DSS (LGPL-2.1,
§11), Gotenberg (MIT; its image contains copyleft programs, used as a separate
process as in Plan 1.7), and the examples with their own packages. Nothing new
is linked into the server. The licence list of the image covers its Debian
packages too.

## 13. Left to the builder

The report's format, how drivers are laid out per language, caching, and the
test timestamp authority.
