# signxline-pdf

The PDF engine of signxline. It opens a PDF and answers questions about it:
how big the pages are, what they look like, where a text is, which form
fields there are. It can also write two changed versions of a file: one with
a line of text on every page, and one without its form fields.

It depends on no other signxline crate and knows nothing about envelopes or
accounts. [hayro](https://github.com/LaurenzV/hayro) does all the reading,
and [lopdf](https://github.com/J-F-Liu/lopdf) writes files. Neither crate's
types are part of the API.

## Example

```rust,no_run
use signxline_pdf::{AnchorQuery, Document, RenderSize};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let doc = Document::open(std::fs::read("contract.pdf")?)?;

    // Where is the place to sign?
    let found = doc.find_anchors(&[AnchorQuery::new("/sn1/")])?;
    for place in &found[0] {
        println!("page {}: {}, {}", place.page, place.first.x, place.first.y);
    }

    // The first page as pixels, 960 wide.
    let image = doc.render(1, RenderSize::Width(960))?;
    println!("{} x {}", image.width, image.height);

    // Writing a file breaks the signatures in it.
    if !doc.has_signatures()? {
        std::fs::write("stamped.pdf", doc.stamp_all_pages("Envelope ID: 1234")?)?;
    }
    Ok(())
}
```

## Positions

All positions are in points, 1/72 inch, in the page as it is displayed: the
origin is at the top left, y goes down, and the crop box and the rotation are
applied. Page numbers start at 1.

## What can go wrong

Every error is a `PdfError`. Errors and `Debug` output hold no text from the
document, so they can be logged.

- A file that needs a password is refused. One that opens with the empty
  password is accepted, and files written from it aren't encrypted.
- A damaged file opens if hayro can repair it. One whose page tree shows that
  pages are missing or in the wrong order is refused (`Malformed`), but not all
  damage can be noticed. The file can still be impossible to write again
  (`CannotRewrite`): the written file is compared with the original, and
  nothing may be lost or changed without being asked for. So try to write a
  file before you depend on it.
- A document with too many glyphs or fields, too much text or page content, or
  a page tree that is too large, is `TooComplex`. Results are never cut short.

## Untrusted files

Run this crate in a separate process with limits on memory and time when the
files aren't trusted. A panic in a dependency is returned as an error. A
stack overflow, an endless loop or running out of memory can't be caught. The
limits above bound the results, not the work or the memory: a compressed stream
is decoded in full before its size is counted, so a small file can need far more
memory than any limit.

Opening a file can take very long too, even one that isn't damaged. hayro reads
parts of a file again and again, and the time can grow with the square of the
file's size. A file of 2.3 MB that was made for it took more than four minutes to
open in hayro alone, and other calls can take several times as long. So the time
limit must cover every call, also `open`.

Rust's panic hook runs before a panic is caught, and its message can quote the
document. A program that keeps its stderr should set a hook that prints no
message.

## Known gaps

- **Anchors** are searched in the order in which the text is drawn. They
  aren't found when the letters are drawn in another order, across two lines
  or table columns, or in text that is made bold by drawing each letter twice
  in turn.
- **Text that hayro leaves out** isn't found either: in forms nested more than
  50 deep, in tiling patterns, and text that isn't ASCII in a font that can't
  be loaded. Text in an embedded composite font without a `/ToUnicode` map
  has no known characters.
- **Type 3 glyphs** have a box without a height. In **vertical text** each
  advance is taken as 1 em.
- **Form fields** of XFA forms aren't read, only their AcroForm fallback.
- **The stamp** can only have printable ASCII characters.

## Tests

| Command | What it does |
|---------|--------------|
| `make test` | All tests, and a corpus of 99 files that are made in code |
| `make test-corpus` | Fetches 433 real and malformed PDFs at pinned commits, checks them, and runs them |
| `make fuzz` | Fuzzes opening, the anchor search and rewriting, one minute each. Needs a nightly toolchain and cargo-fuzz, see the `Makefile` |
| `SIGNXLINE_BLESS=1 cargo test -p signxline-pdf --test render` | Writes the golden images again. Look at each one before you commit it |

The design is in
[the Plan 1.4 specification](../../docs/superpowers/specs/2026-12-03-signxline-plan-1.4-pdf-engine-design.md).
