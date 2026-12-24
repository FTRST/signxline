# Plan 1.6 — Completion and Evidence Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A signed envelope becomes `completed` once, with sealed PDFs that show
what was signed and that pyHanko and EU DSS accept.

**Architecture:** A durable job works out the final state, has the render worker
write flattened files with an empty signature space, checks them in a second
worker, signs in the server, and commits files, state and audit events in one
compare-and-set transaction. Keys never enter the worker.

**Tech Stack:** Rust 1.98.0, `lopdf`, `hayro`, `krilla`, `cms`, `x509-cert`,
`p256`, `p384`, `zip`; Vue 3 (Plan 1.5's app); pyHanko and EU DSS in CI.

**Spec:** [2026-12-23-signxline-plan-1.6-completion-evidence-design.md](../specs/2026-12-23-signxline-plan-1.6-completion-evidence-design.md)
("spec"). Where the two differ, the spec wins and this plan is corrected.

**Written against** `main` at `2f6c2f4` and the specs of Plans 1.4b and 1.5,
before either merged.
Reviewed by codex3 on 2026-12-23; its findings are worked in.

## Start conditions

- [ ] #6 (Plan 1.4b) and #7 (Plan 1.5) are closed. Only Task 1 may run before.
- [ ] Merge `main` into the branch, and do Task 0.

## Global Constraints

- Licences: those of `CLEAN_ROOM.md`. OFL-1.1 for fonts only. EU DSS only in a CI
  container.
- Clean room: no DocuSign account, certificate, email or signing page. The
  certificate's layout and wording are original and marked as placeholders.
- No untrusted PDF is parsed in the server process. No seal key, master key or
  database access in the worker.
- `signxline-core` does no I/O. `signxline-seal` knows no PDF beyond offsets.
- Nothing is `completed` without all its files. A failing timestamp authority
  never leads to a B-B seal.
- Limits, exact: 2000 pages and 10,000 tabs per envelope; text shrinks to 6
  points; signature space = certificates + 16 KB, doubled up to 128 KB; TSA 15 s,
  64 KB, 5 minutes of clock difference; authority 20 years, seal certificate 5,
  renewed 1 year before its end, authority renewed below 5 years; CRL weekly,
  valid 30 days; 10 attempts, then an hourly rescue; download link 90 days;
  download session 20 minutes; recorded client text 256 characters.
- One migration, `NNNN_completion.sql`, the same number in both folders of
  `crates/signxline-store/migrations`, taken at merge time. Every storage
  behaviour is a `storetest` case on both databases.
- Decision IDs D-0160 to D-0168; D-0169 stays free.
- Every commit is signed off. Each Rust task ends with `make lint`, `make deny`
  and `make test`, and `make test-pg` when it touches the store. Long runs follow
  `AGENTS.md`.
- One pull request, `Closes #8`. One commit per task.

## Review Focus

1. **A sender edits a recipient while the job seals:** the files are dropped and
   made again; no mail goes out twice. (Task 11)
2. **A name in a script without a bundled font** ("李小龙" without the Docker
   fonts): refused at the send with the recipient named, never boxes. (Task 12)
3. **A scanned page with `/Rotate 90` and an offset CropBox:** values and
   signatures stand upright at their place. (Task 5)
4. **The disk or bucket is full while files are written:** the envelope stays
   `delivered` and completes later. (Task 11)
5. **A download link opened after 90 days or after the address changed:** a page
   that says so, not an error code. (Task 14)

## Files

| File | Responsibility |
|---|---|
| `crates/signxline-core/src/completion.rs` | the projected final state; who can be completed |
| `crates/signxline-core/src/layout.rs` | areas and line breaks of values (spec §5.2) |
| `crates/signxline-fonts/` (new) | bundled and extra fonts, their metrics and coverage |
| `crates/signxline-pdf/src/{flatten,overlay,merge,space}.rs` | spec §5 and the signature objects |
| `crates/signxline-seal/src/{cms,tsa,authority,crl}.rs` (new) | spec §6.1 to §6.3 |
| `crates/signxline-certificate/src/{model,page}.rs` (new) | the certificate |
| `crates/signxline-store/src/completion.rs`, `{sqlite,postgres}/completion.rs`, `storetest/completion.rs` | rows of spec §9 |
| `crates/signxline-api/src/{complete,download}.rs` | the job's steps; downloads |
| `apps/signxline/src/{seal,render}.rs`, `cli.rs`, `config.rs` | keys, worker calls, commands |
| `crates/signxline-signing/src/download.rs`, `apps/signing-ui/src/screens/Download.vue` | the download page |
| `tests/validators/` | pyHanko and DSS images, used by Plan 1.8 too |

---

### Task 0: Reconcile with Plans 1.4b, 1.5 and 1.7

**Files:** Modify: this plan and the spec.

- [ ] **Step 1:** From the merged code, fill in this table and correct the tasks
  named.

| Needed | Used in |
|---|---|
| the worker's call enum, frames and limits; how a request with several documents and images fits in | 7 |
| the tab row, its appearance fields, the display text of lists and numerical tabs | 2, 5 |
| how preparation stores its mark and its errors | 12 |
| `Action::Finalize`, `EnvelopeState::all_acted`, the finish transaction, the signature image rows | 2, 11, 12 |
| session cookie and guards, `link_version`, `auth_version`, `MailKind` | 14 |
| the public names of `signxline-api`'s write path (`Writer`) | 11 |

- [ ] **Step 2:** If #9 (Plan 1.7) has merged: find where a payload's document
  bytes are attached. Task 13 chooses there by the event's stored status.
- [ ] **Step 3:** Search the public pages for the `type` of the certificate in
  the document list. Note page and date, or its absence, for D-0167.
- [ ] **Step 4:** If something in the table is missing, stop and ask the
  maintainer which plan adds it.
- [ ] **Step 5:** Have a strong model review the changed plan. Commit:
  `docs(plan): Plan 1.6 after 1.4b and 1.5`.

### Task 1: Prove that EU DSS accepts the seal

This can stop the design, so it comes first. It uses the spike, not product code.

**Files:**
- Create: `tests/validators/{pyhanko,dss,verapdf}/Dockerfile`,
  `tests/validators/dss/` (a small Java main), `tests/validators/validate.sh`
- Modify: `Makefile` (`test-validators`), `spikes/pades/src/lib.rs`; Create:
  `docs/superpowers/spikes/<date>-spike-e-dss.md`

**Interfaces — Produces:**
`validate.sh <pdf> --trust <dir> --crl <dir> --level B-B|B-T`: runs both
validators in containers with `--network none`; prints one JSON line per
validator, `{"validator","verdict","level","timestamp","detail"}`; exit 0 only
if both give a full pass at exactly that level. `make test-validators` runs the
table below; Tasks 8, 10 and 15 add their files to it. A veraPDF image is pinned
here too.

- [ ] **Step 1:** Images: pyHanko 0.38.2, DSS 6.5.2, pinned with digests and
  lock files. The DSS main loads trust anchors and CRLs from the folders,
  switches off all online sources, and uses a policy file in the repository.
- [ ] **Step 2:** Extend the spike: an authority, a leaf with a CRL
  distribution point, an empty CRL, and a timestamp from a local test authority
  with a CRL of its own.
- [ ] **Step 3:** Run these. Expected:

| File | `--level` | Exit |
|---|---|---|
| sealed, no timestamp | `B-B` | 0 |
| sealed, timestamp | `B-T` | 0 |
| sealed, no timestamp | `B-T` | not 0 |
| one byte changed | `B-B` | not 0 |
| foreign authority | `B-B` | not 0 |
| leaf on the CRL | `B-B` | not 0 |
| timestamp over another hash | `B-T` | not 0 |

- [ ] **Step 4:** If a full pass can't be reached with a CRL, write down what DSS
  reports, **stop**, and take the change of spec §6.2 to the maintainer.
- [ ] **Step 5:** Write the spike report: commands, versions, verdicts. Commit:
  `test(seal): prove the seal profile with pyHanko and DSS`.

### Task 2: Core: the final state and the layout of values

**Files:** Create: `crates/signxline-core/src/{completion,layout}.rs`, tests
beside them. Modify: `lib.rs`.

**Interfaces — Produces:**
```rust
/// None if someone still has to act or the envelope is final.
pub fn project(state: &EnvelopeState, now: OffsetDateTime) -> Option<EnvelopeState>;

/// One shaped run, as `krilla` will draw it. None: a character has no glyph.
pub trait Metrics { fn measure(&self, font: &FontId, size: f32, run: &str) -> Option<Extent>; }
/// `advance` moves the pen; `ink_*` bound what is visible, from the pen's start.
pub struct Extent { pub advance: f32, pub ink_left: f32, pub ink_right: f32,
    pub ascent: f32, pub descent: f32 }
pub struct FontId { pub sha256: [u8; 32], pub index: u32 } // of the font file's bytes
pub struct Area { pub x: f32, pub y: f32, pub width: f32, pub height: f32 }
pub struct Laid { pub fonts: Vec<FontId>, pub size: f32, pub lines: Vec<Line> }
pub struct Line { pub x: f32, pub baseline: f32, pub runs: Vec<(FontId, String)> }
pub enum LayoutError { NoGlyph(char), TooLong }
pub fn area(tab: &TabBox, others: &[TabBox], page: (f32, f32)) -> Area;
pub fn lay_out(text: &str, fonts: &[FontId], size: f32, area: Area, m: &dyn Metrics)
    -> Result<Laid, LayoutError>;
```
`TabBox` has position, optional width and height, and the font size.

- [ ] **Step 1: Write the failing tests**

| Test | Asserts |
|---|---|
| `project_equals_finalize` | the same state as applying `Finalize` at that time, carbon copies included |
| `project_refuses` | `None` with an open signer; `None` when voided or completed |
| `area_from_the_tab` | both given: exactly those; no height: one line; no width: to the next tab on that line, else to the page's edge |
| `wraps_at_spaces_then_letters` | a long word is broken; no character is lost: joined lines equal the text without the breaking spaces |
| `shrinks_to_six_points` | fits at 7: size 7; fits only at 5.9: `TooLong` |
| `falls_back_per_character` | "Nguyễn 李" with two fonts gives two runs; without the second, `NoGlyph('李')` |
| `line_breaks_in_the_text` | `\r\n`, `\n` start a line; other control characters are refused as `NoGlyph` |

- [ ] **Step 2:** `cargo test -p signxline-core` — FAIL.
- [ ] **Step 3:** Implement. Sizes fall in steps of 0.5. The first font in the
  list that has a character draws it. A line fits only if its advance, its
  ink from left to right, and its height from ascent to descent all do.
- [ ] **Step 4:** Run again — PASS. **Step 5:** Commit:
  `feat(core): final state and layout of values`.

### Task 3: Store

**Files:** Create: `NNNN_completion.sql` twice, `src/completion.rs`,
`{sqlite,postgres}/completion.rs`, `storetest/completion.rs`. Modify: `lib.rs`.

**Interfaces — Produces** (on `Tx`, unless noted):
```rust
pub enum SealedKind { Document, Combined, CombinedCertificate, Certificate }
pub struct SealedFile { pub envelope: EnvelopeId, pub kind: SealedKind, pub document: u32,
    pub blob: BlobId, pub size: u64, pub sha256: [u8; 32] }
insert_sealed_files(&[SealedFile]); sealed_files(EnvelopeId) -> Vec<SealedFile>
completable(limit: u32) -> Vec<(EnvelopeId, u64)>     // Store: open, nobody left to act, no live job
seal_authority_current(); insert_seal_authority(..) -> bool; seal_authorities()
seal_key_current(AccountId); insert_seal_key(..) -> bool; seal_key(id); revoke_seal_key(id, at)
insert_download_link(..); download_link(&[u8; 32]); insert_download_session(..); download_session(&[u8; 32])
insert_laid_values(..); laid_values(EnvelopeId)
keep_font(&[u8; 32], &[u8]); font(&[u8; 32]) -> Option<Vec<u8>>   // one row per font file ever used
account_dates(AccountId) -> DateSettings; set_account_dates(AccountId, &DateSettings)
```
Columns as in spec §9, and a table `font_file` (hash, bytes). The two `insert_seal_*` return `false` when another
transaction made the current one first.

- [ ] **Step 1: Write the failing cases** in `storetest`: a second
  `(envelope, kind, document)` is `Conflict`; `UPDATE` and `DELETE` on
  `sealed_file` fail in the database itself; two current keys for one account
  can't exist, tried at once on two connections; `completable` skips envelopes
  with a queued or running job, voided ones and those with an open signer, and
  finds one without a job; wrapped keys never appear in `Debug`.
- [ ] **Step 2:** `cargo test -p signxline-store` — FAIL. **Step 3:** Implement.
- [ ] **Step 4:** `make test`, `make test-pg` — PASS. **Step 5:** Commit:
  `feat(store): sealed files, seal keys and download links`.

### Task 4: Fonts

**Files:** Create: `crates/signxline-fonts/` with `fonts/`, `src/lib.rs`,
`tests/coverage.rs`. Modify: `NOTICE`, `config.rs` (`completion.font_dir`).

**Interfaces — Produces:**
`Fonts::load(extra: Option<&Path>) -> Result<Fonts, FontError>`;
`Fonts::with(&self, kept: Vec<Vec<u8>>) -> Fonts`;
`impl Metrics for Fonts`; `Fonts::chain(name: &str, bold: bool) -> Vec<FontId>`;
`Fonts::bytes(&FontId) -> &[u8]`.

- [ ] **Step 1: Failing tests:** each documented tab font name gives a chain
  whose first font has the metrics class of that name (sans, serif, fixed); an
  unknown name gives the default; every bundled font covers Latin Extended-A,
  Greek and Cyrillic; an extra folder adds "李"; a broken file in it stops
  `serve` with its name in the message; the same folder gives the same order;
  `measure`'s advance equals that of the run `krilla` shapes, and its ink bounds
  those of the rendered pixels within 0.5 points, for kerned, combining,
  overhanging and right-to-left runs and one with a trailing space.
- [ ] **Step 2:** FAIL. **Step 3:** Choose fonts under OFL-1.1 with metrics that
  match the usual three families; add notices. If Plan 1.8's `Dockerfile` exists,
  add the Noto fonts to it with a check that "李" can be drawn; otherwise 1.8's
  image task does this. **Step 4:** PASS.
- [ ] **Step 5:** Commit: `feat(fonts): fonts for drawn values`.

### Task 5: Flatten and draw values

**Files:** Create: `crates/signxline-pdf/src/{flatten,overlay}.rs`,
`tests/{flatten,overlay}.rs`, fixtures in `tests/common`. Modify:
`document.rs`, `error.rs`, the fuzz targets.

**Interfaces — Produces:**
```rust
pub struct Flattened { pub bytes: Vec<u8>, pub attachments_removed: u32, pub pdfa_claim_removed: bool }
impl Document {
    pub fn flatten(&self) -> Result<Flattened, PdfError>;                        // §5.1 1–2
    pub fn draw(&self, items: &[Drawn], fonts: &Fonts, meta: &Meta) -> Result<Vec<u8>, PdfError>; // §5.1 3–4
}
pub enum Drawn { Text { page: u32, laid: Laid }, Image { page: u32, area: Area, png: Vec<u8> },
    Check { page: u32, area: Area, on: bool }, Radio { page: u32, area: Area, on: bool } }
pub struct Meta { pub envelope_id: String, pub audit_hash: Option<[u8; 32]>, pub stamp: bool }
```
New `PdfError`s: `Signed`, `FieldWithoutAppearance`, `AnnotationWithoutAppearance`,
`LayersNotSupported`.

- [ ] **Step 1: Failing tests**

| Test | Asserts |
|---|---|
| `active_content_is_gone` | one fixture per kind in spec §5.1(2); a scan of all reachable objects finds none; URI and GoTo links work as before |
| `fields_look_the_same` | render before and after differ by no more than the golden tolerance of `tests/render.rs`; checkbox state and rotated widgets included |
| `field_without_appearance` | `FieldWithoutAppearance`; a hidden one is just removed |
| `an_annotation_never_covers_a_value` | an opaque stamp under a signature: the signature's pixels are visible; the same for a link with an appearance |
| `values_at_their_place` | text, image, check and radio on pages with `/Rotate` 0, 90, 180, 270 and an offset CropBox: pixels inside the area only |
| `image_keeps_its_shape` | 1600×600 into 100×50: undistorted, bottom left |
| `only_that_changed` | the object comparison of `rewrite.rs`, with exactly the pages, form, names and metadata excepted |
| `signed_input` | `Signed` |
| `pdfa_claim_is_gone` | an input that claims PDF/A: no claim in the output, `pdfa_claim_removed` set; the completion job then logs it with envelope and document ID (asserted in Task 11's tests) |
| `tags_stay` | a tagged input keeps its structure tree and its references |
| `golden_per_tab_type` | one golden render for each tab type of spec §5.2, with bold, a fallback font, a list's `text` and a formatted number |
| `text_is_searchable` | `Document::text` finds the drawn value |

- [ ] **Step 2:** `cargo test -p signxline-pdf` — FAIL.
- [ ] **Step 3:** Implement. `krilla` makes one transparent page per page with
  values; its page becomes a form XObject at the end of the content, inside
  `q … Q` around the old content.
- [ ] **Step 4:** PASS, and `make test-corpus`: every file either flattens or
  gives one of the named errors. Add both calls to the fuzz targets and run
  `make fuzz FUZZ_SECONDS=60`.
- [ ] **Step 5:** Commit: `feat(pdf): flatten documents and draw values`.

### Task 6: Merge

**Files:** Create: `crates/signxline-pdf/src/merge.rs`, `tests/merge.rs`.

**Interfaces — Produces:**
`pub fn merge(parts: &[Document]) -> Result<Vec<u8>, PdfError>`;
`Document::check_mergeable(&self) -> Result<(), PdfError>`.

- [ ] **Step 1: Failing tests:** pages, inherited resources, boxes and rotation
  are those of the sources, in order; two parts with the same object numbers,
  font names and layer names stay apart; a named target becomes a direct one and
  points to the right page of its own part; bookmarks stay nested; a layer hidden
  in its source is `OFF` in the merged default view; usage rules, a second view
  that differs, or automatic states give `LayersNotSupported`; no tags or page
  labels remain, and no dangling reference; each page rendered at 480 px equals
  its source within the golden tolerance, and a deliberately swapped page is
  noticed.
- [ ] **Step 2:** FAIL. **Step 3:** Implement: deep copy from each page with new
  numbers, rebuild outline and optional content.
- [ ] **Step 4:** PASS, also over all pairs of neighbours in the corpus.
- [ ] **Step 5:** Commit: `feat(pdf): merge documents`.

### Task 7: The signature space, and the worker's calls

**Files:** Create: `crates/signxline-pdf/src/space.rs`, `tests/space.rs`.
Modify: the worker's protocol and pool (Task 0), `Renderer`.

**Interfaces — Produces:**
```rust
pub struct Space { pub contents: Range<usize>, pub byte_range: Range<usize> } // of the bytes
impl Document {
    pub fn with_space(&self, size: usize, at: OffsetDateTime) -> Result<(Vec<u8>, Space), PdfError>;
    pub fn find_space(&self) -> Result<Space, PdfError>;   // from the effective field alone
}
// Renderer (signxline-api). Both take the same job.
async fn make_file(&self, job: &FileJob) -> Result<(Vec<u8>, Space), RenderError>;
async fn verify_file(&self, job: &FileJob, bytes: &[u8]) -> Result<Space, RenderError>;
pub struct FileJob { pub parts: Vec<Part>, pub fonts: Vec<Vec<u8>>, pub meta: Meta,
    pub at: OffsetDateTime, pub space: usize }
pub enum Part { Document { source: Vec<u8>, items: Vec<Drawn> }, Certificate(Vec<u8>) }
```
One job makes one file: a document, a combined file or the certificate. Making a
file is **deterministic**: IDs and dates come from the job. So `verify_file`
needs nothing from the first worker but its bytes. A fresh process makes the file
again from the same sources, compares all bytes, and finds the space by itself.
It also renders each page of a combined file against its part (spec §5.3). The
server compares both `Space`s and signs the very buffer it sent to be verified.
Fonts and images go in as frames; the worker opens no file.

- [ ] **Step 1: Failing tests:** the entries of spec §6.1 "In the file" are
  there with those exact values; `find_space` equals what `with_space` returned;
  two signature fields, an indirect `/Contents` or a `/ByteRange` that leaves a
  gap are errors; the same job gives the same bytes twice, in two processes;
  through the real worker binary: a finished file passes `verify_file`; a first
  worker that swaps a page for one with the same text, drops one, leaves a script
  in, or names another run of zeros is refused; so is a second worker that dies;
  limits for these calls are separate from those of page
  images and a call over them ends as `RenderError`, with the server unharmed.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS.
- [ ] **Step 5:** Commit: `feat(render): finished files with a signature space`.

### Task 8: The seal

**Files:** Create: `crates/signxline-seal/src/{lib,cms,tsa}.rs`, `tests/`.

**Interfaces — Produces:**
```rust
pub struct Sealer { /* key, chain, Option<Tsa> */ }
pub async fn seal(&self, pdf: &mut [u8], space: &Space) -> Result<(), SealError>;
pub enum SealError { BadSpace, TooSmall { needed: usize }, Timestamp(TsaError), Key }
pub struct Tsa { pub url: Url, pub roots: Vec<Certificate>, pub client: reqwest::Client }
```

- [ ] **Step 1: Failing tests**
  - `seals_pass_the_validators`: Task 1's table, now with this crate; run by
    `make test-validators`
  - `bad_space_is_never_signed`: outside the file, a non-zero byte, missing `<`
    or `>`, a `/ByteRange` that doesn't cover the rest, overlapping ranges:
    `BadSpace`, and the bytes are unchanged
  - `attributes`: `signing-certificate-v2` matches the leaf; no `signing-time`;
    P-256 and P-384
  - `timestamp_is_over_the_signature`: the imprint is the SHA-256 of the
    signature value
  - `timestamp_answers_refused`: not granted; another imprint; another nonce; a
    chain to a foreign root; no critical timestamping-only usage; 6 minutes off;
    65 KB; no answer for 15 s (paused clock)
  - `too_small`: `TooSmall` with the size, nothing written
- [ ] **Step 2:** FAIL. **Step 3:** Implement from `spikes/pades`, with own
  types where the crates lack them. The client follows no redirects.
- [ ] **Step 4:** PASS. **Step 5:** Commit: `feat(seal): PAdES B-B and B-T`.

### Task 9: Authority, keys and the revocation list

**Files:** Create: `crates/signxline-seal/src/{authority,crl}.rs`,
`apps/signxline/src/seal.rs`. Modify: `cli.rs`, `config.rs`, the router, the
hourly and daily jobs, `README.md`.

**Interfaces — Produces:** `Keys::current(&self, AccountId) -> Result<SealIdentity>`
(makes authority and key when missing or due), `Keys::still_good(&mut dyn Tx,
&SealIdentity) -> Result<bool>`; `GET /seal/{authority}.crl` with
`application/pkix-crl`; commands `keys rotate seal --account <id> [--revoke]`,
`keys export-ca`, `keys export-crl`; config `seal.{public_url, tsa_url,
tsa_ca_file, certificate_file, key_file, pkcs12_file}`.

- [ ] **Step 1: Failing tests:** two servers at first use make one authority and
  one key; a certificate never outlives its authority; renewal with 364 days
  left, none with 366; an authority with less than 5 years left is replaced, and
  the old one's list is still served and renewed; `--revoke` puts the serial on
  the list at once; a job that began with the revoked key fails `still_good`;
  empty `public_url`: no distribution point; with a moved clock: the list is
  renewed after 7 days, and a failed renewal logs a warning and raises
  `signxline_crl_renewal_failed`; an operator certificate that expires while the
  server runs fails the next job, and warns from 60 days before; stored keys
  can't be opened with another master key and don't contain the plain key;
  operator files: wrong key, RSA,
  expired, no signing usage each stop `serve` with a clear message; no key in any
  log or `Debug`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS, `make test-pg`.
- [ ] **Step 5:** Commit: `feat(seal): seal certificates and revocation list`.

### Task 10: The certificate of completion

**Files:** Create: `crates/signxline-certificate/src/{lib,model,page}.rs`,
`tests/`.

**Interfaces — Produces:** `pub struct Facts { … }` with everything in spec
§6.5; `pub fn render(facts: &Facts, fonts: &Fonts) -> Result<Vec<u8>, CertificateError>`;
`pub fn recorded(text: &str, fonts: &Fonts) -> String` (256 characters;
characters without a font as `U+XXXX`).

- [ ] **Step 1: Failing tests:** every fact is found by text extraction; 1 and
  60 recipients, and 100 documents, on as many pages as needed, with none cut
  off; a name with markup is plain text; the same facts give the same bytes; a
  not completed envelope says "Not completed" on each page; the structure tree has
  title, headings, tables with header cells, language and text for each signature
  image; `recorded` never
  fails on random strings; the audit hash is there in full; veraPDF accepts the
  sealed file as PDF/A-2b (in `make test-validators`).
- [ ] **Step 2:** FAIL. **Step 3:** Implement; all wording in one file,
  `wording.rs`, marked as a placeholder for the maintainer's review.
- [ ] **Step 4:** PASS. Look at the rendered pages. **Step 5:** Commit:
  `feat(certificate): certificate of completion`.

### Task 11: The completion job

**Files:** Create: `crates/signxline-api/src/complete.rs`, `tests/complete.rs`.
Modify: the finish and `route` callers that leave nobody to act, `jobs.rs`,
`audit.rs`, the metrics.

**Order of making,** since the certificate names the hash of each sealed
document (spec §6.5):

1. each document: make, verify, seal, hash
2. the certificate from those hashes: make, verify, seal
3. `combined` without and with the certificate, from the unsealed parts: make,
   verify, seal; with one document the first is that document's sealed file

**Interfaces — Consumes:** Tasks 2, 3, 7 to 10. **Produces:** `MailKind::Completed`
with its recipients (spec §8.1), the `download_link` rows and the queued mails, in
the last transaction (template and page are Task 14);
`COMPLETE_KIND = "complete_envelope"`, `NewJob` with dedupe key
`complete:<envelope>:<version>`; `RESCUE_KIND = "complete_envelope.rescue"`;
audit actions `completed` and `files_sealed`; command `envelope verify --id`.

- [ ] **Step 1: Failing tests** (on both databases)

| Test | Asserts |
|---|---|
| `certificate_names_the_final_files` | each document hash read from the certificate equals the SHA-256 of the stored sealed file, with a timestamp too |
| `completes_once` | two workers at once: one `completed`, one set of files, one mail each |
| `certificate_holds_the_final_hash` | the hash in it and in each file's metadata is that of the stored `completed` event; `files_sealed` follows directly with every SHA-256 |
| `starts_again_when_something_changed` | a changed name, and separately an audit event alone, between steps 2 and 4: first files gone, second try completes |
| `an_added_signer_is_waited_for` | a signer is added between steps 2 and 4: no `completed`; after that signer finishes, one completion with their signature |
| `a_void_wins` | voided between steps 2 and 4: no `completed`, no files, no mail |
| `stops_before_the_commit` | a failure injected after each step up to the commit, blob store full included: still `delivered`, then completes |
| `unclear_commit` | the commit succeeds but reports an error: `completed`, files kept, next run ends quietly, one mail each |
| `tsa_down` | ten failures: `delivered`, metric 1; the rescue completes it when the authority is back |
| `rescue_finds_old_ones` | an envelope finished before this plan, without a job, completes |
| `space_too_small` | a long chain: made again with twice the space; above 128 KB the job fails |
| `verify_command` | passes; fails after one byte of a file or one event was changed |

- [ ] **Step 2:** FAIL. **Step 3:** Implement spec §4.1. Compare the audit head
  in the transaction with `last_audit_event`. The two events go through
  `next_record`, with the time worked out in step 2.
- [ ] **Step 4:** PASS, `make test-pg`. **Step 5:** Commit:
  `feat(api): complete envelopes`.

### Task 12: Refuse early

**Files:** Modify: the preparer (1.4b), the finish (1.5), `prepare.rs`,
`error.rs`, `cli.rs`, the seed file; Test: `crates/signxline-api/tests/prepare_completion.rs`,
`crates/signxline-signing/tests/finish.rs`.

**Interfaces — Produces:** `Budget { left: u64 }`, stored with the prepared mark;
`fn cost(laid: &[Laid], images: &[u64], fonts: &Fonts) -> u64` (each font at full
size, once per document).

**What the trial makes:** every output of Task 11, in its order, with a test key.
**With what:** the stored documents; real names, subject and custom data; the
longest value each tab allows, in the widest glyph of its font; for every signer
the largest signature and initials images; recorded client text at 256
characters.
**When it runs again:** at each send; after the send, in the call that adds or
changes a recipient or a tab, before its commit. Values already signed keep
their `Laid`. This is in addition to 1.4b's marks, which stay valid for
everything else.

- [ ] **Step 1: Failing tests:** each new `PdfError` of Task 5 and 6 at the send
  gives `UNABLE_TO_LOAD_DOCUMENT` for `Signed` and `PDF_VALIDATION_FAILED`
  otherwise, naming the document, and commits nothing; 2001 pages or 10,001 tabs
  are refused; a value, a recipient's name or the subject without a glyph is
  refused, also in a change after the send; at the finish, too long a text and
  one without a glyph give `422` with the field's ID, and nothing is written;
  text over the budget is refused at the field while the largest images of all
  later signers still fit; a signer or tabs added after the send that no longer
  fit are refused, and the envelope is unchanged; every corpus file that passes
  the send completes; `account set` and `seed` store date format and time zone
  (default `MM/dd/yyyy`, UTC), an unknown zone is refused; a finish at 23:30 UTC
  shows the next day in `Asia/Tokyo`; a setting changed later leaves a signed
  date alone; a font removed from the folder or replaced between finish and
  completion changes nothing; **an envelope at every limit at once completes**
  within the worker's limits.
- [ ] **Step 2:** FAIL. **Step 3:** Implement: preparation runs the trial through
  `make_file` and `verify_file`, and drops the output. The finish stores each
  value's `Laid`, the printed date included, and keeps the fonts used. The signing page shows area and lines from the server.
- [ ] **Step 4:** PASS. **Step 5:** Commit:
  `feat(api): refuse at the send what can't be completed`.

### Task 13: Downloads

**Files:** Create: `crates/signxline-api/src/download.rs`, `tests/download.rs`.
Modify: `documents.rs`, `routes.rs`, the matrix; 1.7's attachment code if merged.

- [ ] **Step 1: Failing tests:** the table of spec §7, cell by cell, before
  completion, completed, declined and voided; `certificate` in any case, absent
  = `false`; one document: `combined` without the certificate is byte-equal to
  that document's file; the archive's names for "a/b.pdf", two equal names and an
  empty name; `encrypt=true` refused; `Content-Transfer-Encoding: base64`;
  `Content-Disposition` as documented; the certificate in the document list only
  once completed; another account gets the same answer as for an unknown ID;
  a draft with a document that isn't converted: `ENVELOPE_IS_INCOMPLETE` for all
  three collections; each sealed download adds `downloaded` with the user; a busy worker for unsealed files never
  takes a completion's slot; an event from before completion delivers the
  originals even when sent afterwards, one of a completed envelope the sealed
  files.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. `Blobs::get` checks and returns a
  whole file; a limit on downloads at once keeps the memory bounded. **Step 4:** PASS. **Step 5:** Commit: `feat(api): completed downloads`.

### Task 14: Mails and the download page

**Files:** Create: `crates/signxline-signing/src/download.rs`,
`tests/download.rs`, `apps/signing-ui/src/screens/Download.vue`. Modify: the
done screen, `templates.rs`, `strings.ts`, e2e tests.

**Interfaces — Consumes:** Task 11's mails and links. **Produces:**
`/signing/d/{token}`,
`POST /signing/api/download/{open,code}`, `GET /signing/api/download`,
`GET /signing/api/download/files/{combined|own-copy|<documentId>}`.

- [ ] **Step 1: Failing tests:** who gets a mail (spec §8.1), each once, sent
  after the commit; `GET` on the link starts nothing; before the code, neither
  subject nor file names are in any answer; wrong codes lock as in Plan 1.5; the
  sender's link ends when their address changes, a recipient's with
  `link_version`, a session with `auth_version`; a completion session can't read
  `own-copy` and the reverse; `own-copy` has "In progress" on each page, and
  after a void or decline gives nothing, and after completion the sealed file; an
  embedded signer gets no such session; minute 21 and another envelope's document
  ID are refused on every file route; `downloaded` names the recipient; day 91: a page that says the link has
  ended; tokens in no log. Browser: 390×844, keyboard only, axe, size
  budget; the line breaks on the signing page equal those in the PDF.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS, also
  `make signing-ui-lint signing-ui-test`. **Step 5:** Commit:
  `feat(signing): completion mails and download page`.

### Task 15: Validators in CI, documents, and M1

**Files:** Create: `.github/workflows/validators.yml`. Modify: `Makefile`
(`test-validators`), `docs/compat/{decisions,matrix}.md`, SP1 design §10,
`README.md`, `NOTICE`, `examples/`.

- [ ] **Step 1:** `make test-validators` also runs on files made by a running
  server: each kind of file, B-B and B-T, and spec §10's list of files
  that must fail. veraPDF: certificate required, documents recorded.
- [ ] **Step 2:** The workflow: on changes of the crates involved and on `main`;
  read-only token, no secrets, actions pinned by commit.
- [ ] **Step 3:** M1 by one test: an SDK-shaped call creates and sends, the
  browser signs, `combined` passes both validators.
- [ ] **Step 4:** Write D-0160 to D-0168, the matrix, the amended SP1 design §10
  and the README: trusting the authority, the address of the revocation list, a
  timestamp authority, and what the seal doesn't protect against (spec §6.1).
- [ ] **Step 5:** Run every suite once. Open a sealed file in Adobe Reader and
  another reader, by hand, and note what each says.
- [ ] **Step 6:** Commit: `docs: completion and evidence`. Open the pull request
  with `Closes #8`, the licences of new dependencies, and the review rounds.
