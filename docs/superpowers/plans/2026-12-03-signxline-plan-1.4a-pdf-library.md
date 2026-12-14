# Plan 1.4a — PDF Engine Library Implementation Plan

> **For whoever implements this:** work task by task, in order. Each task is
> one commit. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** the crate `crates/signxline-pdf`, which:
- opens PDFs, including damaged ones, without panicking
- measures and renders pages
- extracts text with positions and finds anchor strings
- reads AcroForm fields and removes them
- stamps a line of text on every page
- is tested on a corpus of more than 200 files and fuzzed in CI

**Architecture:** one crate with no dependency on another signxline crate.
hayro does all the reading, lopdf does the two operations that write a file.
Neither crate's types appear in the public API (spec §3).

**Tech Stack:** Rust 1.98.0, edition 2024, MSRV 1.94; `hayro`,
`hayro-interpret` and `hayro-syntax` 0.9, `hayro-font` 0.5, `lopdf` 0.47
(no default features), `thiserror` 2. Tests only: `png` 0.18, `sha2` 0.11.
Fuzzing only: `libfuzzer-sys` 0.4 and a pinned nightly toolchain.

**Spec:** `docs/superpowers/specs/2026-12-03-signxline-plan-1.4-pdf-engine-design.md`.
"Spec §n" below refers to it. The spec wins where this plan and it differ.

**Prior code:** `spikes/anchors` and `spikes/incremental` are throwaway
proofs under our own licence. Their code may be reused, but each rule the
spec adds needs its own test.

## Global Constraints

- The licence rule of `CLEAN_ROOM.md` applies to every dependency. A licence
  that `deny.toml` doesn't list stops the task. The list isn't extended.
- No AGPL or GPL PDF code is read or used: iText, MuPDF, Ghostscript,
  Poppler.
- No third-party PDF is committed. Test files are built in code or fetched.
- Positions are `f64` points in the displayed page frame (spec §5). Page
  numbers start at 1.
- No error or log line contains text from a document.
- No `unsafe` code in the crate: `#![forbid(unsafe_code)]`.
- Tests in `tests/` see only the public API. A test that needs a
  `pub(crate)` item is a unit test in `src/`, marked *(unit)* below. Unit
  tests reach the PDF builder with `#[cfg(test)] #[path =
  "../tests/common/mod.rs"] mod common;`, so the builder uses only lopdf and
  has `#![allow(dead_code)]`.
- A field or function is added in the task that first uses it outside
  tests, or carries `#[expect(dead_code)]` until then, because `make lint`
  turns warnings into errors.
- Each task runs all the crate's tests: `cargo test -p signxline-pdf`.
- Every commit is signed off. Before each one, `make lint`, `make deny` and
  `make test` pass.

## Review Focus

1. **A missing anchor that goes unnoticed.** Reaching a limit must be an
   error, never a shorter result. Tasks 3 and 5 add
   `glyph_limit_is_an_error` and `anchor_after_many_glyphs_is_found`.
2. **An anchor with another font's ascent.** Task 4 adds
   `fonts_sharing_a_replacement_use_ink_top`.
3. **Matches the sender can't explain,** across lines or table columns. Task
   5 adds `no_match_across_lines` and `no_match_across_columns`.
4. **Rotated pages with an offset crop box.** Every operation that takes or
   returns a position is tested on all four rotations (Tasks 2, 3, 7, 8).
5. **A panic inside a dependency.** It becomes `Internal`, and no corpus
   file may cause one (Tasks 1 and 9).

## Shared fixture: the offset page

Several tasks use one page in four rotations. `MediaBox` is `0 0 700 900` and
`CropBox` is `50 60 662 852`, so the visible box is 612 × 792. Text is drawn
with its baseline origin at user-space (150, 700). The expected displayed
origin follows from the table in spec §5:

| `/Rotate` | Displayed size | Origin (x, y) |
|---|---|---|
| 0 | 612 × 792 | (100, 152) |
| 90 | 792 × 612 | (640, 100) |
| 180 | 612 × 792 | (512, 640) |
| 270 | 792 × 612 | (152, 512) |

---

### Task 1: Crate, errors and opening

**Files:**
- Modify: `Cargo.toml` (workspace member; the new crates in
  `[workspace.dependencies]`), `Cargo.lock`, `NOTICE` (the fonts bundled
  with hayro)
- Create: `crates/signxline-pdf/Cargo.toml`, `src/lib.rs`, `src/error.rs`,
  `src/document.rs`
- Test: `crates/signxline-pdf/tests/common/mod.rs`, `tests/open.rs`

**Interfaces:**
- `PdfError` with the variants of spec §3.3
- `Document::open(bytes: Vec<u8>) -> Result<Document, PdfError>`
- `pub(crate) fn guarded<T>(f: impl FnOnce() -> Result<T, PdfError>) -> Result<T, PdfError>`,
  which turns a panic into `Internal`. Every public method goes through it.
- `tests/common`: a builder on lopdf that makes a PDF from page boxes,
  rotation, fonts and content streams, with the choice of a classic table or
  object streams

- [ ] **Step 1: Write failing tests.**
  - `opens_a_minimal_pdf`
  - `opens_object_stream_pdf`
  - `empty_and_garbage_are_malformed`: `b""`, `b"hello"`, and `%PDF-1.7`
    with nothing after it
  - `opens_with_a_broken_startxref`: the number replaced by 9999999
  - `no_pages_is_an_error`
  - `password_required`: encrypted by lopdf with user password `x`
  - `opens_with_empty_user_password`: only an owner password is set
  - `unsupported_encryption`: an `/Encrypt` dictionary with `/V 9`
  - `encrypted_file_without_a_trailer_is_refused`,
    `encrypt_entry_that_leads_nowhere_is_refused`,
    `public_key_encryption_without_a_trailer_is_refused`,
    `aes_encryption_opens_only_with_a_known_filter` and
    `plain_file_with_the_name_standard_opens` (spec §4)
  - `panic_becomes_internal` *(unit)*: calls `guarded`
  - `errors_hold_no_document_text`: a garbage file containing `SECRET`;
    neither `Display` nor `Debug` of the error has it
  - `no_signxline_dependency`: `Cargo.toml`, read with `include_str!`, has
    no `signxline-` outside the package name
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement. `DecryptionError::PasswordProtected` maps to
  `PasswordRequired`, the other decryption errors to `UnsupportedEncryption`.
- [ ] **Step 4:** Run the tests again. Expected: PASS. Run `make deny`.
  Expected: PASS with an unchanged `deny.toml`.
- [ ] **Step 5: Commit** `feat(pdf): signxline-pdf crate that opens PDFs`

### Task 2: Page geometry

**Files:**
- Create: `src/geometry.rs`; modify `src/document.rs`
- Test: `tests/geometry.rs`, unit tests in `src/geometry.rs`

**Interfaces:**
- `Point`, `Rect`, `PageInfo`, `Document::pages()`
- `pub(crate) struct Frame` with `to_displayed(Point) -> Point`,
  `to_user(Point) -> Point` and `rect_to_displayed(...) -> Rect`. Tasks 3, 7
  and 8 use it, so there is one mapping.

- [ ] **Step 1: Write failing tests.**
  - `offset_page_maps_in_all_rotations` *(unit)*: the table above, to 0.001
  - `to_user_inverts_to_displayed` *(unit)*: five points in each rotation
  - `frame_agrees_with_hayro` *(unit)*: the same points through
    `initial_transform(true)`
  - `rotation_is_normalised`: `/Rotate` -90 and 450 become 270 and 90
  - `boxes_and_rotation_are_inherited`: they are set on the page tree only
  - `crop_box_is_cut_to_the_media_box`
  - `box_without_area_is_a4`: 595 × 842, to 1 point
  - `user_unit_is_ignored`: `/UserUnit 2` leaves the size unchanged
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement from the table in spec §5.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5: Commit** `feat(pdf): page sizes and the displayed page frame`

### Task 3: Glyph extraction

**Files:**
- Create: `src/text.rs`
- Test: `tests/text.rs`, unit tests in `src/text.rs`

**Interfaces:**
- `PageText`, `Glyph`, `Document::text()`
- `pub(crate) struct RawGlyph`: the text, the bounds, the displayed origin,
  the end of its advance, the em length, the writing direction, the glyph
  identifier's key, the character code, and the ascent (filled by Task 4)

- [ ] **Step 1: Write failing tests.** The first uses Helvetica at 12 points
  with `/sn1/` at (100, 700) on a 612 × 792 page. The `/` glyph's box is
  `0 -19 278 737`, so its width is 0.278 × 12 and its top is
  792 - 700 - 0.737 × 12.
  - `encrypted_text_is_decrypted`: the text of a file with an empty user
    password
  - `first_glyph_bounds`: x 100.0, y 83.156, width 3.336, height 9.072, to
    0.05
  - `offset_page_origins_in_all_rotations`: the raw origins match the table
    above, to 0.01 *(unit)*
  - `text_in_a_scaled_form`: a form with `/Matrix [2 0 0 2 0 0]`; the glyph
    is twice as wide
  - `hidden_text_is_extracted`: render modes 3 (invisible) and 7 (clip
    only), white fill, and a size of 0.5
  - `switched_off_layer_is_left_out`: an optional content group that is off
  - `type3_glyph_has_no_height`: its box sits on the baseline
  - `fill_and_stroke_is_one_glyph_each`: render mode 2
  - `same_text_filled_twice_is_kept`: two fills at one place give two runs.
    Task 5 removes the second match.
  - `stroke_after_other_text_is_kept`: a fill run, then a stroke run
    elsewhere
  - `annotation_text_is_left_out`: a widget with an appearance stream
  - `unmapped_glyph_is_replacement_character`: an Identity-H font without
    `ToUnicode`
  - `glyph_limit_is_an_error` *(unit)*: the limit is a parameter of the internal
    function; with a limit of 10, the 11th glyph gives `TooComplex`
  - `text_size_limit_is_an_error` *(unit)*: a `ToUnicode` entry that maps one code to
    100 characters, with a limit of 1,000 bytes and 11 glyphs
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement from spec §6.1 and §3.5. After the limit is
  reached, the device ignores further glyphs and the call returns the error.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5: Commit** `feat(pdf): text extraction with glyph positions`

### Task 4: Font ascent

When this plan was written, the approach of spec §6.2 had only been read from
hayro's source. This task proves it. **If it can't be made to work, stop after
Step 4:** every glyph keeps its ink top, the spec and D-0140 are changed to say
so, and that is the commit.

**Files:**
- Create: `src/ascent.rs`; modify `src/text.rs`
- Test: unit tests in `src/ascent.rs`

**Interfaces:**
- `pub(crate) struct FontIndex`:
  - `FontIndex::new(pdf) -> FontIndex`
  - `fn ascent(&mut self, key: u128, code: u32) -> Option<f64>`, in em,
    remembered per (key, code)

- [ ] **Step 1: Write failing tests.** Helvetica at 12 points, baseline at
  y 700 on a 612 × 792 page.
  - `descriptor_ascent_is_used`: `/Ascent 900` gives a top of
    792 - 700 - 10.8 = 81.2, to 0.05
  - `no_descriptor_uses_ink_top`: 83.156
  - `fonts_sharing_a_replacement_use_ink_top`: two fonts that aren't
    embedded, with ascents of 900 and 700, give 83.156 for both
  - `one_font_with_and_one_without_ascent_use_ink_top`
  - `equal_ascents_are_used`: two such fonts, both 900, give 81.2
  - `unusable_ascent_uses_ink_top`: 0, -200 and 2001
  - `composite_and_simple_fonts_together`: a Type 0 font with codes above
    255 next to Helvetica; no panic in a debug build
  - `type3_fonts_are_skipped`
  - `inline_font_dictionary_is_found`: in page resources, and in a form
    XObject's
  - `comparison_limit_falls_back`: with a limit of 1, later glyphs use the
    ink top and the call succeeds
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement from spec §6.2.
- [ ] **Step 4:** Run again. Expected: PASS. Then run it by hand on the
  fetched `World_Wide_Corp_lorem.pdf` (`bash spikes/fetch-fixtures.sh`). The
  Calibri-Bold `/sn1/` must report the descriptor's ascent. Write the values
  in the commit message.
- [ ] **Step 5: Commit** `feat(pdf): anchor tops from the font's ascent`

### Task 5: Anchor search

**Files:**
- Create: `src/anchor.rs`
- Test: unit tests in `src/anchor.rs`, `tests/anchors.rs`

**Interfaces:**
- `AnchorQuery` (with `AnchorQuery::new(text)` setting the defaults),
  `AnchorMatch`, `Document::find_anchors()`
- `pub(crate) fn search(glyphs: &[RawGlyph], query: &AnchorQuery) -> Vec<(usize, usize)>`,
  which returns the first and last glyph's index. It needs no PDF, so the
  rules are tested on plain glyph lists.

- [ ] **Step 1: Write failing tests.** The unit tests use a monospaced list:
  an em of 10 and an advance of 6.

  | Test | Document | Anchor and options | Matches |
  |---|---|---|---|
  | `case_insensitive_by_default` | `/SN1/` | `/sn1/` | 1 |
  | `case_sensitive` | `/SN1/` | `/sn1/`, case | 0 |
  | `one_extra_space_inside_a_word` | `Docu Sign` | `DocuSign` | 1 |
  | `three_extra_spaces_inside_a_word` | `Docu   Sign` | `DocuSign` | 0 |
  | `many_spaces_for_one` | `Docu   Sign` | `Docu Sign` | 1 |
  | `missing_space` | `DocuSign` | `Docu Sign` | 0 |
  | `exact_whitespace` | `Docu Sign` | `DocuSign`, no extra | 0 |
  | `tab_equals_space` | `Docu⇥Sign` | `Docu Sign`, no extra | 1 |
  | `no_break_space_equals_space` | `Docu`, U+00A0, `Sign` | `Docu Sign`, no extra | 1 |
  | `anchor_is_trimmed` | `x /sn1/ y` | `␠/sn1/␠` | 1, on `/` and `/` |
  | `blank_anchor` | `a b` | `␠` | 0 |
  | `whole_word` | `manpower fireman man` | `man`, whole word | 1 |
  | `part_of_word` | `manpower fireman man` | `man` | 3 |
  | `dash_separates_words` | `forget-me-not` | `forget`, whole word | 1 |
  | `digits_are_word_characters` | `-cat- 1cat2` | `cat`, whole word | 1 |
  | `full_stop_after_the_match` | `pail of water.` | `water` | 1 |
  | `accents_are_distinct` | `résumé` | `resume` | 0 |
  | `ligature_in_the_document` | `oﬃce` | `office` | 1 |
  | `starts_inside_a_ligature` | `oﬃce` | `fice` | 1, on the ligature |
  | `one_character_repeats` | `skiing` | `i` | 1, on both `i`s |
  | `one_character_apart` | `i i` | `i` | 2 |
  | `no_overlap` | `aaaa` | `aa` | 2 |
  | `replacement_character_never_matches` | `a�b` | `ab`, and `a�b` | 0 |

  Gaps, with the same list:
  - `gap_of_0_3_em_is_a_space`: `Sign` and `here`, 3 apart, match
    `Sign here`
  - `gap_of_0_1_em_is_nothing`: `/sn` and `1/`, 1 apart, match `/sn1/` with
    extra whitespace off
  - `wide_gap_after_a_real_space_adds_none`: matches `Sign here` with extra
    whitespace off
  - `no_match_across_columns`: `/sn` and `1/`, 31 apart
  - `no_match_across_lines`: `/sn`, then `1/` on the next line
  - `no_match_after_moving_back`
  - `zero_em_is_a_break`
  - `vertical_text_matches`: a vertical list with an advance of one em

  Through a PDF (`tests/anchors.rs`):
  - `split_across_tj`: `(/sn) Tj (1/) Tj` gives one match at x 100
  - `pages_in_order`: two matches on page 1 and one on page 3
  - `bold_by_overprinting_is_one_match`: the same text 0.3 points to the
    right
  - `two_matches_close_in_one_direction_only`: the same x, 14 points lower,
    gives two
  - `results_follow_the_queries`: three queries, the second with no match
  - `anchor_after_many_glyphs_is_found`: 100,000 glyphs, then the anchor
  - `offset_page_in_all_rotations`: `first` contains the displayed origin
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement from spec §6.3 and §6.4. Build the page's text
  once as a list of (character, glyph index) with breaks and added spaces,
  then run each query over it. The rules need no backtracking, so a query is
  at most document length × anchor length.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5: Commit** `feat(pdf): anchor search`

### Task 6: Rendering

**Files:**
- Create: `src/render.rs`, `tests/golden/*.png` (from built pages only)
- Test: `tests/render.rs`

**Interfaces:**
- `RenderSize`, `PageImage`, `Document::render()`
- `pub(crate) fn image_size(page: &PageInfo, size: RenderSize) -> Result<(u16, u16), PdfError>`

- [ ] **Step 1: Write failing tests.**
  - `letter_page_sizes`: widths 480, 960 and 1600 give heights 621, 1242 and
    2071 (792 × width / 612, rounded)
  - `scale_two`: 1224 × 1584
  - `rotated_page_is_wide`: `/Rotate 90` at width 792 gives 792 × 612
  - `very_flat_page_has_a_height`: 2000 × 1 points at width 480 gives 1
  - `invalid_sizes`: `Width(0)`, and `Scale` of 0, -1, NaN and infinity
  - `too_large`: `Width(8193)`; `Width(8000)` on Letter, because its height
    is 10353; a square page at 6000, which is 36 million pixels
  - `page_out_of_range`: pages 0 and 2 of one
  - `background_is_opaque_white`
  - `golden_*`: text, a rotated page with an offset crop box, an image, and
    a filled form field. A pixel differs when a channel is off by more than
    16; at most 5% of the ink may differ.
  - `golden_compare_notices_a_change`: the comparison fails when a 40 × 40
    black square is added to a white image, and when a page loses its text
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement with `hayro::render_into`, so that the size is
  ours: `hayro::render` cuts fractions off. The size is checked before
  anything is allocated. Golden files are written only when
  `SIGNXLINE_BLESS=1` is set, and each new one is looked at before the
  commit.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5: Commit** `feat(pdf): page rendering`

### Task 7: Form fields

**Files:**
- Create: `src/form.rs`
- Test: `tests/form.rs`, unit tests in `src/form.rs`

**Interfaces:**
- `FormField`, `FieldKind`, `ChoiceOption`, `Document::form_fields()`,
  `Document::has_signatures()`

- [ ] **Step 1: Write failing tests.**
  - `text_field`: name, tooltip, value, default value, `MaxLen`, multiline,
    read-only and required
  - `hidden_fields`: the annotation flags Hidden and NoView
  - `name_joins_parents`: `person` and `name` give `person.name`
  - `kind_and_flags_are_inherited`
  - `checkbox_states`: on-state `Yes`; `/AS` `Yes` and `Off`
  - `radio_group`: three entries, one name, different on-states, one checked
  - `choice_options`: plain strings, and [export, display] pairs; a
    multi-select value is joined with newlines
  - `push_button_and_signature_kinds`
  - `bounds_in_all_rotations`: a `/Rect` of `150 700 250 720` on the offset
    page gives

    | `/Rotate` | x | y | width | height |
    |---|---|---|---|---|
    | 0 | 100 | 132 | 100 | 20 |
    | 90 | 640 | 100 | 20 | 100 |
    | 180 | 412 | 640 | 100 | 20 |
    | 270 | 132 | 412 | 20 | 100 |

  - `strings_in_three_encodings`: `é` in PDFDocEncoding, UTF-16BE and UTF-8
    with a byte order mark
  - `parent_cycle_ends` and `deep_parent_chain_ends`
  - `field_without_widget_is_left_out`
  - `signature_without_widget_is_found` and
    `signature_outside_the_form_tree_is_found`: by `has_signatures`
  - `unsigned_signature_field_is_not_a_signature`
  - `field_limits_are_errors` *(unit)*: the widget and text limits are parameters of
    the internal function
  - `no_form_gives_an_empty_list`
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement from spec §8 with `hayro-syntax`. The field tree
  walk of `has_signatures` remembers the objects it has visited.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5: Commit** `feat(pdf): read AcroForm fields`

### Task 8: Stamping and removing fields

**Needs the maintainer's answers** to questions 5 and 6 of spec §15.

**Files:**
- Create: `src/rewrite.rs`
- Test: `tests/rewrite.rs`, unit tests in `src/rewrite.rs`

**Interfaces:**
- `Document::stamp_all_pages()`, `Document::remove_form_fields()`
- `pub(crate) fn rewrite(doc: &Document, edit: impl FnOnce(&mut lopdf::Document) -> Result<(), PdfError>) -> Result<Vec<u8>, PdfError>`,
  which loads, compares the page object lists of lopdf and hayro, edits,
  saves, opens the result and compares the page count

- [ ] **Step 1: Write failing tests.** The stamp text is
  `Envelope ID: 00000000-0000-4000-8000-000000000001`.
  - `stamp_is_on_every_page`: three pages, found once on each by
    `find_anchors`
  - `stamp_position_in_all_rotations`: on the offset page, the first glyph's
    x is 18 and its top is 12, to 0.2. `E` is as tall as Helvetica's capitals
    (718), so the baseline is 5.03 points below the top.
  - `stamp_reads_left_to_right_when_rotated`: the last glyph is to the right
    of the first, at the same height
  - `stamp_ignores_a_changed_matrix`: the page's content ends with an
    unbalanced `2 0 0 2 0 0 cm`
  - `wrapper_counts` *(unit)*: the number of `q` before and `Q` after

    | Content | before | after |
    |---|---|---|
    | `q Q` | 1 | 1 |
    | `2 0 0 2 0 0 cm` | 1 | 1 |
    | `q q` | 1 | 3 |
    | `Q 2 0 0 2 0 0 cm` | 2 | 1 |
    | `q Q 2 0 0 2 0 0 cm Q` | 2 | 1 |
    | `Q Q q` | 3 | 2 |
    | `(q Q Q) Tj` | 1 | 1 |

  - `stamp_survives_unbalanced_content`: the contents above, with the stamp
    at its place and the operators of the result balanced
  - `content_split_inside_an_operator_pair`: `q` in one stream, `Q` in the
    next
  - `stamp_does_not_touch_shared_resources`: two pages share one resource
    dictionary; both keep their text
  - `stamp_refuses_other_characters`: `é` and a newline
  - `original_text_is_kept`
  - `empty_password_file_is_stamped_unencrypted`: the result has no
    `/Encrypt` and no encryption dictionary, so `Document::open` accepts it,
    and its text is readable
  - `remove_fields`: no widgets and no `/AcroForm`; a link annotation stays;
    the page text is unchanged; signature values are deleted too, so
    `has_signatures` is false afterwards; the field's value is gone from the
    rendered page and from the file's objects, also when a structure tree
    refers to the widget
  - `remove_fields_without_a_form_succeeds`
  - `file_that_lopdf_cannot_load`: a file without its `%PDF-` header opens
    and gives `CannotRewrite`
  - `page_trees_read_differently_are_refused`: a page listed twice, and a
    page with `/Type /Foo`, give `CannotRewrite`
  - `changed_page_count_is_refused` *(unit)*: an edit that deletes a page gives
    `CannotRewrite`
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement from spec §9. `stamp_text`, `own_resources` and
  `append_content` in `spikes/incremental` are the starting point. Use
  `Frame::to_user` for the position.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5: Commit** `feat(pdf): stamp pages and remove form fields`

### Task 9: Corpus

**Needs the maintainer's answers** to questions 3 and 4 of spec §15.

**Files:**
- Create: `crates/signxline-pdf/corpus/manifest.tsv`,
  `scripts/fetch-pdf-corpus.sh`, `tests/corpus.rs`,
  `examples/corpus_outcomes.rs`
- Modify: `Makefile` (`test-corpus`), `.gitignore`,
  `.github/workflows/ci.yml` (job `pdf-corpus`)

- [ ] **Step 1:** Write the fetch script. It checks out the pinned commits
  into `crates/signxline-pdf/corpus/.cache`, like
  `spikes/fetch-fixtures.sh`. With `--verify` it also compares every SHA-256
  with the manifest, and a difference is an error. `make test-corpus` always
  verifies.
- [ ] **Step 2:** Write `corpus_outcomes`, which prints a manifest line for
  each file, with a SHA-256 for fetched files only: lopdf puts random bytes
  into some encrypted files, so a built file's hash isn't stable. Encrypted
  built files aren't used as the base for `mutated` ones. With `--gaps` it
  prints each break and added space that changes a `/sn1/` match. Create the
  manifest with it. Then check it by hand: every
  outcome that isn't `ok` in the `hayro` and `docusign` sets gets a reason in
  the manifest's last column. Spike B gives a comparison: 14 encrypted files
  and 2 with a broken `startxref` in the `hayro` set.
- [ ] **Step 3:** Write the tests.
  - `built_and_mutated_files`: runs in `make test`. The damage comes from a
    small generator with a fixed seed, so it is the same everywhere.
  - `fetched_files`: ignored by default, and run by `make test-corpus`. A
    missing file is a failure.
  - `manifest_is_large_enough`: at least 200 files
  - `every_manifest_line_has_a_licence`
- [ ] **Step 4:** Run `make test` and `make test-corpus`. Expected: PASS with
  no `Internal`. A panic is fixed, or worked around and reported to the
  dependency's project by the maintainer or with their agreement. The file
  stays in the corpus.
- [ ] **Step 5:** Run `corpus_outcomes --gaps` and look at the matches that
  the gap thresholds change (spec §6.3). Tune the thresholds once if real
  anchors are missed, with a test
  for each change.
- [ ] **Step 6: Commit** `test(pdf): corpus of real-world and malformed PDFs`

### Task 10: Fuzzing

**Goes ahead as a proposal:** questions 2 and 4 of spec §15 are open, and the
maintainer decides them when merging.

**Files:**
- Create: `crates/signxline-pdf/fuzz/Cargo.toml` (its own workspace),
  `fuzz_targets/{read,anchor,rewrite}.rs`, `examples/fuzz_seeds.rs`,
  `.github/workflows/fuzz.yml`
- Commit `fuzz/Cargo.lock`; add the `target`, `corpus` and `artifacts`
  folders of `fuzz/` to `.gitignore`
- Modify: `Cargo.toml` (`exclude`), `src/lib.rs` (the hidden matcher entry),
  `Makefile` (`fuzz`)

- [ ] **Step 1:** Write the targets of spec §11. `anchor` also checks that
  the indices are valid and in order, and that the anchor is found in the
  match's text. For that, both are lower-cased, their ligatures expanded and
  their whitespace removed. *Found in*, not *equal to*, because a match may
  start or end inside a ligature, and a one-character match may cover
  several glyphs.
- [ ] **Step 2:** Run each target for 10 minutes locally. Expected: no crash.
  A crash is fixed, and its reduced file joins the `built` set.
- [ ] **Step 3:** Write the workflow: 60 seconds per target on pull requests
  that touch `crates/signxline-pdf`, 15 minutes weekly, `permissions:
  contents: read`, and the nightly toolchain and cargo-fuzz pinned to exact versions. The input that
  caused a crash is not shown, because the log is public (spec §11).
- [ ] **Step 4:** Run `make lint`, `make deny` and `make test`.
  Expected: PASS. The main workspace doesn't contain the fuzz crate.
- [ ] **Step 5: Commit** `test(pdf): fuzz the parser and the anchor search`

### Task 11: Documentation and final check

**Files:**
- Create: `crates/signxline-pdf/README.md`
- Modify: `docs/compat/decisions.md`, `docs/compat/matrix.md`, `README.md` if
  it lists crates, the spec where the build differed from it

- [ ] **Step 1:** Write the README: what the crate does, a short example that
  is also a doc test, the limits, and the known gaps (text out of reading
  order, anchors across lines, Type 3 and vertical text, XFA).
- [ ] **Step 2:** Compare the decisions and the spec with the code. Correct
  what differs. Check where the glyph-name tables in `hayro-font` and lopdf
  come from, and add a `NOTICE` entry if their licence asks for one.
- [ ] **Step 3:** Run `make lint`, `make deny`, `make test` and
  `make test-corpus`, and in `spikes/`: `cargo test -p anchors` and
  `cargo test -p incremental`. Record the commands and results for the pull
  request.
- [ ] **Step 4:** Have a strong model review the whole branch against the
  spec. Fix the findings and repeat Step 3.
- [ ] **Step 5: Commit** `docs(pdf): signxline-pdf README and decisions`

## After the last task

The pull request goes to `main`, says `Closes #5`, and includes:
- the clean-room checklist
- the commands and results of Task 11
- the answers to the questions in spec §15
- that this spec and plan were written without the Superpowers plugin, in
  the same places and format
