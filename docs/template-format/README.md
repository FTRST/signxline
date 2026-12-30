# Write a signxline template

Start with the [mutual confidentiality agreement](example.sxl.json).
It is a complete, fictional example designed for one Letter page.
Save a copy as UTF-8 JSON with the extension `.sxl.json`.
The media type is `application/vnd.signxline.template+json`.

## Try the example

Give the sender two blanks, one for each company. The example calls them
`a` and `b`. Supply their values as a separate object.

```json
{"a":"Copper Kite","b":"Fern Parcel"}
```

Save the object above as `values.json`. From the repository root, run

```sh
cargo run -p signxline-templates --example render -- docs/template-format/example.sxl.json values.json out
```

The arguments are the template, the values file and the output directory.
The program creates the directory if needed and overwrites `document.pdf`
and `tabs.json` there. It uses the bundled fonts and the current UTC time.
Upload the PDF as document `1`. For each role ID in `tabs.json`, use its
object as the corresponding signer's `tabs` in the envelope request.

Each company name appears twice. Each signer gets a signature and a date.
Assign people to the two roles separately. A variable supplies contract
text. A spot reserves room for a signer or for a value set at signing.

## Try a starter agreement

The [library](../../templates/README.md) lists the roles, blanks and limits
of each agreement. No lawyer has reviewed these texts yet. Read the file's
`notice` before use. To try one with fictional values, run

```sh
cargo run -p signxline-templates --example render -- \
  templates/bill-of-sale.sxl.json \
  crates/signxline-templates/tests/files/library/bill-of-sale.json out
```

For another agreement, change both filenames to match. Replace the sample
values in your own copy before sending. To print on A4, change `page.size`
to `a4` in a copy of the template and render again.

## Set up the file

Keep `format` set to `signxline-template` and `version` set to 1.
Use a short title and a BCP 47 language tag such as `en-US`.
The reader checks tag syntax only. It does not consult the subtag registry.
Choose `letter` or `a4` for `page.size`. The defaults are a 72 point
margin, 11 point type and a serif font. Use `font: "sans"` for sans serif.
Set `footer.pageNumbers` to false to hide page numbers.

Include both `roles` and `variables`, even when empty. Give each role a
different name. Use short IDs that start with a lowercase English letter.
Follow it with up to 63 lowercase English letters, digits or underscores.
Use `notice` for instructions to the sender. Credit adapted work in
`sources` with its title, author, URL, SPDX licence ID and any changes.
Neither field appears in the PDF. Put any required printed credit in the body.

## Build the body

The body is a `doc`. Put blocks in its `content` array in reading order.
Each node has a `type`. Put its settings in `attrs`. Omit unused settings.
Known optional attributes may be null.

- Use a `heading` of level 1, 2 or 3. An empty `paragraph` leaves a blank
  line. Set `textAlign` to left, center or right, or let the text set the direction.
- Inside a paragraph or heading use `text`, `variable`, `hardBreak` and `spot`.
  Text and variables take marks such as `"marks":[{"type":"bold"}]`.
  You can add italic and underline. Use each mark once.
- A `bulletList` or `orderedList` holds `listItem` nodes. Start each item
  with a paragraph. Add more paragraphs or lists. Ordered lists start at
  1 by default. Set `start` and choose a numbering `type` from 1, a, A, i or I
  as a string.
- A `table` holds `tableRow` nodes. Each row holds up to 12 `tableCell` or
  `tableHeader` nodes. Fill each with paragraphs or lists. To split the
  width in thirds, use `"colwidth":[1]` and `"colwidth":[2]`. Omit both
  for equal widths. Each weight must be a whole number from 1 to
  4,294,967,295. Cells cannot span rows or columns.
- Use `horizontalRule` for a line. Wrap a signature block in
  `keepTogether` so it stays on one page if it fits. Put this wrapper
  and any `pageBreak` directly in the document.

## Fill the blanks

Give each variable an ID, a label and a type. Add help if needed.
Supply strings even for numbers. Empty or missing values use the default.
A blank is required unless you set `required` to false. An optional blank
without a value prints nothing. A draft shows missing values in brackets.

| Type | Input and display |
|---|---|
| text | One line. Braces and HTML print literally. |
| multiline | Each line break starts another line. |
| choice | Supply one of the distinct strings in `options`. |
| date | Supply YYYY-MM-DD. Also display as MM/DD/YYYY, DD/MM/YYYY or DD.MM.YYYY. English adds MMMM D, YYYY and D MMMM YYYY. |
| number | Use digits with an optional leading sign and optional decimal fraction. Keep `plain` or use `grouped` in English for 1,234.50. |

Set the display style in `format`. A variable node refers to the ID.
Typing braces in a text node never creates a variable.

## Reserve signing space

Give each spot a fresh ID, a role ID and a kind. Write the purpose beside it.
Use `sign` or `initial` for signatures or initials. The server supplies
`date`, `name` and `email`. Give `text` and `checkbox` a question in `label`.
A label is optional for `title` and `company`. Only these four kinds take
`required`. It defaults to true except for checkboxes. A required box
must be ticked. You can set a whole point width from 24 to 400 except
on signatures and checkboxes.

## Check before sending

Use the [version 1 schema](v1.schema.json) for structure. Reject unknown
fields. Refuse newer versions. Never drop a node you cannot display.
Also check these rules in the reader and when filling or laying out the file.

- Reject repeated JSON keys. Check language tags and licence IDs.
  Check ID uniqueness within each kind, role names and every reference.
- Check spot settings by kind. Leading rows made entirely of header cells
  repeat on each page, unless they take more than half of it or a row
  would have to be split for them. Keep spots out of them. Match row
  lengths and column weights. Give all columns a weight or none.
- Stop Roman lists at 3999. Nest lists at most six deep.
- Check defaults and values against their types, calendar dates and
  language. Reject unknown value keys, control characters and forced
  changes of direction. Only multiline values allow line breaks.
- Limit the file to 2 MiB, nesting to 32 levels, the body to 20,000
  nodes and spots to 1,000. Allow 10,000 characters per value and
  1 MiB in all. Count repeated text each time toward the 2 MiB filled
  text limit. Before expansion, check that the filled document has at most
  100,000 inline elements. Count each text run, hard break and spot once.
  Check that spots fit and the result fits in 500 pages.
