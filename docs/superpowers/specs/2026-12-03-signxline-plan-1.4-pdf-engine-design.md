# signxline — Plan 1.4 Design: PDF Engine

- **Status:** Draft, awaiting review
- **Date:** 2026-12-03
- **Covers:** Plan 1.4a (the library, [#5](https://github.com/occupysaas/signxline/issues/5))
  and Plan 1.4b (the server half, [#6](https://github.com/occupysaas/signxline/issues/6)).
  1.4b is designed only as far as the library's public API needs it.
- **Parents:** [sub-project 1 design](2026-11-06-signxline-sp1-core-api-design.md)
  (§3.1, §3.2, §7, §8, §15.1; "SP1 design" below),
  [roadmap](2026-11-06-signxline-roadmap-design.md) (§4.4, §9.1),
  [Spike A](../spikes/2026-11-06-spike-a-anchors.md),
  [Spike B](../spikes/2026-11-06-spike-b-incremental.md)

## 1. Purpose

`signxline-pdf` answers questions about a PDF and draws on it: how big are
the pages, what do they look like, where is this text, which form fields
are there. The server uses it to prepare envelopes. The desktop app (Plan
4.2) uses the same crate, so it knows nothing about envelopes, accounts or
tabs.

### 1.1 Done when (1.4a)

1. `crates/signxline-pdf` builds with no dependency on another signxline
   crate, and a test enforces that.
2. It opens, measures, renders, extracts text, finds anchors, reads
   AcroForm fields, removes them and stamps a line of text, as §4 to §9
   describe.
3. Every file of a corpus of at least 200 PDFs, real-world and malformed,
   gives its recorded outcome with no panic (§10).
4. The parser and the anchor search are fuzzed in CI (§11).
5. `make lint`, `make deny` and `make test` pass.

### 1.2 Out of scope

- Filling or flattening forms, appearance synthesis, the certificate and
  the seal (Plan 1.6).
- Non-PDF input (Plan 1.7).
- Password entry. A PDF that needs a password is refused.

## 2. The line between 1.4a and 1.4b

The rule from the brief: anything that compiles and tests with only PDF
files as input is 1.4a.

| Concern | 1.4a, `signxline-pdf` | 1.4b, server |
|---|---|---|
| Coordinates | Page size, the displayed frame, mapping to user space | Rounding to the integers the API returns |
| Anchors | Search options, matches with the first and last glyph's box | `anchorUnits`, offsets, horizontal alignment, default tab sizes (D-0003), `anchorIgnoreIfNotPresent` and its error |
| Form fields | Name, kind, value, flags, page, rectangle; removing all fields from a file | The field-name rules, tab types, recipient assignment; deciding when to remove the fields |
| Page images | Pixels at a requested size | `dpi`/`max_width`/`max_height`, WebP and PNG encoding, caching |
| Envelope ID | Drawing a given line of text on every page | 1.6 decides when, and passes the text |
| Limits | No panics escape; bounded result sizes (§3.5) | The worker's memory, CPU-time and wall-clock limits |

Tab geometry types (a tab's position, size and units) are therefore 1.4b's,
in `signxline-core`. The library's own `Point` and `Rect` are plain numbers
in points.

**Removing fields** isn't named in the 1.4a brief, but it needs only a PDF
as input, and SP1 design §7 asks for it as part of `transformPdfFields`.
1.4b's brief leaves the library alone, so it belongs here.

## 3. Structure

### 3.1 Two parsers, one for reading and one for writing

- **hayro** (`hayro`, `hayro-interpret`, `hayro-font`, `hayro-syntax`) is
  used for everything that reads: opening, geometry, rendering, text and
  form fields. One reader means pages are numbered and measured the same
  way everywhere.
- **lopdf** is used only for the two operations that write a file: stamping
  and removing form fields. Plan 1.6 extends that half with flattening and
  incremental saves.

The public API exposes neither crate's types, so either can be replaced.

### 3.2 Files

| File | Holds |
|---|---|
| `src/lib.rs` | Crate docs, re-exports |
| `src/error.rs` | `PdfError` |
| `src/document.rs` | `Document`: opening, the encryption checks of §4, the public methods |
| `src/geometry.rs` | `Point`, `Rect`, `PageInfo`, the frame mapping |
| `src/text.rs` | Glyph extraction, `PageText` |
| `src/ascent.rs` | Which font drew a glyph, and its ascent (§6.2) |
| `src/anchor.rs` | `AnchorQuery`, matching |
| `src/render.rs` | Page rendering |
| `src/form.rs` | AcroForm reading |
| `src/rewrite.rs` | Stamping and removing form fields |
| `tests/`, `corpus/`, `fuzz/` | §10, §11 |

### 3.3 Public API

```rust
pub struct Document { /* private */ }

impl Document {
    pub fn open(bytes: Vec<u8>) -> Result<Document, PdfError>;
    pub fn pages(&self) -> &[PageInfo];
    pub fn text(&self) -> Result<Vec<PageText>, PdfError>;
    /// One list of matches per query, in the same order.
    pub fn find_anchors(&self, queries: &[AnchorQuery]) -> Result<Vec<Vec<AnchorMatch>>, PdfError>;
    pub fn render(&self, page: u32, size: RenderSize) -> Result<PageImage, PdfError>;
    pub fn form_fields(&self) -> Result<Vec<FormField>, PdfError>;
    pub fn has_signatures(&self) -> Result<bool, PdfError>;
    pub fn stamp_all_pages(&self, text: &str) -> Result<Vec<u8>, PdfError>;
    pub fn remove_form_fields(&self) -> Result<Vec<u8>, PdfError>;
}

pub struct PageInfo { pub number: u32, pub width: f64, pub height: f64, pub rotation: u16 }

pub struct Point { pub x: f64, pub y: f64 }
pub struct Rect { pub x: f64, pub y: f64, pub width: f64, pub height: f64 }

pub struct PageText { pub page: u32, pub glyphs: Vec<Glyph> }
pub struct Glyph { pub text: String, pub bounds: Rect }

pub struct AnchorQuery {
    pub text: String,
    pub case_sensitive: bool,         // default false
    pub whole_word: bool,             // default false
    pub allow_extra_whitespace: bool, // default true
}
pub struct AnchorMatch { pub page: u32, pub first: Rect, pub last: Rect }

pub enum RenderSize { Width(u32), Scale(f64) }
pub struct PageImage { pub width: u32, pub height: u32, pub rgba: Vec<u8> }
```

Page numbers start at 1. `PdfError` has these variants:

| Variant | Meaning |
|---|---|
| `PasswordRequired` | It can't be opened with the empty password |
| `UnsupportedEncryption` | Its encryption is invalid or of an unknown kind |
| `Malformed` | It can't be parsed, even after repair, or pages or fields would be missing |
| `NoPages` | It parses but has no pages |
| `PageOutOfRange { page, pages }` | No such page |
| `InvalidSize` | A requested width of 0, or a scale that isn't a positive finite number |
| `ImageTooLarge { width, height }` | The requested image exceeds the limit (§7) |
| `TooComplex` | A limit in §3.5 was reached |
| `UnsupportedText` | The stamp text is blank or has a character the stamp font lacks |
| `CannotRewrite` | The file opened, but it can't be loaded for writing, or the written file failed its check (§9) |
| `Internal` | A dependency panicked |

No error carries text from the document, so an error can be logged. The
`Debug` output of the public types leaves out document text and pixels as
well.

### 3.4 Panics

Each public method runs its work inside `catch_unwind` and turns a panic
into `Internal`. This is a second line of defence for the desktop app. On
the server the child process is the boundary, because stack overflow,
memory exhaustion and endless loops can't be caught. The library starts no
threads.

Each method reads the file again. hayro repairs its list of objects when it
meets a wrong offset, and can then find other versions of objects. With one
reader for all methods, the result of one could depend on which ran before.

Rust's panic hook still prints a dependency's panic message to stderr before
the panic is caught, and that message could quote the document. A library
shouldn't replace the process's hook. So the render worker (1.4b) and the
desktop app (4.2) must set one that prints no message.

### 3.5 Limits

A small file can describe an enormous result. For example, hayro limits how
deeply form XObjects nest but not how often each one is drawn. So results
are bounded, per document:

| Result | Limit |
|---|---:|
| Glyphs | 2,000,000 |
| Extracted text (one glyph can stand for a long string) | 16 MiB |
| Form-field widgets | 100,000 |
| Decoded form-field text, with 16 bytes more for each choice option and selected choice | 16 MiB |
| Operators and stream references written around page content | 1,000,000 |
| Decoded content when stamping | 256 MiB for a page, 1 GiB for all |
| Objects read for the form fields, or for the page tree when opening | about 128 MiB |
| Rendered image | §7 |

Reaching a limit gives `TooComplex`, never a shortened result, because a
silently missing anchor would be worse than an error. (§6.1 names text that
hayro itself leaves out.) The limits bound
the results, not hayro's own work: it can't be stopped in the middle of a
page, and a crafted pattern can make it allocate far more than the image
needs. Time and memory are the worker's job on the server. The desktop app
has no such protection yet, and Plan 4.2 has to decide whether it needs the
worker too.

## 4. Opening

- hayro repairs a broken cross-reference table when it can. A repaired file
  opens like any other.
- hayro passes over a page that it can't find because of a wrong offset. So
  the page tree is walked a second time, in a way that makes hayro notice such
  an offset. If the pages or their order differ, the tree holds anything that
  can't be a page, or a list in it can't be read to its end, the result is
  `Malformed`. This can't show everything: an object that can't be read at all
  looks like a missing one. Without a readable page tree, hayro searches the
  file for pages, and nothing shows whether it found the right ones.
- A file that opens with the empty password is accepted, as SP1 design §7
  refuses only PDFs that *need* a password. Stamping such a file writes it
  without encryption. See D-0142.
- When hayro repairs an encrypted file, it can lose track of the encryption:
  - If the repair finds the trailer but the empty password is wrong, the
    result is `Malformed` instead of `PasswordRequired`.
  - If it finds no usable trailer, it would read the encrypted content as if
    it were plain. So a file with an `/Encrypt` entry or an encryption
    dictionary is opened a second time with a made-up password. If that
    works, nothing was decrypted, and the result is `UnsupportedEncryption`.
    Names that are written with `#` escapes count too.
  - An older trailer can name an encryption that the newest one doesn't. So
    every `/Encrypt` in the bytes of the file counts as an entry, unless what
    follows it can't be a value. Other readers take more bytes for white space
    than hayro, and can pass over a stray bracket, so a value after those counts
    too. A page with the uncompressed text `(/Encrypt) Tj` opens.
  - This also refuses the rare plain file that still holds an old encryption
    dictionary, or has uncompressed text like `/Encrypt 5 0 R`, or a number
    after the text, as in `[(/Encrypt)-250(x)] TJ`. Our own rewritten files must
    not hold such a dictionary (§9).
- hayro reads data as plain when its crypt filter is missing or of an unknown
  method. So the filters for strings and streams must be `Identity`, or use
  the method `V2`, `AESV2` or `AESV3`. Otherwise the result is
  `UnsupportedEncryption`.
- Some encrypted files can't be recognised from outside hayro. They open with
  unreadable content. All of them are damaged or deliberately odd. The known
  cases are:
  - a file that has lost both its trailer and its encryption dictionary
  - a file without its trailer that uses another vendor's security handler
  - an unknown crypt filter in an encryption dictionary that is written inside
    the trailer instead of as an object
  - a file without its trailer whose encryption dictionary is only inside a
    compressed object stream
  - a lost trailer or an unknown crypt filter, when the encryption dictionary
    is written as a damaged stream
- Embedded JavaScript is never run. The library has no interpreter for it.

## 5. Coordinates

Every position the library returns is in the **displayed page frame** of
D-0002: the crop box intersected with the media box, `/Rotate` applied,
origin top-left, y down, in points.

The public documentation confirms the unit (1/72 inch) and the origin. It
doesn't mention rotated pages or crop boxes, so that half of D-0002 stays
our decision. D-0140 records this, and D-0144 the cases below. For a
degenerate box, the frame is the one hayro renders with: A4 for a box with no
area, and sides of at least 1 point. A `/Rotate` that isn't a multiple of 90
counts as 0. If a box has a corner or size that isn't finite, the whole file
is `Malformed`.

For a visible box `(llx, lly, urx, ury)` of width `w` and height `h`, a
user-space point `(px, py)` maps to:

| `/Rotate` | Displayed size | x | y |
|---|---|---|---|
| 0 | w × h | `px - llx` | `ury - py` |
| 90 | h × w | `py - lly` | `px - llx` |
| 180 | w × h | `urx - px` | `py - lly` |
| 270 | h × w | `ury - py` | `urx - px` |

Tests cover all four rotations, each with a crop box whose origin isn't
zero, which Spike A left untested. `/UserUnit` is ignored: hayro doesn't
apply it, and applying it only to text would put anchors off the image.

## 6. Text

### 6.1 Extraction

A hayro `Device` receives each glyph run, as in Spike A. The rules:

1. **Page content only.** Annotation appearances, including form-field
   values, aren't searched. They are data someone typed, not document text.
2. **Hidden text counts.** White, tiny, invisible and clip-only text is
   extracted, as SP1 design §8 requires. Text in a switched-off optional
   content group isn't, because hayro skips it.
3. **Fill-and-stroke text is one glyph.** hayro reports such a run twice in
   a row, first filled and then stroked. A stroke run is dropped only when
   the run directly before it was a fill run with the same glyph count,
   character codes and transforms.
4. **Unmapped glyphs** become U+FFFD. They never match an anchor and keep
   their place, so text on either side of one isn't joined.
5. **Order** is drawing order. Text drawn out of reading order, such as a
   word whose letters are placed in two passes, may not match.
6. **A glyph without a finite position** becomes U+FFFD with empty bounds. It
   can't match, and it keeps the text around it apart.

hayro leaves out some text without reporting it, so the library can't turn
it into an error: text in form XObjects nested more than 50 deep, text inside
tiling patterns, and text that isn't ASCII in a font hayro can't load.
Anchors there aren't found. The crate's README lists this.

`bounds` runs from the glyph's origin to its advance, and vertically over
its ink, always including the baseline. For a Type 3 glyph it has no height
and sits on the baseline, because hayro doesn't expose its outline. When a
font isn't embedded, hayro stretches the replacement glyph to the expected
width, and the reported width can be off by that factor. The origin, which
places a tab, isn't affected.

### 6.2 The top of an anchor

D-0002 puts the top of an anchor at the font's `/Ascent`, so the position
doesn't depend on which letter the anchor starts with. hayro's glyph API
has no font metrics and doesn't say which font drew a glyph.

The library works it out, once for each distinct combination of glyph
identifier, character code and advance, while it extracts the text for an
anchor search:

1. It collects the document's font dictionaries: the numbered ones in object
   order, then the ones written inline in the resources of pages and of the
   form XObjects they use, in page order. Type 3 fonts are left out, as
   their glyphs have no identifier.
2. It loads each one with `hayro-font`, the crate hayro itself uses.
3. For a glyph with character code *c*, it asks each font for its glyph for
   *c* and compares `identifier().cache_key()` with the drawn glyph's. Equal
   keys mean the same font program and the same glyph. Only composite (Type
   0) fonts are asked about codes above 255: `hayro-font` asserts this in
   debug builds.
4. The ascent is used only when every font that matches has the same usable
   `/Ascent`. Otherwise the top is the glyph's ink top.

Step 4 matters for fonts that aren't embedded. hayro draws several of them
with the same replacement font, so their glyphs have equal keys while their
descriptors differ. Guessing would give one font the other's ascent.

An `/Ascent` is usable when it is above 0 and at most 2000 thousandths of
an em. The ink top is the normal result for the standard 14 fonts, which
usually have no descriptor.

At most 2,000,000 comparisons are made per document. After that, the
remaining glyphs use the ink top. This stops a crafted file with many fonts
and glyphs from making the work quadratic. The figure allows 10,000 distinct
glyphs with 200 fonts.

Plan 1.4a, Task 4 proved this on the pinned `World_Wide_Corp_lorem.pdf`. Its
`/sn1/` is in an embedded Calibri-Bold at 13.92 points, whose `/Ascent` is
952. All five glyphs get the top 193.680 - 0.952 × 13.92 = 180.428.

Two rare cases can still get another font's ascent: text whose own font is
missing or unreadable, which hayro draws in Helvetica, and a font that is
written inline in a graphics state dictionary.

### 6.3 Lines and gaps

Spike A joined all glyphs of a page, so the end of one line could match
with the start of the next. The library compares each glyph's origin with
the end of the glyph before it, along the writing direction. When hayro has
stretched a replacement glyph, the stretch is taken out of its advance first,
or the end would lie beyond the next glyph's origin. The unit is the em of the
earlier glyph: the length of 1000 glyph units, upwards, after the
glyph's full transform.

| Next glyph's position | Result |
|---|---|
| Moved across the writing direction by more than 0.5 em | break |
| Moved backwards by more than 0.5 em | break |
| Moved forwards by more than 3 em | break |
| Moved forwards by more than 0.2 em, and neither glyph is whitespace | one space |
| Anything else | nothing |

- The first row that applies wins. If the em is zero or not finite, the
  result is a break.
- A break never matches, so an anchor can't span two lines or two table
  columns. Spaces that the document really contains are kept, and a wide
  word space after one doesn't add another.
- In vertical writing, the direction is down the page and each glyph's
  advance is taken as 1 em, because hayro reports only horizontal advances.
- The thresholds are starting values. The corpus test prints the matches
  they affect, and the plan may tune them once.

### 6.4 Matching

The published API specification (§14) documents the options. What it leaves
open is logged in D-0141.

- **The anchor is trimmed** of whitespace at both ends. An empty result
  matches nothing. So a match always starts and ends on a real glyph.
- **Case:** insensitive by default, by lower-casing each character.
- **Whitespace** means any Unicode whitespace character, including tab and
  no-break space, and the spaces added in §6.3. All of them are equal.
- **Extra whitespace,** allowed by default:
  - Between two non-whitespace anchor characters, the document may have one
    whitespace character.
  - Where the anchor has whitespace, the document must have at least one
    whitespace character and may have any number.
  - Several whitespace characters in a row in the anchor count as one.
  - When the option is off, each whitespace character in the anchor matches
    exactly one in the document, and no others are allowed.
- **Whole word,** off by default: the characters directly before and after
  the match must not be letters or digits. So `man` doesn't match
  `manpower`, `forget` matches in `forget-me-not`, and `cat` matches
  `-cat-` but not `1cat2`.
- **Punctuation** in the document is never skipped inside a match. The
  specification says that matching ignores punctuation. We read that as
  its own example shows: `water` matches `water.`, because the match ends
  before the full stop.
- **Ligatures:** U+FB00 to U+FB06 are expanded on both sides. A match that
  starts inside a ligature reports the ligature's box.
- **Accents** are distinct from unaccented letters. Composed and decomposed
  forms aren't unified.
- **Repeats:** matches don't overlap. For a one-character anchor, matches
  with nothing between them count as one, so `i` matches once in `skiing`.
  `first` is the first of them and `last` is the last. As a whole word, `i`
  doesn't match in `ii`, because each has a letter beside it.
- **Overprinted text:** a match whose first glyph is within 1 point of an
  earlier match's, in both directions on the same page, is the same text
  drawn twice for a bold effect. It is dropped. Text that is made bold by
  drawing each letter twice in turn (`//ssnn`) isn't recognised.

`first` and `last` are the boxes of the match's first and last glyph, with
the top from §6.2. 1.4b needs `last` for `anchorHorizontalAlignment`.

## 7. Rendering

- A width of 0, or a scale that isn't positive and finite, is `InvalidSize`.
- `Width(px)` scales the page to that width. The height is rounded, and at
  least 1. `Scale(s)` is pixels per point. 1.4b turns its three widths
  (480, 960, 1600), `dpi` and the maximum sizes into one of these.
- The result is opaque RGBA on white, with annotations drawn, so a sender
  sees filled fields.
- The longest side is at most 8192 pixels and the image at most 32 million
  pixels. Otherwise the result is `ImageTooLarge`, returned before anything
  is allocated. A 1600-pixel-wide Letter page has 3.3 million.
- **Encoding is 1.4b's.** The desktop app wants pixels, and the choice of
  WebP encoder is open: `image-webp` is pure Rust but writes lossless files
  only, and lossy WebP needs the C library. 1.4b decides it with the mobile
  performance budget in view.
- **Golden renders** are PNG files of pages the tests build themselves. A
  pixel differs when a channel is off by more than 16, because hayro's
  anti-aliasing depends on the processor. A test fails when more than 5% of
  the ink differs, which is every pixel that isn't white in both images. A
  share of the whole page wouldn't notice a missing line of text. Each test
  also checks where the ink is, without the stored file.

## 8. Form fields

`form_fields` walks each page's widget annotations and, from each one, its
`/Parent` chain for inherited keys. A field with no widget has no position
and is left out. A parent chain is followed for at most 32 steps, and a
cycle ends it. A number, name or string written in the list of annotations is
`Malformed`, because it can be what is left of a damaged reference.

```rust
pub struct FormField {
    pub name: String,             // full name, parts joined with "."
    pub tooltip: Option<String>,  // /TU
    pub kind: FieldKind,
    pub page: u32,
    pub bounds: Rect,             // displayed frame
    pub value: Option<String>,
    pub default_value: Option<String>,
    pub read_only: bool,
    pub required: bool,
    pub hidden: bool,
}
pub enum FieldKind {
    Text { multiline: bool, max_length: Option<u32> },
    CheckBox { on_state: String, checked: bool },
    Radio { on_state: String, checked: bool },
    Choice { options: Vec<ChoiceOption>, combo: bool, multi_select: bool },
    PushButton,
    Signature { signed: bool },
}
pub struct ChoiceOption { pub export: String, pub display: String }
```

- There is one entry per widget. The buttons of a radio group share a name
  and differ in `on_state`.
- The properties follow the public `transformPdfFields` mapping: name,
  tooltip, read-only, required, default value and maximum length.
- Strings are decoded from PDFDocEncoding, UTF-16BE and UTF-8 with a byte
  order mark. A multi-select value is joined with newlines.
- `/FT`, `/Ff`, `/V`, `/DV`, `/MaxLen` and `/Opt` are inherited from parents.
  A widget without a name belongs to the nearest parent that has one, and uses
  that field's tooltip.
- A widget without a name anywhere is kept, with an empty name. One without a
  known type or a finite rectangle is left out.
- A button is checked when its appearance state, or without one the field's
  value, is its on-state. The on-state is the first state in its appearance
  that isn't `Off`, and empty if the file doesn't give one.
- A list entry that leads nowhere is skipped. hayro ends a list early at some
  kinds of damage and reports nothing. The library notices that, and the
  result is `Malformed`. An array inside `/Annots` is `Malformed` too, because
  a widget in it would be missing without an error. So is a stream that is
  written there instead of referred to. A reference to an object that can't be
  read is skipped, because hayro returns the same for it as for a missing one.
- XFA forms aren't read. Their AcroForm fallback is, when there is one.

## 9. Writing: the stamp and removing fields

Both operations rewrite the whole file with lopdf and return the new bytes.

- They come before sealing (Spike B, gap 4). They break a signature the file
  already has. `has_signatures` tells the caller beforehand. It looks at every
  object of the file for a signature dictionary, or for a field whose value is
  a dictionary. It doesn't follow the field tree, which can be damaged, and
  usage-rights signatures aren't in it. A signature that nothing refers to any
  more counts too: a needless warning is better than a missed one.
- Before anything is changed, lopdf's list of page objects must equal
  hayro's, in the same order. The two read an unusual page tree differently,
  and a page count alone wouldn't show a page that was skipped or stamped
  twice.
- **The written file is compared with the original.** lopdf can lose, empty or
  mix up objects of a damaged file without an error. So hayro reads both
  files, and everything that can be reached from the catalog, the pages and
  the document information must be the same, object by object. Only what the
  operation changes may differ: the content list and one more font for the
  stamp, the form and its widgets for removing fields. Real numbers may differ
  by the precision of an `f32`, because lopdf writes them so.
- The comparison is only worth something if hayro reads the document that was
  shown before. When hayro meets a wrong offset, it searches the bytes for
  objects and can then find other versions of them. To notice that, an object
  that the file's own list lacks is put after the end of the copy that hayro
  reads. Its number is random, so no file can be made to list it. hayro has it
  only after such a repair, and then the result is
  `CannotRewrite`. A file that is repaired to be opened is accepted, because
  it is never repaired again.
- Not compared: the `/ID`, which hayro doesn't give, and the data of metadata
  that an encrypted file leaves unencrypted, which hayro would decrypt wrongly.
- The encryption dictionary of a decrypted file is deleted, not only its
  `/Encrypt` entry. Otherwise §4 would refuse the result.
- If lopdf can't load the original, the page lists or the files differ, or the
  result doesn't open, the error is `CannotRewrite`. hayro repairs some damaged
  files that lopdf can't load, so a file can open and still fail here.

**`stamp_all_pages(text)`** draws one line at the top-left of every page.

- Helvetica at 7 points in black. The left edge is at x = 18 and the top of
  the capitals at y = 12, in the displayed frame. The text is upright on
  rotated pages. See D-0143.
- Printable ASCII only, and not blank, otherwise `UnsupportedText`. Text that
  is wider than the page is cut off. An envelope ID is a
  GUID. Names in other scripts need an embedded font, which is 1.6's.
- Existing page content is wrapped, so a matrix it leaves changed doesn't
  move the stamp. A single `q … Q` isn't enough when the content has more
  `Q` than `q`, or the reverse. So the operators of the page's whole content
  are counted. With *m* the furthest the depth falls below zero and *d* the
  depth at the end, *m* + 1 `q` go before the content and *m* + 1 + *d* `Q`
  after it. Text and marked content that are left open are ended first,
  because an open layer that is switched off would hide the stamp.
- The wrapper must be right for every viewer. So content is `CannotRewrite`
  when it can't be parsed to its end, has an inline image without an end, or
  counts differently when its streams are joined with a line break instead of
  a space.
- Balancing the operators can change how hayro draws annotations on a page
  with unmatched `Q`: before, the page's colour leaked into them. The result is
  what the standard asks for.
- The stamp is then searched for in the result. If it isn't at its place on
  every page, the error is `CannotRewrite`. This alone wouldn't be enough:
  hayro saves the state once more than the file says, so it can show a stamp
  in place that other viewers move.
- The stamp's font goes into a copy of shared or inherited resources, one copy
  for all pages that use them. Other users of the resources don't see it.

**`remove_form_fields()`** deletes every widget annotation and the catalog's
`/AcroForm`, and draws nothing in their place.

- The field and widget objects themselves are deleted, even if something else,
  such as the structure tree of a tagged PDF, still refers to them. Otherwise
  the old values would stay in the file. The numbers of deleted objects aren't
  used again, or such a reference would lead to the stamp. The appearances of
  widgets, which show the values, are deleted too, unless the page or another
  annotation draws them.
- Signatures in fields are deleted too (D-0144). Usage-rights signatures,
  which aren't in a field, stay, and the rewrite breaks them.
- Other annotations stay. What the pages draw is never deleted, even if a
  damaged field refers to it. If a part of the form is also drawn, the result
  is `CannotRewrite`.
- An `/Annots` that is neither an array nor `null` is `CannotRewrite` too, and
  so is one with an item that is neither a dictionary nor `null`. A widget that
  is written there, or in an array inside the array, would stay in the file. An
  item that is a stream counts as its dictionary, and is refused if that is a
  widget.

1.4b calls it after it has turned the fields into tabs. Flattening, which
draws the values first, is 1.6's.

## 10. Corpus

`crates/signxline-pdf/corpus/manifest.tsv` has one line per file: set, path,
SHA-256 (fetched files only), source repository and commit, licence, two
expected outcomes, what reading found, and a note. One outcome is for reading
and one for rewriting. Each is `ok` or an error variant. The second is `-` for
a file that doesn't open. What reading found is `-` for a file that doesn't
open, and otherwise the page count, the number of characters of the text, the
number of `/sn1/` matches, the number of form fields, whether there is a
signature and the size of page 1 rendered at a width of 480, for example
`pages=2 chars=118 anchors=1 fields=0 signed=no render=480x621`. An operation
that fails gives the name of its error in place of its value.

| Set | Files | Source | In the repository |
|---|---:|---|---|
| `built` | 39 | Built by the tests in code: rotations, crop boxes, fonts, forms, object streams | Code only |
| `mutated` | 60 | Fixed-seed damage to the built files: cut, flipped bytes, broken offsets | Code only |
| `hayro` | 332 | hayro `tests/pdfs/{custom,text,other}` at `99b8172b` | Manifest only |
| `hayro-load` | 93 | The same commit, `tests/pdfs/load`, mostly malformed on purpose | Manifest only |
| `docusign` | 8 | The pinned MIT `code-examples-*` repositories | Manifest only |

**No third-party PDF is committed.** The hayro repository is MIT or
Apache-2.0, but its README says that many files came from bug reports, so
the rights to a single file can be unclear. A script fetches the pinned
commits into a git-ignored folder and checks each SHA-256.

- `make test` runs `built` and `mutated`, with no network.
- `make test-corpus` fetches the rest and runs everything. CI runs it as a
  job of its own. If the files are missing it fails, it doesn't skip.

For every file, the test does two things:

- **Reading:** open it, read all the text, search for `/sn1/`, read the form
  fields and render page 1 at 480 pixels. The outcome is the first error, or
  `ok`.
- **Rewriting,** when it opened: stamp it and, separately, remove its form
  fields. The outcome is the first error, or `ok`.

A file passes when both outcomes are the recorded ones. `Internal` is never
an accepted outcome. `CannotRewrite` is, for files that only hayro can
repair: in Spike B, lopdf couldn't load 64 of the 93 `hayro-load` files.

## 11. Fuzzing

Three `cargo-fuzz` targets in `crates/signxline-pdf/fuzz`, which is a
workspace of its own like `spikes/`:

| Target | Input |
|---|---|
| `read` | Bytes: open, text, form fields |
| `anchor` | A generated glyph list and query: the matcher only |
| `rewrite` | Bytes: open, stamp, remove fields |

- The matcher works on a plain list of glyphs. The `anchor` target reaches
  it through one `#[doc(hidden)]` function, which isn't part of the API.
- The other two targets start from the `built` files. A file that crashes a target is
  reduced and added to the `built` set as a regression test.
- cargo-fuzz aborts on any panic, so `catch_unwind` can't hide one.
- CI runs each target for 60 seconds on pull requests that touch the crate,
  and for 15 minutes once a week. It needs a pinned nightly toolchain, in
  that job only. Its log is public, and a crash may be a security problem of
  a library that others use, too. So the log says only that a target failed
  and, if an input was saved, its kind: a crash, a leak, a time-out or too
  much memory. It also says when a slow input was saved, which isn't a
  failure. Such an input can be searched for with `make fuzz` on one's own
  computer.

## 12. Dependencies

| Crate | Version | Licence | Use |
|---|---|---|---|
| `hayro` | 0.9 | Apache-2.0 OR MIT | Rendering |
| `hayro-interpret` | 0.9 | Apache-2.0 OR MIT | Glyph runs |
| `hayro-font` | 0.5 | Apache-2.0 OR MIT | Font ascent |
| `hayro-syntax` | 0.9 | Apache-2.0 OR MIT | Opening, objects |
| `lopdf` | 0.47, no default features | MIT | Stamping, removing fields; building test files |
| `thiserror` | 2 (in the workspace) | MIT OR Apache-2.0 | Errors |
| `png` | 0.18, tests only | MIT OR Apache-2.0 | Golden renders |
| `sha2` | 0.11 (in the workspace), tests only | MIT OR Apache-2.0 | Corpus checks |
| `libfuzzer-sys` | 0.4, fuzz workspace only | (MIT OR Apache-2.0) AND NCSA | Fuzzing |

- `cargo deny check` covers everything these pull in, except
  `libfuzzer-sys`, and runs in the first task. The fuzz workspace is outside
  it: the licences in its lock file were checked by hand. A licence outside
  the list in `CLEAN_ROOM.md` is a stop, not a new allow-list entry.
- hayro bundles replacement fonts for the standard 14. Spike A found them to
  be PDFium's Foxit fonts under a BSD licence. `NOTICE` gets an entry.
- `NOTICE` also gets the Adobe CMap data (BSD-3-Clause) in `hayro-cmap` and
  the colour profiles below.
- **CC0-1.0 isn't in the `CLEAN_ROOM.md` list.** `hayro-interpret` and
  `hayro-jpeg2000` are Apache-2.0 OR MIT, so `cargo deny` passes, but they
  embed small ICC colour profiles. The README files beside them give the
  licence as CC0-1.0. No feature leaves them out. See §15.
- **The licence of Adobe's Core 14 AFM files isn't in the list either.**
  `hayro-font` has tables of the standard fonts' widths made from them. The
  files may be used, changed and distributed for any purpose if their notices
  are kept. See §15. The Adobe glyph lists in `hayro-font` and lopdf are
  BSD-3-Clause, which is in the list. `NOTICE` has all of them.
- **NCSA isn't in the `CLEAN_ROOM.md` list,** and neither is the LLVM
  exception to Apache-2.0 that files of libFuzzer, inside `libfuzzer-sys`,
  carry. NCSA is a permissive licence, and `libfuzzer-sys` is never part of a
  signxline binary, but the list has no exception for tools. See §15.

## 13. What 1.4b builds on this

- The render worker is a child process. Each request carries a document and
  names one `Document` method with its arguments. It runs under memory,
  CPU-time and wall-clock limits. Messages are length-prefixed on stdin and
  stdout (SP1 design §3.1). 1.4b defines them.
  The library has no serialisation.
- Only the worker's limits bound the time. A file made for it can take minutes
  to open in hayro alone, before any limit in §3.5 counts. So the limits must
  cover `open` and `has_signatures` too, and a file that reaches one is refused.
- A file can open and still fail to be rewritten (§9). 1.4b should try a
  stamp during preparation and refuse the file then. Otherwise the failure
  would come at completion, after everyone has signed.
- Anchor tabs: one `find_anchors` call per document, with all its distinct
  queries. Offsets are added to `first`, or measured from `last` for right
  alignment. The cost of a query is at worst the length of the text times the
  length of the anchor, so 1.4b must limit the number and length of anchors.
- SP1 design §8 lists `points` as an `anchorUnits` value. The published
  specification lists only `pixels`, `inches`, `mms` and `cms`. 1.4b decides
  what to do with it.
- SP1 design §2.3 doesn't list `anchorAllowWhiteSpaceInCharacters` or
  `anchorHorizontalAlignment`. The library supports both. 1.4b decides
  whether the API accepts them.
- 1.4b decides when to call `remove_form_fields`: after the fields have become
  tabs. It deletes signatures, so ask `has_signatures` first (§9). It can fail
  with `CannotRewrite`.
- `transformPdfFields` uses `FormField`. The name rules are documented on
  the public "pdf-transform" page (§14).

## 14. Sources

- DocuSign public documentation, read 2026-12-03, under
  `https://developers.docusign.com/docs/esign-rest-api/esign101/concepts/`:
  `tabs/`, `tabs/fixed/`, `tabs/auto-place/`, `tabs/pdf-transform/`,
  `documents/`.
- `docusign/OpenAPI-Specifications` (MIT), commit `858a3ae5`,
  `esignature.rest.swagger-v2.1.json`: the `signHere`, `document`,
  `envelopeDefinition` and `page` definitions and the page-image operation.
- ISO 32000-2: page boxes and rotation, text state, font descriptors,
  interactive forms.
- hayro 0.9, `hayro-font` 0.5 and lopdf 0.47, under their licences.

No DocuSign account, web app, signing page or email was observed. No AGPL
or GPL PDF code was consulted.

## 15. Decisions

Logged in [`decisions.md`](../../compat/decisions.md):

- **D-0140:** what the docs confirm about coordinates, and the top of an
  anchor
- **D-0141:** anchor matching where the docs are silent
- **D-0142:** encrypted and damaged PDFs
- **D-0143:** the look of the envelope-ID stamp
- **D-0144:** unusual page boxes, and removing signed fields

**Questions for the maintainer.** The spec takes the first answer in each
case, and the work goes ahead on it as a proposal. The numbers are those of
the comment on issue #5. The maintainer decides when merging. The fuzz targets
and each CI job are easy to take out again:

1. hayro embeds colour profiles under CC0-1.0, a public-domain dedication,
   and font widths from Adobe's AFM files under Adobe's own permissive terms.
   Neither is in the `CLEAN_ROOM.md` list (§12). Is that acceptable? If not,
   hayro can't be used as it is published. *(merging; the spec goes ahead on
   the assumption that it is)*
2. Is `libfuzzer-sys`, with its NCSA part, acceptable as a development tool
   outside the main workspace? If not, the targets become time-limited
   random tests on the stable toolchain, which are weaker because they
   aren't guided by coverage. *(fuzzing task)*
3. Third-party corpus files are fetched by pinned commit and never
   committed (§10). Is that enough, or do you want files in the repository?
   *(corpus task)*
4. Are a corpus job and a fuzzing job with a nightly toolchain acceptable in
   CI? *(corpus and fuzzing tasks)*
5. Removing form fields is in 1.4a (§2), although its brief doesn't name it.
   Is that right? *(rewriting task)*
6. May a PDF that opens without a password, but restricts editing, be
   stamped and saved unencrypted (D-0142)? *(rewriting task)*

If the answer to question 1 is no, reading and rendering need another
library, and that needs a new spec. PDFium has a BSD licence, but it is C++
and hasn't been tried here. No hayro type is public (§3.3), so the callers
could stay as they are.

## 16. Risks

| Risk | Effect | Answer |
|---|---|---|
| DocuSign uses another vertical reference point | Tabs sit slightly high or low | One function to change; D-0140 |
| hayro 0.x changes its API | Upgrade work | No hayro type is public; the corpus catches changes |
| Rendering differs between CPUs | Golden tests fail in CI only | The tolerance in §7 |
| hayro and lopdf disagree about a damaged file | Stamping fails on a file that opened | The result is checked, and the caller gets `CannotRewrite`, not a bad file |
| Non-embedded fonts share a replacement font | Their anchors use the ink top | §6.2 step 4; most documents embed their fonts |
