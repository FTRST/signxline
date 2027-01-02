# Responsive signing: images, merged cells, and list, radioGroup and note fields in HTML sources (#116)

Status: agreed with the maintainer on #116 (2027-01-01 22:24 UTC); §10
records his answers. The claim on #116 is confirmed (label `claimed`,
2026-12-31).

Sources: main at c269ff16; the Plan 2.4 design
(`2026-12-27-signxline-plan-2.4-responsive-signing-design.md`, §4, §4.1, §6,
§8), D-0241, D-0244, D-0246, D-0249; the public pages
[Responsive signing](https://developers.docusign.com/docs/esign-rest-api/esign101/concepts/responsive.md)
and [Setting tabs in HTML documents](https://developers.docusign.com/docs/esign-rest-api/esign101/concepts/responsive/setting-tabs.md);
the pinned v2.1 spec (`listTabs`, `radioGroupTabs`, `noteTabs`); the pinned
node example 038 (`demo_documents/order_form.html` at 079c5eb2).

## 1. Purpose

Plan 2.4 refuses five things in `documents[].htmlDefinition.source` with a
400 that names them, because dropping any of them would change what the signer
sees. This item makes each of them work in both views that come from the one
layout (D-0240): the PDF of record, with its tabs at the spots, and the
reflowed view of the signing page.

### 1.1 Done when

- `<img src="data:image/png|jpeg|gif;base64,…">` is shown in the PDF and in
  the reflowed view, at the same size ratio, from bytes the server decoded
  and wrote again itself.
- `colspan` and `rowspan` (2 to 12) lay out as merged cells in the PDF and in
  the reflowed view. Example 038's `colspan="3"` no longer stops it (its
  formula tabs still do, as the matrix says).
- `data-ds-type="list"`, `data-ds-type="radioGroup"` and `data-ds-type="note"`
  tags, and JSON markers for `listTabs`, `radioGroupTabs` (`{{"groupName": …,
  "value": …}}`, as the public page shows) and `noteTabs`, become the same
  tabs a JSON request would make. Each passes the tab rules those types
  already have.
- The matrix row, D-0241, D-0244, D-0246 and D-0249 say what changed. The
  refusal messages that named these five are gone, and tests pin every new
  refusal.

### 1.2 Out of scope

- Formula tabs (refused everywhere), smart sections, and image links of any
  kind (`http:`, `https:`, `cid:`, relative URLs): the public page says HTML
  sent directly takes images as base64 only, and the server makes no outside
  requests.
- `map` and `area` (clickable regions) stay refused: a link in the reflowed
  view isn't clickable (D-0241), so they would mean nothing.
- `background-image` and other CSS images: styles other than the checked ones
  are dropped, and a picture dropped without a word would change the page, so
  a style naming an image is refused by name (new, §3.4).
- Template sources (Plan 2.2 format). These are additions to the resolved
  document only, like `number` today; a native template still refuses them.

### 1.3 What would make this a failure

- A picture, a merged cell or a choice that the PDF and the phone view show
  differently.
- Sender image bytes sent to a signer's browser or into the PDF as they came,
  so that a crafted file reaches a decoder other than ours.
- A stored document that an older server reads as an error in the middle of a
  rolling upgrade.
- A list or radio value that a signer can choose on the phone but the PDF
  doesn't show, or the other way round.

## 2. Approaches

1. **Extend the resolved document (chosen).** An `image` block, `colspan` and
   `rowspan` on cells, and three spot kinds (`list`, `radio`, `note`) join
   the model of `signxline-templates`, marked as the resolved document's only.
   The page layout, `reflow_tree`, `html(&Filled)` and the signing app learn
   them. One layout keeps both views equal, as D-0240 asks.
2. Keep refusing images and merged cells, and add only the three fields. Less
   work, but example 038 keeps failing on its `colspan`, and images are the
   most asked-for part of an HTML document (logos).
3. Pass images through to the signing page as `data:` URLs. Rejected: it
   sends sender bytes to every signer's browser unchecked (§7).

## 3. Images

### 3.1 What is read

- `<img>` with `src` `data:image/png;base64,…`, `data:image/jpeg;base64,…`
  or `data:image/gif;base64,…`. Any other scheme or media type is refused by
  name (`img src must be a data: URL of a PNG, JPEG or GIF image`). Only the
  first frame of a GIF is shown. Our choice: an animated picture can't be
  part of a PDF of record.
- `alt` becomes the image's text in the PDF's tags and in the reflowed view
  (at most 200 characters, no control or direction characters, like
  `title`). Without `alt` the image is decorative (tagged as an artifact,
  `alt=""` in the view).
- `width` and `height` (whole CSS pixels, read as points: 1 to 10000) size
  it. With one of them the other keeps the picture's ratio. With neither,
  the picture's own pixel size is used, at 72 per inch. In every case it is
  made smaller, keeping its ratio, to fit the width of its column and the
  height of one page.
- The `style` attributes `width`/`height` are treated as above when they are
  plain `px` or `pt`; anything else that sizes an image is refused by name,
  as for text (D-0241).
- An image inside a paragraph or a cell starts a block of its own at that
  place (our choice: the layout has no inline images, and a logo next to
  text still shows, one line lower). An image inside a heading, a list item's
  text or a table header is allowed the same way.
- An image with a field attribute (`data-ds-type`) stays refused, like every
  other refused-then-allowed tag (D-0246 rule).

### 3.2 Decoding and limits

- The bytes are decoded in the render worker child (D-0247) with the `image`
  crate, already in Cargo.lock, with limits set before decoding: at most
  4096 × 4096 pixels and 16 million pixels each, 64 MiB of decoded pixels for
  the whole source, and at most 100 images. The base64 counts toward the
  2 MiB source limit already (D-0248), so no separate byte limit is needed.
- Each picture is written again by the worker as an 8-bit PNG (with alpha
  when it has any) or, when it was a JPEG, as a baseline JPEG at quality 90.
  Only these rewritten bytes are stored and used. A file that fails to
  decode is a 400 naming the image's place (`documents[0].htmlDefinition.source:
  image 2 can't be read`).

- Built (the decoder): `signxline-templates/src/picture.rs`,
  `read_data_url(src, room)`. It turns on the `jpeg` and `gif` features of the
  `image` crate, whose decoders (`zune-jpeg`, `gif`) krilla already brings:
  Cargo.lock gains no package. The size is read from the header first and
  checked against 4096 a side, 16 million pixels and the room the source has
  left, before any pixel is decoded. The media type is matched without regard
  to case, `image/jpg` is read as `image/jpeg`, and `;base64` must be the only
  parameter. A PNG or GIF is written again as an 8-bit PNG (RGB, or RGBA when
  the picture has alpha), a JPEG as a JPEG at quality 90.
- Found in the security review: the rewritten bytes carry no Exif data, so a
  picture whose Exif data asks for a turn (a phone's photo, orientation 6)
  would have come out on its side, while a browser showing the sender's own
  HTML turns it (`image-orientation: from-image`). The decoder now reads the
  orientation from the header and turns the pixels before writing them
  again; the pixel size kept is the turned one, so `width` and `height` keep
  the ratio the browser shows. Exif data that can't be read turns nothing.
  Test: `picture::tests::a_picture_is_turned_the_way_its_exif_data_says`.
- Built (the reader and the PDF): `Block::Image { attrs: Figure }` in the
  resolved document (format, the rewritten bytes in base64, pixel size, the
  size asked for in points, `alt`), and `Filled::has_pictures` makes it
  version 2. The reader reads `src`, `alt`, `width` and `height` on `<img>`
  and nothing else of it; a blank `alt` is no `alt`. Our choices beyond §3.1:
  a size kept from the ratio that passes 10000 shrinks both sides together;
  the rewritten bytes of all pictures are at most 8 MiB (`Limit`), since they
  can be larger than the source's and are kept in the document row; the
  style properties that size a picture (`width`, `height`, their `min`/`max`
  and logical forms, `aspect-ratio`, `object-fit`, `object-position`,
  `transform`, `scale`, `zoom`, `clip`, `clip-path`) are refused on `<img>`
  by name instead of the plain `px` form being read, so one way sizes a
  picture. An `<img>` inside a heading stays refused (a heading holds no
  block); in a paragraph, list item or table cell it is a block of its own.
  `removeEmptyTags` counts an `<img>` as content. The layout makes the
  picture smaller, keeping its ratio, to fit its column and one page, draws
  it without smoothing (PDF/A forbids it) and tags it `Figure` with its
  `alt`, or as an artifact without one. The reflowed tree and `html()` write
  the node of §3.3. The image route and the signing app's node are built
  too: `Filled::pictures()` lists the pictures in the order the tree numbers
  them, the route answers picture `n` of a document the signer may read in
  the reflow step (404 past the last one, for a document without a reflow
  or one the signer can't see), and the app draws `<img class="picture">`
  from that route with `alt`, `width` and `height`, made smaller to fit the
  screen. The app refuses an `image` node with content, a number below
  zero, a size outside 1–10000 or no `alt` string (the pages show instead).
  CSS pictures are refused as §3.4 says.

### 3.3 Where the bytes are kept and how they are shown

- In the stored resolved document (`reflow_document`), as base64 of the
  rewritten bytes, with the picture's pixel size and its layout box. No new
  table: the document row already holds the source, which is at most 2 MiB.
- PDF: drawn by krilla (already in the tree) at the laid box, as part of the
  same layout, tagged as a `Figure` with `alt`.
- Reflowed view: the tree has `{"type": "image", "ref": <n>, "width": …,
  "height": …, "alt": …}`. The signing app fetches the picture from a new
  route, `GET /signing/api/sessions/{id}/documents/{doc}/reflow/images/{n}`,
  with the same access as the reflow fetch, and gets the rewritten bytes
  with a fixed `Content-Type` (`image/png` or `image/jpeg`),
  `X-Content-Type-Options: nosniff`, `Content-Disposition: inline` and the
  signing page's CSP (`img-src 'self'` already allows it). The previews of
  `ResponsiveHtml_Post…Preview` write `<img alt="…" width height>` with a
  `data:` URL of the rewritten bytes, since they are one HTML string
  returned to the sender.

### 3.4 CSS images

`background-image`, `list-style-image`, `border-image`, `content` with
`url(…)` and any other declaration with `url(…)` in an inline style are refused
by name. Today the other declarations are dropped; dropping these would hide
a picture the sender meant to show.

Built: an inline-style declaration whose value calls `url`, `src`, `image`,
`image-set`, `-webkit-image-set`, `cross-fade`, `-webkit-cross-fade`,
`element` or `-moz-element` is refused, whatever the property: "The style
background shows a picture with url(…), which isn't read: use <img> with a
data: URL." A name inside quoted text, after `#` or `@`, or one that only
ends in `url` (`myurl(…)`) isn't a function call and is dropped like any
other look. Gradients (`linear-gradient(…)`) are drawn by the browser, hold
no sender picture, and stay dropped (our choice). `<style>` elements stay
ignored as a whole, as today.

## 4. Merged cells

- `colspan` and `rowspan` take a whole number 1 to 12, in digits only.
  `0`, blank, a sign, leading zeros, or a value that isn't a number is
  refused by name. The table has as many columns as its widest row, spans
  counted (1 to 12, D-0248); a row that is short at its end gets empty
  cells there, as before and as a browser leaves the space blank. Once
  `rowspan` comes in, a row must be filled exactly once the spans coming
  down from the rows above are counted: a table that leaves a hole inside a
  row or overlaps is refused by name, naming the row (our choice: a browser
  fills holes with nothing and moves cells, and the signer would see a
  different table than the sender).
- Built: `colspan` and `rowspan` in the reader, the model, the PDF layout
  (a merged cell has no rule inside it), `html()`, the reflowed tree and the
  signing app. The reader places cells on the grid as a browser places
  them, each in the first column no cell from above covers, and refuses by
  name, naming the row: a cell that overlaps one coming down from a row
  above, a `rowspan` that reaches below the table's last row, and an empty
  column before a column a cell from above covers. An empty column at a
  row's end gets an empty cell, as before. Columns brought down by a span
  count toward the 12. A `<tr>` without cells is kept when the table has a
  cell spanning rows, since a browser counts it and the spans need it;
  otherwise it is left out, as before. The layout refuses the same three
  cases, for documents that don't come from the reader.
- PDF rules: a row's top and bottom rules stop where a cell spanning rows
  passes, and the rules between cells follow each row's cells, so a cell
  spanning rows has no rule inside it either way. A row that cells from
  above cover completely is allowed and gets its padding, as an empty row.
- The PDF's structure tags carry the span too: a merged `TD`/`TH` has the
  table attribute `ColSpan` (and `RowSpan` once that is built), as PDF/UA
  asks, so a screen reader doesn't misplace the columns after it.
- The model: `Cell` gains `colspan` and `rowspan` (default 1, left out of
  the stored JSON when 1, and `null` read as 1 as the template format
  allows), and `colwidth` becomes one width per spanned column, as the
  template format's editor has it. The layout refuses a `colwidth` whose
  length isn't the span. A native template still refuses spans other than
  1 (its schema keeps `maximum: 1`).
- PDF: a cell spans the widths of its columns. Rows joined by a `rowspan`
  are one unit on a page: they move to the next page together, and a group
  taller than one page is `UNABLE_TO_LOAD_DOCUMENT` naming the document
  (our choice; a cell split between pages would break its text in two
  places).
- Reflowed view: a `tableCell`/`tableHeader` node carries `colspan` and
  `rowspan` when they aren't 1, and the app renders them as such. `html()`
  writes them as attributes.
- A field inside a merged cell is placed as in any cell.

## 5. Fields: list, radioGroup and note

Each is a new spot kind of the resolved document. A spot becomes the tab of
its type with the same rules as a JSON tab of that type (D-0145, D-0354
account switches included): an account that turned list, radio or note
fields off is refused as for JSON.

### 5.1 `list` (a drop-down)

- Tag: `<select data-ds-type="list" name="…">` with `<option>` children.
  `value` of each option is the item's `value`, its text the item's `text`
  (both required, at most 100 characters; our choice, as `listItems` has no
  documented limit on the page — see §9), `selected` pre-selects it (at most
  one). 1 to 100 options; `optgroup` is refused by name. The `select`'s
  `required`, `title` and `width` work as for other tags (D-0246).
- Marker: `{{"tabLabel": "X"}}` naming a `listTabs` item of the request,
  whose `listItems` it keeps.
- PDF and view: drawn as a box with the chosen text (empty until chosen).
  The view offers the list as a `select`, the same control the pages use.
- Built: spot kind `list` (`SpotKind::List`, the resolved document only;
  the template format's schema still refuses it). The option text is read
  with its spaces collapsed as a browser shows it; an `<option>` takes only
  `value` and `selected`, and any other attribute (`style`, `label`,
  `disabled`, …) is refused by name, since options are never read as text.
  Text beside the options and tags other than `<option>` are refused;
  `value`, `checked` and `maxlength` on the `select` are refused by name (the
  chosen option carries `selected`). `data-ds-type="list"` on anything but a
  `<select>` is refused. The PDF draws the underline of a text field (the
  list tab itself is drawn by the tab rules, as on pages), and the reflowed
  view shows the signer's `select`; another signer's list is
  `{"other": "list"}`, named "List". A document with a list spot is stored
  as version 2.

### 5.2 `radioGroup` (one choice of several)

- Marker, as the public page documents: `{{"groupName": "G", "value":
  "V"}}` places the radio `V` of the request's `radioGroupTabs` item `G`.
  Every radio of the group needs exactly one marker, and every marker must
  name a radio that exists; otherwise 400 naming the group and value.
- Tag (our choice, the page shows none): `<input type="radio"
  data-ds-type="radioGroup" name="G" value="V">`, `checked` on at most one
  per group. The radios of one `name` form one group for one recipient; a
  group whose radios name different recipients is refused by name.
- The group keeps the rules of JSON radio groups (one value, `selected` on at
  most one, the group's `required`).
- Model: spot kind `radio` with `group` and `value`. Each radio is laid as a
  small square spot in the text where it stands (the same size as a
  checkbox); the group is one `radioGroupTabs` item whose radios sit at
  those spots.
- Built (tags; the marker comes next): spot kind `radio`
  (`SpotKind::Radio`, the resolved document only), one spot per radio with a
  generated ID (`radio_1`, …), since the `name` is the group's. The tag must
  be an `<input>` whose `type` is `radio` (any case); `name` and a `value` of
  1 to 100 characters without control or direction characters are needed,
  `maxlength` and `width` are refused by name. Within a group, two radios
  with one value, two `checked`, or radios of different recipients are
  refused naming the group. `required` (default true) and `readonly` go to
  each radio's `required` and `locked`; `title` names the radio in the text
  view only, as a JSON radio has no `tooltip`. Each spot has the size of a
  JSON radio (12 × 12, D-0003) and the PDF draws no line under it. The API
  turns the radios of one name into one `radioGroupTabs` item, planned where
  the first radio stands, so the tab rules judge it as a JSON group. The
  stored spot of a radio carries the group's name as its label; the signing
  tree finds the radio row at the spot's place whose group has that name,
  and gives `{"field": <group>, "option": <radio's tab ID>}`, which the
  signing page draws as that one radio, labelled with its value. Another
  signer's radio is `{"other": "radio"}`, named "Choice". A document with a
  radio is stored as version 2.
- Built (the marker): `spot_kind(RadioGroup)` is `radio`. The request's
  item must have a `groupName` and each radio a `value` that is not blank,
  is unique within the group and keeps to a field label's characters (the
  value is the radio's name on the phone, the group's name labels its
  spots); otherwise 400 naming `radioGroupTabs[n].groupName` or
  `…radios[i].value`, before a worker is asked (our choice: a marker names
  a radio by its value, so two radios with one value can't both be placed).
  The marker's keys may come in either order; any other key is refused.
  Each radio is a spot with a generated ID; a radio without its marker, or
  with two, is 400 naming the item and the value. A radio tag whose `name`
  is a request group's is refused (the two would merge into one group). The
  item keeps its own fields (`selected`, `locked`, `required`, …) and each
  radio gets the page and place its marker got; anchors are cleared.

### 5.3 `note`

- Tag: `<span data-ds-type="note" value="…">` (or the element's text when it
  has no `value`), with a role or recipient like any field. Marker: a
  `noteTabs` item by `tabLabel`.
- A note is read-only and shows its text to its own recipient, as a note
  tab on pages does in signxline today. In the reflowed view another
  recipient sees `{"other": "note"}`, as for every other field of someone
  else (D-0244), so a note's text stays with its recipient.
- `required`, `readonly` and `maxlength` on a note are refused by name (they
  mean nothing for it).
- Built: spot kind `note` (`SpotKind::Note`, the resolved document only).
  The text inside the element, with its spaces collapsed as a browser shows
  it, or its `value` is the note's text; both at once, neither, only spaces,
  or an element inside the note are refused, and so is `checked` beside the
  three above. The text is never read as text of the page. Its tab has no
  `required`, and the tab rules judge its value as for a JSON `noteTabs`
  item; a `noteTabs` item of the request is placed by its `{{"tabLabel"}}`
  marker and keeps its own value. The spot has a note tab's default size
  (200 wide, three lines) and the PDF draws no line under it, since nothing
  is written there. The reflowed view shows the signer's own note as the
  read-only text the pages show; another signer's is `{"other": "note"}`,
  named "Note", and its text isn't sent. A document with a note is stored as
  version 2.

## 6. Storage and upgrade

- The stored resolved document gets version 2 only when it uses one of the
  new parts; every other document is still written as version 1, byte for
  byte as today. `REFLOW_VERSION` becomes the newest version read (2), and
  `stored_reflow` reads 1 and 2 (built with merged cells:
  `Filled::has_merged_cells`, `html_intake::stored_version`).
- A server older than this change answers 500 for a version-2 document on the
  reflow fetch and the previews (`stored_reflow`), and its layout code would
  never have made one. To keep a rolling upgrade from mixing them, one
  migration with no table change (`SELECT 1;`) carries `-- oldest-server:
  this` (number taken at merge; `0037_reflow_v2` at c269ff16). Agreed
  (§10, answer 2): a `500` in the middle of signing is worse than stopping
  all servers once, and `0035` on main already asks for that in the next
  release. The migration stays one of its own, since #116 may land in a
  later release; its comment says it changes no table, and the changelog's
  "Upgrade" section has a line for it.
- No new column or table.

## 7. Security

- Picture bytes go through one decoder, in the render worker child with its
  CPU, memory and time limits, and only bytes the worker wrote reach the PDF,
  the store and the browser. The image route has a fixed content type and
  `nosniff`, and the signing page's CSP stays as it is.
- Pixel and count limits are set on the decoder before decoding, so a
  decompression bomb stops at the header.
- `alt`, option texts, values, group names and note texts are escaped
  wherever written and pass the control-character checks of `title`.

## 8. Tests

- `signxline-templates`: reader tests for each new tag, attribute and
  refusal; layout tests (merged columns widths, a rowspan group moving to
  the next page, a group taller than a page refused, an image shrunk to its
  column, the ratio kept with one of `width`/`height`); `reflow_tree` and
  `html()` output for each new node; decoding limits (a 5000 × 5000 PNG
  header refused before decoding, a corrupt JPEG refused); GIF first frame.
- API: envelope create with each new field kind as a tag and as a marker,
  the tabs answered by `GET …/tabs`, account switches refusing them; the
  image route (access, content type, `nosniff`, 404 for another recipient's
  document they can't see); the previews with an image.
- Signing: a list chosen and a radio selected through the reflowed view end
  as the same values in the completed PDF as through the pages.
- Signing UI (vitest and e2e): the new nodes render; radios and lists work by
  keyboard.
- Example 038: its source reads without the `colspan` error and stops only
  at its formula tabs.
  Built: it also needed a field without a `width` to narrow to a table
  cell (a number field's usual 120 points are wider than a cell of four
  columns); the narrowed width is the tab's width too (D-0246).

## 9. Decisions

No new IDs: Plan 2.4's block (D-0240 to D-0249) is full, so these amend its
entries in place, and each entry's `Status` line names #116 (§10, answer 1).

| Amends | Choice |
|---|---|
| D-0241 | `img` with `data:` PNG, JPEG or GIF; decoded and rewritten by the worker; limits 4096 px a side, 16 Mpx each, 64 MiB decoded in all, 100 images; first GIF frame; an image starts its own block; `alt` 200 characters; CSS `url(…)` refused by name; `map`/`area` still refused. |
| D-0241 | `colspan`/`rowspan` 1 to 12; the grid must be filled exactly; rows joined by a rowspan stay on one page, a group taller than a page is `UNABLE_TO_LOAD_DOCUMENT`. |
| D-0246 | `list` from `select`/`option` (1 to 100 options, 100 characters each, one `selected`, no `optgroup`); `radioGroup` by the documented marker and by `input type=radio` tags; `note` with `value` or its text, read-only, no `required`/`readonly`/`maxlength`. |
| D-0244 | The reflowed tree gains `image` (with a fetch route) and cell spans; another recipient's note shows as `{"other": "note"}`. |
| D-0249 | Images kept inside the stored resolved document; version 2 only for documents that use the new parts; a fence migration with `oldest-server: this`. |

## 10. The maintainer's answers (#116, 2027-01-01)

1. **Decision IDs:** amend D-0241, D-0244, D-0246 and D-0249 in place,
   naming #116 in each `Status` line. Done.
2. **Rolling upgrade:** the migration marked `-- oldest-server: this`, a
   migration of its own, its comment saying it changes no table, and a line
   in the changelog's "Upgrade" section. Done (`0037_reflow_v2`, §6).
3. **An image inside a paragraph:** a block of its own is acceptable; the
   matrix row says so, so senders know before they try. Real inline
   pictures can be a ticket of their own. Done (D-0241, matrix row).
4. **One pull request:** yes, all five parts in one.

The other choices of §9 are accepted as they are.
