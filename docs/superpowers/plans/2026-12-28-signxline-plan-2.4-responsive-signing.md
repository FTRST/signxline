# Plan 2.4 Responsive Signing Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A signer on a phone signs a document whose text reflows to the screen, with each field in its line. Documents sent with `documents[].htmlDefinition.source` HTML, and those copied from a template's HTML document, get the reflowed view. The four envelope `htmlDefinitions` operations answer.

**Architecture:** The HTML is read, in the render worker child, into the template format's resolved document (`Filled`) and laid out by `signxline-templates` when the document is created or replaced. The row is stored in the shape of a converted document: the HTML as its source, the PDF as its bytes. Its tabs take their places from the same layout, and the resolved document with its placed spots goes in a column of its own. The signing app fetches a document's tree when it opens that document and renders it with Vue components, never as markup. The PDF, the tabs, the reflowed text and the previews all come from one layout.

**Tech Stack:** Rust; `signxline-templates` (+ `html5ever`, MIT/Apache-2.0), `signxline-store` (SQLite and PostgreSQL), `signxline-api` (intake, render worker protocol, operations), `signxline-signing`, `apps/signxline` (worker child); Vue 3 + Playwright in `apps/signing-ui`; `api/operations.yaml` → `make api`.

**Spec:** [2026-12-27-signxline-plan-2.4-responsive-signing-design.md](../specs/2026-12-27-signxline-plan-2.4-responsive-signing-design.md) — Agreed; §12 the maintainer's answers, §13 the full-spec pass (storage, store queries, operations, order of work).

## Global Constraints

- The spec's §3 to §9 and §13 hold word for word. Their tables and numbers aren't repeated here.
- The server process never parses a stranger's HTML: reading and layout run in the render worker child with the limits of spec §4.2.
- Sender HTML never reaches the signing page as markup: no `v-html`; the previews' HTML is written by `signxline-templates`, every text escaped.
- Both drivers change together, with a `storetest` case for every new or changed method; store changes run on SQLite and PostgreSQL.
- The migration's first line is `-- oldest-server: this` (spec §13.1); its number is taken at merge time, the next free number after `upstream/main`. The resolved-document columns are this plan's migration only (D-0249).
- Every refusal is 400 naming the field, tag, attribute, kind or limit; nothing a signer would read is dropped without a word.
- Clean room: public DocuSign docs, the pinned MIT swagger and MIT examples only. No DocuSign account is observed.
- One new dependency (`html5ever` and what it pulls), named in the pull request with its licences; `git diff Cargo.lock` checked.
- Commits are signed off (`git commit -s`). One pull request, `Closes #14`, opened only after Plan 2.1 (#112) merges and Task 10's test passes.
- Full suites run on GitHub (AGENTS.md "Where tests run"); locally `make lint`, the tests of what changed (store tests on both databases), `make api-check` when `api/` changed, the signing app's unit tests, size and e2e when it changed.

## Review Focus

1. No sender HTML runs or renders as markup in the signing page; a preview's HTML holds only the fixed tags (Tasks 3, 8, 9).
2. Nothing the sender wrote is dropped silently: every tag of DocuSign's allowed list is kept or refused as spec §4 says; `sub`, `sup`, `s`, `strike`, `del`, `details`, `summary`, inline `display: none` and `visibility: hidden` refused (Task 4).
3. One layout: the PDF's tab places, the reflowed fields and the previews come from the same `Filled`; a value typed in the reflowed view is on the finished PDF at its spot (Tasks 5, 6, 9).
4. A replace by bytes clears the reflow; a moved tab shows pages; an old row reads as today (Tasks 2, 6, 8).
5. The 150 KB budget and the 5 s target hold with `ReflowView` (Task 9).
6. The four operations: shapes, 404 for what the caller can't see, `source` in a preview body refused (Task 7).

---

### Task 1: The migration

**Files:**
- Create: `crates/signxline-store/migrations/sqlite/<next>_reflow.sql`, `crates/signxline-store/migrations/postgres/<next>_reflow.sql` (now `0029_reflow.sql`, after Plan 2.1's `0027_templates.sql` and Plan 3.2's `0028_rights.sql` merged; renumbered again at merge time if another migration lands first)
- Modify: `CHANGELOG.md` ("Upgrade"), `crates/signxline-store/src/storetest/` (migration cases)
- Test: storetest cases in `crates/signxline-store/src/storetest/`

**Interfaces — Produces:**
- `document.reflow_kind` (`html` or `template`, nullable), `document.reflow_document` (BLOB / BYTEA, NULL exactly when `reflow_kind` is), `document.reflow_max_screen_width` (1 to 10000), `document.reflow_toggle`, `document.reflow_header_label`, `document.reflow_remove_empty_tags` — spec §13.1

- [x] **Step 1: Failing tests.** Store tests: an existing document reads NULL in every new column; a kind outside the two is refused; a kind without a document and a document without a kind are refused; width 0 and 10001 refused, 1 and 10000 taken.
- [x] **Step 2:** `cargo test -p signxline-store --features storetest` — FAIL. As built, the cases are `reflow_columns_checked` in `crates/signxline-store/tests/{sqlite,postgres}.rs` (raw SQL against the CHECKs, like `preparation_error_pair_checked`); breaking the pair CHECK fails them on both databases.
- [x] **Step 3:** Write the migration in both drivers, first line `-- oldest-server: this`, the pair CHECK in the `ADD COLUMN` (precedent `0016_notice.sql`). Run the cases on SQLite and on PostgreSQL (throwaway Docker database, `SIGNXLINE_TEST_PG_URL`); no case says skipped.
- [x] **Step 4:** Changelog "Upgrade": all servers stop for this migration; an older server that replaced an HTML-source document would leave its reflow beside the new bytes.
- [x] **Step 5:** PASS; `scripts/check-migrations.sh upstream/main HEAD` after the commit. Commit: `feat(store): columns for a document's reflowed source (Plan 2.4)`.

### Task 2: The store — the reflow on a document row

**Files:**
- Modify: `crates/signxline-store/src/envelopes.rs` (`DocumentRow`, new `ReflowSettings`, `StoredReflow`), `src/lib.rs` (`Tx::document_reflow`), `src/sqlite/mod.rs`, `src/postgres/mod.rs`
- Modify: `crates/signxline-api/tests/common/mod.rs` (`FaultTx` forward), every `DocumentRow { .. }` literal the compiler reports
- Test: `crates/signxline-store/src/storetest/` (new cases)

**Interfaces — Produces:**
- `DocumentRow.reflow: Option<DocumentReflow>`, `DocumentReflow { settings: ReflowSettings, document: Option<Vec<u8>> }` (`None` when listed, required on writes); `ReflowSettings { kind: ReflowKind, max_screen_width: Option<u16>, toggle: Option<bool>, header_label: Option<String>, remove_empty_tags: Option<String> }`; `enum ReflowKind { Html, Template }`
- `insert_document` and `replace_document` write the reflow (the resolved document in `DocumentReflow.document`) or clear it; `replace_document` writes the source too; `replace_document` and `delete_document` return `Option<Vec<BlobMeta>>` with the old source's meta after the blob's; `purge_draft` takes the sources' blobs; `documents` reads the settings, never `reflow_document`
- `Tx::document_reflow(account, viewer, envelope, document) -> Result<Option<StoredReflow>, StoreError>` under `VISIBLE`; `StoredReflow { settings: ReflowSettings, document: Vec<u8> }`

- [x] **Step 1: Failing tests.** Round trip of each setting; a replace by a row without reflow clears all six columns; another account, a hidden envelope and a missing document read `None`; `store_converted_document` refuses an HTML-source row (its source is set); `documents` doesn't carry the resolved document.
- [x] **Step 2:** FAIL; implement both drivers together; the SQL that embeds `{VISIBLE}` built with `format!`. As built, the cases are `reflow_round_trip`, `reflow_replaced_and_deleted` and `purge_takes_source_blobs` in `src/storetest/reflow.rs`; the old-schema test helper `transform_drafts` seeds its documents with raw SQL, as a server of that schema wrote them.
- [x] **Step 3:** PASS on SQLite and PostgreSQL; `cargo check --workspace --all-targets`; `make lint`. Commit: `feat(store): a document's reflow settings and resolved document (Plan 2.4)`.

### Task 3: The model and its HTML

**Files:**
- Modify: `crates/signxline-templates/src/model.rs` (`SpotKind::Number`), `src/parse.rs`, `src/schema.rs` (a native template refuses `number`), `src/lib.rs`
- Create: `crates/signxline-templates/src/html.rs` (`html(&Filled)`), `src/tree.rs` (`reflow_tree`)
- Test: `crates/signxline-templates/tests/html.rs`, `tests/tree.rs`

**Interfaces — Produces:**
- `pub fn html(filled: &Filled) -> Result<String, RenderError>`: headings, paragraphs, lists, tables, marks, line breaks and rules as fixed tags; each spot as `<span data-ds-type=… data-tab-label=…>` with its label; every text escaped; the same input gives the same bytes
- `pub fn reflow_tree(filled: &Filled, field: impl Fn(&Spot) -> Option<String>) -> Option<serde_json::Value>`: spec §6's `blocks` array, spots replaced by `{"field": id}`; a spot without a field, or a malformed block, gives `None` (the caller shows pages)
- `SpotKind::Number` in the resolved document; `parse` and the schema refuse it in a native template

- [x] **Step 1: Failing tests.** Every block, mark and spot kind in the HTML and the tree; `<`, `&`, quotes in text and labels escaped; a native template with `number` refused; `render` places a `number` spot.
- [x] **Step 2:** FAIL; implement; PASS (`cargo test -p signxline-templates`). Commit: `feat(templates): the resolved document as HTML and as a reflow tree (Plan 2.4)`.

### Task 4: The HTML reader

**Files:**
- Modify: `Cargo.toml` (workspace dependency `html5ever`), `crates/signxline-templates/Cargo.toml`, `src/lib.rs`, `src/problem.rs` (codes)
- Create: `crates/signxline-templates/src/html_source.rs`
- Test: `crates/signxline-templates/tests/html_source.rs`, fixtures under `tests/files/html/`

**Interfaces — Produces:**
- `pub fn read_html(source: &str, settings: &HtmlSettings, recipients: &[HtmlRecipient], tabs: &[MarkerTab]) -> Result<HtmlDocument, Problems>`
- `HtmlSettings { title, language, page, remove_empty_tags }`, `HtmlRecipient { id, role_name, signer }`, `MarkerTab { kind, recipient_id, tab_label, anchor, label, required, width }`, `REMOVABLE` (the tags `removeEmptyTags` may name)
- `HtmlDocument { filled: Filled, tabs: Vec<HtmlTab>, ignored: BTreeSet<String> }`; `HtmlTab { spot, kind, recipient_id, marker: Option<usize>, input: TabInput }`: for a tag, `input` holds `tabLabel`, `tooltip`, `required`, `value`, `selected`, `locked`, `maxLength` as given, for the tab rules to judge (Task 6); for a marker, `marker` is the index of the request tab, which keeps its own fields and loses its position (spec §4.3)
- every refusal a `Problem` naming the tag, attribute, style property, kind, marker or limit (spec §4, §4.1, §4.2); ignored items (`<style>`, `meta`, `title`, `class`, `id`, other `data-*`) returned in a list for the log

- [x] **Step 1: Failing tests.** One case per tag of DocuSign's allowed list (kept as which block or mark, or refused); `sub`, `sup`, `s`, `strike`, `del`, `details`, `summary`, form controls, `img`, `script`, `svg`, `iframe`; `colspan`/`rowspan` ≠ 1; inline `display: none` and `visibility: hidden` refused, other declarations dropped; `<style>` ignored and listed; spot attributes (role, ID, both → 400, neither with one signer and with two); `name` absent → generated label; `disabled`, `pattern`, conditional and shared attributes refused; `<ds-signature …/>` with text after it; `removeEmptyTags`; markers with no tab, two tabs, a tab without marker (with an `anchorString` message); each limit of §4.2 just under and just over.
- [x] **Step 2:** FAIL; implement with `html5ever`; PASS. Also: the parser is fed 1 KiB at a time and stopped past 20,000 nodes or 128 deep (2 MiB of nested tags took minutes), and a test that every read document lays out (`render`). Details the code settled: spec §4.3.
- [x] **Step 3:** `make deny`; licences of the new packages against CLEAN_ROOM.md. Commit: `feat(templates): read an HTML source into the resolved document (Plan 2.4)`.

### Task 5: The render worker — reading and laying out HTML

**Files:**
- Modify: `crates/signxline-api/src/render.rs` (`HtmlJob`, `HtmlLaid`, `HtmlRead`, `html_too_large`, `Renderer::read_html`), `crates/signxline-api/Cargo.toml`, `apps/signxline/src/render/{convert.rs,child.rs,pool.rs,mod.rs}`, `apps/signxline/Cargo.toml`, `crates/signxline-api/tests/common/renderer.rs` (`LocalRenderer`), `crates/signxline-signing/Cargo.toml` (dev: it compiles the same renderer), `crates/signxline-templates/src/{html_source.rs,draw.rs,problem.rs,lib.rs}` (serde for the wire)
- Create: `apps/signxline/src/render/html.rs`
- Test: `apps/signxline/tests/render_html.rs`, `apps/signxline/tests/render_pool.rs`

**Interfaces — Produces:**
- `Renderer::read_html(&HtmlJob) -> Result<HtmlRead, RenderError>`; `HtmlRead::{Laid(HtmlLaid { document: HtmlDocument, rendered: Rendered }), Refused(Problems)}`; caller scopes `for_account`
- `convert::read_html(&HtmlJob, &Fonts) -> HtmlRead` (child and `LocalRenderer`)
- caps `html::HTML_REPLY_CAP` (32 MiB), `html::HTML_PDF_CAP` (64 MiB); over a cap → `TooLarge`, child ended

- [x] **Step 1: Failing tests.** In this process: laid out with every tab placed; refused tag, not UTF-8, over 2 MiB, at 2 MiB read; a tab's wire fields. Through the child (Linux): same answer as in this process; unknown header field ends it. Through the pool (Linux): `NoAccount` without an account; laid and refused; over 2 MiB starts no child; reply over its cap → `TooLarge`; a killed child → `Crashed`.
- [x] **Step 2:** implement; PASS. Commit: `feat(render): read and lay out HTML sources in the worker child (Plan 2.4)`. One request instead of two calls: spec §13.4 item 5.

### Task 6: Intake — `htmlDefinition` on documents

**Files:**
- Modify: `crates/signxline-api/src/{intake.rs,envelopes.rs,documents.rs,write.rs,tabs.rs,names.rs,contract_names.rs,error.rs}`
- Modify: `docs/compat/matrix.md` (the row "Ignored envelope and document options" loses `htmlDefinition`; new rows of spec §8), `docs/compat/decisions.md` (D-0240 to D-0249)
- Test: new `crates/signxline-api/tests/responsive.rs`; `tests/intake.rs`, `tests/complete.rs`

**Interfaces — Produces:**
- `documents[].htmlDefinition` read on `Envelopes_PostEnvelopes`, `Documents_PutDocuments` and a draft's documents, as spec §3's table says; `source: "document"` with bytes ignored and logged
- an HTML document read and laid out in the worker, stored as converted (source `html`, bytes the PDF), its tabs placed from the layout, its resolved document and settings in the row
- `Documents_PutDocument` (bytes) replaces it with an ordinary document

- [x] **Step 1: Failing tests.** Each row of spec §3's table; tabs from tags and from markers with their page and place; a 400 per refused field, tag, attribute and kind; HTML together with bytes; `source: "document"` with and without bytes; `GET …/documents/{id}` gives the PDF; replace by bytes clears; send and completion put each value at its spot on the finished PDF; an HTML document sent as `.html` bytes still goes to Gotenberg.
- [x] **Step 2:** FAIL; implement; PASS on SQLite and PostgreSQL. Commit: `feat(api): accept htmlDefinition sources on documents (Plan 2.4)`.
- Progress: the field checks of spec §3 are built (`html_definition.rs`, `DocumentInput.html_definition`, `DocumentSpec.html`, `receive` resolving `source: "document"` against the bytes; `tests/responsive.rs`). Envelope create reads each HTML source in the worker (`html_intake.rs`: `take_marker_tabs`, `read_sources`), stores it as converted with its reflow, places tag and marker tabs through the tab rules, and a create-and-send prepares the laid-out PDF (spec §13.4 item 6 lists the choices). `Documents_PutDocuments` (a draft's documents) reads them too (`read_source`/`place_source`; spec §13.4 item 6, "a draft's documents"). Completion draws each value inside its spot on the finished PDF (`tests/complete.rs` `html_values_land_on_their_spots`, both databases); the matrix row "Documents from HTML" and decisions D-0240 to D-0249 are written (D-0243 to D-0245 marked as planned). Task 6 is done.

### Task 7: The four `htmlDefinitions` operations

**Files:**
- Modify: `api/operations.yaml` (four entries, spec §13.3), `api/esignature.yaml` (`make api`), `crates/signxline-api/src/{routes.rs,names.rs,contract_names.rs}`, new `crates/signxline-api/src/responsive.rs`
- Modify: `crates/signxline-api/tests/http.rs` (route count), `apps/signxline/tests/isolation.rs` (an arm per operation)
- Test: `crates/signxline-api/tests/responsive.rs`

**Interfaces — Produces:**
- the four operations of spec §5 with `getEnvelope`'s access; previews written in the server process from the stored resolved document with the body's overrides (no sender HTML parsed)

- [x] **Step 1: Failing tests.** Shapes of each answer; draft and sent; hidden envelope or document → 404; preview overrides; `source` in a preview body → 400; `""` and `{}` for a document without a reflow; a `template` kind (written by the store test helper) gives the generated HTML; `make api-check`.
- [x] **Step 2:** FAIL; implement; PASS. Commit: `feat(api): the envelope htmlDefinitions operations (Plan 2.4)`.
- Progress: done. `responsive.rs` (four handlers), `html_definition::check_preview`, `html_intake::stored_filled`, `signxline_templates::preview`; previews are written from the stored resolved document in the server process, no worker (spec §5, "Settled in Task 7"); D-0243 is marked built and the matrix has a "Responsive HTML" row. `tests/responsive.rs` 17, 10 breaks caught.

### Task 8: The signing API — the tree per document

**Files:**
- Modify: `crates/signxline-signing/src/{content.rs,routes.rs}`
- Test: `crates/signxline-signing/tests/content.rs`

**Interfaces — Produces:**
- the content answer marks each document that has a reflow, with `maxScreenWidth`, `toggle` and `headerLabel`
- `GET /signing/api/sessions/{id}/documents/{doc}/reflow` → `{"reflow": {"blocks": …}}` with the field IDs `fields` carries; a document whose tabs moved from their spots has no reflow

- [x] **Step 1: Failing tests.** The tree's field IDs match `fields`; another signer's spots come as `{"other": "<kind>"}` (the session holds only the signer's own tabs, spec §6 "Settled in Task 8"); a document the signer can't see → 404; a moved or added tab → 404; a document without one → 404; before the fields step → `wrong_step`.
- [x] **Step 2:** FAIL; implement; PASS. Commit: `feat(signing): serve a document's reflow tree (Plan 2.4)`. Built in `crates/signxline-signing/src/reflow.rs` and `tests/reflow.rs` (both databases); `signxline_templates::reflow_tree` now takes a closure that gives the inline node.

### Task 9: The signing app — the reflowed view

**Files:**
- Create: `apps/signing-ui/src/screens/ReflowView.vue`, `apps/signing-ui/src/reflow/` (block and inline components), tests beside them, `apps/signing-ui/e2e/reflow.spec.ts`
- Modify: `apps/signing-ui/src/{api.ts,session.ts,strings.ts}`, `src/screens/Documents.vue`, `src/parts/ModeSwitch.vue`, `e2e/a11y.spec.ts`, `e2e/budget.mjs` if a lazy part needs naming

**Interfaces — Produces:**
- `ReflowView`, a lazy part; the view chosen by width and `maxScreenWidth`; the mode switch shows the other view when `toggle` is true; one field store across views

- Progress: part 1 built (spec §6, "Settled in Task 9, part 1"): `ReflowView.vue`, `src/reflow/{Blocks.ts,tree.ts}`, `api.ts` (`reflowTree`, `ReflowSettings`), `PageView.vue` draws the text in place of a document's pages with a switch per document; `ReflowView.test.ts` 14 cases, 12 breaks caught. Part 2: the tree carries `language` (text marked with `lang`/`dir`), `e2e/reflow.spec.ts` (signed to the end at 390×844, one value across views, axe at 320 px en/de/he light and dark; Linux CI only; first CI run found the Hebrew signature under the sticky action bar, so the audit scrolls to the end). Part 3: `make signing-ui-speed` measures the sample as text too (`?text`, `e2e/sample/{TextSample.vue,tree.json}`): page 3,772 ms, text 3,049 ms on the M4 Max. Task 9 done once CI's Signing UI passes.
- [x] **Step 1: Failing tests.** Unit: each block and inline component, text never as markup, the choice of view, the toggle hidden when false, Next and Finish. E2E: an HTML envelope signed to the end at 390×844; one value across views; axe at 320 px in English, German and Hebrew, light and dark.
- [x] **Step 2:** FAIL; implement; PASS; `make signing-ui-lint signing-ui-test signing-ui-size`, the e2e and `make signing-ui-speed` with a reflowed sample. Commit: `feat(signing-ui): the reflowed view (Plan 2.4)`.

### Task 10: Template side (after Plan 2.1 merges)

**Files:**
- Modify: after rebasing onto `upstream/main` with Plan 2.1 and Plan 3.2 (#117): `document_reflow` takes `kind: EnvelopeKind`; the template creates read `htmlDefinition` through Task 6's intake; copies keep the reflow with the spots' recipient IDs mapped as the copied tabs are, a left-out role's spots dropped (spec §7, §12.1); the migration renumbered to the next free number (probably `0029`)
- Test: `crates/signxline-api/tests/responsive.rs` (or `apps/signxline/tests/`)

**Interfaces — Produces:**
- a template's HTML document copied into an envelope with its own resolved document (spec §7, §13.1)

- [x] **Step 1: Failing test.** `Templates_PostTemplates` with an `htmlDefinition` document → `Envelopes_PostEnvelopes` with its `templateId` → the signer's reflow tree and a signed finish; the template edited afterwards changes nothing in the envelope. Then two `compositeTemplates` items whose signers both have `recipientId` 1: each signer's tree holds only their own fields (spec §12.1, item 3).
- [x] **Step 2:** FAIL; implement; PASS on both databases. Commit: `feat(api): template documents keep their reflow (Plan 2.4)`.

**Progress:** done. The tests are in `crates/signxline-signing/tests/reflow.rs` (`a_template_copy_keeps_its_tree`, `a_left_out_role_shows_as_text`, `composite_signers_see_their_own_fields`) and `crates/signxline-api/tests/bulk_send.rs` (`an_html_document_is_copied_with_its_reflow`). Spec §7, "Settled in Task 10", gives the choices.

### Task 11: Docs, follow-up and review rounds

**Files:**
- Modify: `docs/compat/matrix.md`, `docs/compat/decisions.md`, `CHANGELOG.md`, the spec (as built)

- [x] **Step 1:** Matrix rows and decisions as built; the spec updated where the code settled something. Done: matrix, D-0244/D-0247 status, README status line and CHANGELOG "Added" entry.
- [x] **Step 2:** The follow-up issue (images, merged cells, `list`, `radioGroup`, `note`): posted as #116 on 2026-12-29.
- [x] **Step 3:** Review rounds of the workflow skill (security; correctness and concurrency; API behaviour; conversion, operations and docs; the whole change with deliberate breaks). Fix and replay.
- [x] **Step 4:** Push the branch for the full CI; the pull request text shown to the user before it is opened.
