# #116 — Images, Merged Cells, and List, RadioGroup and Note Fields in HTML Sources: Implementation Plan

> **For whoever implements this:** work task by task, in order. Each task is
> one commit with its tests, written before the code. All of it is one pull
> request, which says `Closes #116`.

**Goal:** the five things Plan 2.4 refuses in
`documents[].htmlDefinition.source` (pictures, `colspan`, `rowspan`, and the
`list`, `radioGroup` and `note` fields) work in both views that come from the
one layout (D-0240): the PDF of record and the reflowed view of the signing
page.

**Spec:** `docs/superpowers/specs/2027-01-01-signxline-116-responsive-sources-design.md`.
"§n" below refers to it. The spec wins where this plan and it differ.

**Architecture:** the resolved document of `signxline-templates` gains an
`image` block, cell spans and three spot kinds. The HTML reader
(`html_source.rs`), the page layout (`page.rs`, `draw.rs`), `reflow_tree`
and `html(&Filled)` learn them. `signxline-api`'s `html_intake` turns the new
spots into tabs and stores version 2 only for documents that use a new part.
`signxline-signing` serves pictures from the stored document, and the
signing app draws the new nodes.

**Tech stack:** Rust (krilla for the PDF, the `image` crate with its `png`,
`jpeg` and `gif` features, whose decoders are already in `Cargo.lock`), Vue 3
and vitest for the signing app. No new package in `Cargo.lock`.

## Global constraints

- Clean room: only the public pages and the pinned spec and examples named in
  the spec's Sources line.
- A document without a new part is stored as version 1, byte for byte as
  before.
- Sender picture bytes never reach the PDF, the store or a browser as they
  came: only what `picture::read_data_url` wrote again.
- Every refusal names what it refuses and where, and has a test.
- After each task: `make lint`, the task's own tests, and
  `make signing-ui-lint signing-ui-test` when the signing app changed. Each
  guard is broken once on purpose to see its test fail. The full suites run
  on GitHub.

## Review focus

- §3.2 limits: the size checks come before decoding, and the room for
  decoded bytes is shared by all pictures of a document.
- §4 grid rules: holes, overlaps and spans past the last row are refused,
  and rows joined by a rowspan never split across pages.
- §5.2 radio groups: one tab for the group, one spot for each radio, in both
  the tag and the marker form.
- §6 the rolling-upgrade fence (question 2 of §10).

## Tasks

### Task 1: merged columns — built (f894692a, dff1fb0a)

`model.rs`, `page.rs`, `draw.rs`, `html_source.rs`, `html.rs`, `html_intake.rs`, signing app `tree.ts`/`Blocks.ts` (§4)

- [x] `Cell.colspan` 1 to 12; per-row column starts; rules stop inside a merged cell.
- [x] `TD`/`TH` tags carry `ColSpan`; stored version 2 when a cell is merged.

### Task 2: merged rows — built (4563f74d, a464b248)

- [x] Grid placement like a browser's; hole, overlap and span past the last row refused, naming the row.
- [x] Rows joined by a rowspan are laid out and paged as one group; a group taller than a page is refused.
- [x] `RowSpan` tag; `rowspan` in `html()`, the reflowed tree and the signing app.

### Task 3: list fields — built (9b61659b)

`<select data-ds-type="list">` and `listTabs` markers (§5.1)

- [x] Options 1 to 100, texts 1 to 100 characters, at most one selected; `optgroup` refused.
- [x] `list_items` kept across the render worker; `listTabs` answered by `GET …/tabs`.

### Task 4: note fields — built (e211f094)

(§5.3)

- [x] Text from `value` or the element's text, not both; `required`, `readonly`, `maxlength` refused by name.
- [x] Shown to its own signer in the reflowed view; no underline in the PDF.

### Task 5: radio groups — built (c5a0ae6a, 0a498d00)

(§5.2)

- [x] `<input type="radio" data-ds-type="radioGroup">` tags: one group per recipient, unique values, one checked.
- [x] `{{"groupName": …, "value": …}}` markers for the request's `radioGroupTabs`; a missing value named.
- [x] One field for the group in the reflowed view, each radio at its own spot.

### Task 6: pictures — built (6c477297, c5c739c6)

`picture.rs`, reader, layout, `draw.rs` (§3.1, §3.2)

- [x] `data:` PNG, JPEG or GIF; limits checked on the header first; rewritten as PNG or JPEG.
- [x] An `image` block: shrunk to its column and page, tagged `Figure` with `alt`, or an artifact without one.

### Task 7: pictures in the reflowed view — built (52330b09)

`signxline-signing` `reflow.rs`, signing app (§3.3)

- [x] `GET /signing/api/sessions/{id}/documents/{doc}/reflow/images/{n}`: same access as the reflow fetch, fixed content type, `nosniff`, `no-store`.
- [x] The app draws `<img>` from that route and falls back to the pages for a node it can't read.

### Task 8: pictures in styles — built (24c67c0b)

(§3.4)

- [x] A declaration calling `url`, `image-set`, `cross-fade`, `element` or one of their variants is refused by name; quoted text and gradients aren't.

### Task 9: decisions, matrix and docs

`docs/compat/decisions.md`, `docs/compat/matrix.md`, `CHANGELOG.md` (§9)

- [x] Amend D-0241, D-0244, D-0246 and D-0249 as §9 says, or take a new block if the maintainer answers question 1 that way. (Amended in place; a new block if question 1 is answered that way.)
- [x] The matrix's responsive-signing row no longer lists the five refusals. CHANGELOG's Unreleased list names them.
- [x] A test already pins each old refusal's absence; check that none of the old messages is left in the code. (Checked: "images aren't kept" and "a merged cell would vanish" are gone.)

### Task 10: the rolling-upgrade fence

`crates/signxline-store/migrations/{sqlite,postgres}/NNNN_reflow_v2.sql` (§6)

- [x] The maintainer chose the fence (#116, answer 2): `0037_reflow_v2.sql`, `SELECT 1;` with `-- oldest-server: this`, number taken again at merge; changelog "Upgrade" line; D-0249 says why.
- [x] `scripts/check-migrations.sh upstream/main HEAD` passes.

### Task 11: end-to-end tests

(§8)

- [x] Signing: a list chosen and a radio selected through the reflowed view end as the same values in the completed PDF as through the pages (SQLite and PostgreSQL).
  Built as `complete::html_choices_land_on_their_spots` (API crate): the
  chosen item's text is drawn inside the list's spot, and the rendered page
  is dark in the middle of the chosen radio only. Both views send the same
  field ID and option (`reflow::radios_are_one_field_of_their_group`), so
  the finished PDF can't tell them apart; the test doesn't go through the
  signing pages.
- [x] API: the previews of `ResponsiveHtml_Post…Preview` with a picture write a `data:` URL of the rewritten bytes.
- [x] Example 038's `order_form.html` at the pinned commit stops only at its formula tabs.
  Built as `responsive::example_038_stops_only_at_its_formulas` and
  `previews_write_pictures_as_rewritten`. The real file at 079c5eb2 first
  stopped at "Spot l1q is too wide": a number field's usual 120 points don't
  fit a cell of its four-column table. A field without a `width` now narrows
  to the room on its line, down to 24 points, and its tab takes that width
  (D-0246 amended). Checked once by hand against the real file: created
  without the formula tabs, refused naming `formulaTabs` with them.
- [x] Signing app e2e: a list and a radio group work by keyboard in the reflowed view (`reflow.spec.ts`, "a drop-down and a radio group of an HTML source answer the keyboard"; run on the fork's Actions, browsers don't start on the Mac).

### Task 12: rebase, review rounds and the pull request

- [x] Rebase onto the current `upstream/main`; fix what the merge changes (596beb40, then c269ff16, no conflicts).
- [ ] Review rounds: security (the decoder and the route; decoder and route done 2027-01-01: Exif orientation is now applied, the route reads with the tree's access and answers a fixed content type), correctness (grid, paging; done 2027-01-01: `render::random_grids_keep_every_cell_and_each_joined_group_on_one_page` lays out 150 random grids of column and row spans, some with a header row, after paragraphs of random length, and checks that each cell is drawn once, the rows a cell spans share a page, and a header is drawn again on each page the rows reach; `render::random_spans_are_laid_out_or_refused` gives the layout 2,000 tables of any spans, fitting or not, and checks it never stops the process; no defect found), API behaviour (every field of `listTabs`, `radioGroupTabs`, `noteTabs` read, refused or documented; done 2027-01-01: `responsive::marker_items_are_judged_as_json_items` sends every field of the four definitions, three values each, on a marker item and on a PDF item, and the answers differ only where D-0246 says: the layout gives page, place and height, and a width must fit a line), the whole change (done 2027-01-01: a source's radio group and a request's sharing a name, two request groups of one name, a radio with two markers, two radios of one value and one group name for two recipients are each refused by name; the signing app's checks of spans (2 to 12), picture sizes (1 to 10,000) and `alt` (200 characters) match what the reader writes, and a size worked out from a picture's shape is brought back under 10,000; no defect found), then the round that breaks the code on purpose (part 1 done 2027-01-01: of nine breaks in the picture route, the signing tree's radios and the stored radio groups, three went unnoticed: a source radio's `checked`, `readonly` and `required` could be dropped on the way to the stored group. `responsive::radio_tags_keep_locked_and_required` now catches all three. Three more survivors remove a check that the next line repeats (the document's visibility, the group row's recipient, the radio among the field's options), so they change nothing; the code is kept as it is. Part 2 done 2027-01-01: of 19 breaks in the HTML reader's limits and the picture decoder, three went unnoticed: the 64 MiB of decoded pixels and the 8 MiB of rewritten bytes were checked per picture only, never for the whole source, and a radio's value of more than 100 characters. A 99 KB PNG of repeated noise rows grows past 8 MiB once written again, so that limit is reachable. `html_source::pictures_of_a_source_share_their_limits` and a case in `radio_fields` now catch all three. Of 14 breaks in the signing app's checks of the tree, four went unnoticed (a picture's text over 200 characters, a picture with an alignment, a span that isn't a whole number, an option that isn't text); five cases in `ReflowView.test.ts` now catch them. Survivors kept: the decoder's side limit and the size check after it repeat each other (removing both is caught), and two checks that a decoded picture has the size its header gave and isn't empty, which the decoder already ensures).
- [ ] Pull request with `Closes #116`: the choices of §9, every refusal by name, the known limits, and which model wrote and reviewed the code.
