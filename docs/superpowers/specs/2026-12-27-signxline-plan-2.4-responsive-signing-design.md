# signxline — Plan 2.4 Design: Responsive signing

- **Status:** Agreed 2026-12-27. The maintainer answered §12 the same day
  (comment on #14) with a few changes, folded into §3, §4, §4.1, §6, §7 and §8;
  the claim on #14 is confirmed. §12 records the answers. §3 to §9 give the
  rules; the tables, the SQL and each operation's errors are written down in
  the plan. The full-spec pass of 2026-12-29 (§13) checked the storage against
  the migrations, listed the store queries and the contract's operations, and
  gives the order of work; what it changed is in §13.1 (the HTML document is
  laid out at create, stored in the shape of a converted document) and §13.2.
  The maintainer agreed to the pass's three choices on 2026-12-29 (§12.1),
  with one condition on template copies folded into §7.
- **Main taken in (2026-12-29):** once Plan 2.1 (#112) and Plan 3.2 (#117)
  merged, the branch took `main` at `e5bdccb` in one merge commit (conflicts
  resolved once, the tested commits of Tasks 1 to 9 kept). With it the
  migration became `0029_reflow.sql`; `Tx::document_reflow` takes the
  envelope kind like every other document method of Plan 2.1; and under Plan
  3.2's rights the four `ResponsiveHtml_*` operations need membership only
  and reach other senders' envelopes the caller can see, as
  `Documents_GetDocuments` does (our choice: they change nothing).
- **Item:** [Plan 2.4](../../paths/plan-2.4-responsive-signing.md), issue
  [#14](https://github.com/occupysaas/signxline/issues/14)
- **Parent:** [roadmap](2026-11-06-signxline-roadmap-design.md) §3.6 and §7.2;
  [breakdown](2026-11-06-signxline-breakdown-estimates.md) §3
- **Beside it:** [Plan 2.2](2026-12-26-signxline-plan-2.2-template-format-design.md)
  (merged; the template format and its resolved document),
  [Plan 1.5](2026-12-23-signxline-plan-1.5-signing-experience-design.md)
  (merged; the signing app and its budget), and Plan 2.1 (merged as pull request #112 — its
  envelope-from-template path copies a template's document rows, which is
  where template-sourced documents come from, §13.2)
- **Sources:** the code of `main` at `f865421` (the first draft read `db89909`;
  the branch took `main` at `e5bdccb`, with Plans 2.1 and 3.2, afterwards)
  and of `plan-2.1-templates-api` at the head of pull request #112; DocuSign's MIT-licensed
  `esignature.rest.swagger-v2.1.json` at commit
  `858a3ae59b0edbc8beea4fa3a6d7fe803833dd68` (the file of `api/README.md`);
  public pages read 2026-12-27:
  - `/docs/esign-rest-api/esign101/concepts/responsive/` and `responsive/setting-tabs/`
    (the allowed element, attribute and CSS lists)
  - `/docs/esign-rest-api/how-to/creating-signable-html/` and `how-to/converting-pdf/`
  - the API reference for `documents[].htmlDefinition`
  - the MIT-licensed example `lib/eSignature/examples/responsiveSigning.js` and
    `demo_documents/order_form.html` of `code-examples-node` at the commit of
    `tests/conformance/pins.toml`
  - the template format design (2.2) and the signing experience design (1.5)

  No DocuSign account, signing page or email was looked at.
- **Decision IDs:** D-0240 to D-0249.
- **How this was written:** drafted with Claude against the code and the
  sources above; the pull request says so.

## 1. Purpose

A signer on a phone reads a contract written for a phone: the text wraps to
the screen and each field stands in the line where it belongs. PDF documents
keep the page view of Plan 1.5. A document gets this reflowed view when it was
made from a template's resolved document, or sent with an HTML source in
`documents[].htmlDefinition.source` (DocuSign's "responsive signing").

### 1.1 Done when

1. An envelope with a document sent as HTML (`htmlDefinition.source`) can be
   signed on a 390×844 viewport: the text reflows, its fields are inline
   controls, values are saved as today, and the finished PDF has every value
   in its spot.
2. An envelope made from a template shows the same reflowed view from the
   resolved document stored with the envelope, not from the template. Plan 2.1
   merges first; this plan then adds one test that goes from a template
   through the API to the reflowed view, so the pull request can say
   `Closes #14`.
3. `htmlDefinition` is accepted on envelope create, and the four envelope
   `htmlDefinitions` operations answer (§5).
4. The page view and simple mode still work for the same documents (the
   mobile-friendly toggle), and axe reports no WCAG 2.2 AA failure on the
   reflowed view. A document's reflow tree is fetched when that document is
   opened, as its page images are, not carried in the content answer.
5. The app's budget holds: JS and CSS under 150 KB gzipped, lazy parts
   included; usable within the 5 s target on the Moto G profile.

### 1.2 Out of scope

- Basic responsive signing: `source: "document"` with bytes stays as today —
  the whole `htmlDefinition` is ignored and logged, and the signer sees the
  document's pages (a published example sends it that way; matrix row). Without
  bytes it is refused by name (§3).
- Smart sections: `displayAnchors` and `displayAnchorPrefix` (collapsible,
  collapsed and hidden sections). Refused by name (§3).
- Template operations for `html_definitions` and previews (four operations):
  they need the templates of Plan 2.1 and come with it.
- `numerical`, `firstName`, `lastName`, `radioGroup`, `list` and `note` tabs
  in HTML sources, images, merged cells and formula tabs: refused by name
  (§4). A follow-up issue asks for images, merged cells, `list`, `radioGroup`
  and `note`. Example 038 (`responsiveSigning.js`) needs formula tabs, which
  are refused everywhere, and a `colspan`, so it doesn't run yet; the matrix
  records that. `number` is a spot kind of the resolved document only (§4).
- Styles, images, links and scripts in HTML sources; merged table cells; RTL
  beyond what our own reflowed layout does (DocuSign's responsive signing
  doesn't support RTL; ours reads the text's direction per paragraph).
- Anything learned from a DocuSign account, signing page or email.

### 1.3 What would make this a failure

- Sender HTML runs as code in the signing page's origin; a session token or
  another document is read from it.
- A signer signs text that differs from what the sender sent: a tag, a
  section or a tab dropped without a word.
- A field shows in the reflowed view but its value never reaches the tab, or
  the finished PDF places it beside other text than the phone showed.
- The reflowed view blows the app's 150 KB budget.

## 2. Approaches

### 2.1 One resolved document for both sources (D-0240)

The template format's resolved document is the one model for what a signer
reads (2.2 §6): blocks, inline text with marks, and spots. A template already
renders its PDF and its tabs from it. This plan adds to
`signxline-templates`:

- `html(&Filled) -> Result<String, RenderError>`: the reflowed document as
  HTML, for the previews and the GET operations;
- a JSON form of the same tree for the signing app (§6), whose field nodes
  carry the tab's ID.

Template-sourced documents already have a `Filled`: the stored one (§7).
HTML-sourced documents are read into the same model at envelope create (§4),
and the document is laid out by `signxline-templates` when it is created or
replaced, not by Gotenberg at send (§13.1). So the PDF of record, its tabs at the spots, the reflowed text and
the htmlDefinitions previews all come from one layout.

Why not sanitized HTML served as its own tree, with Gotenberg making the PDF
(D-0177): tabs in the PDF would come from coordinates or anchors and tabs on
the phone from HTML positions, two layouts that can disagree. Why not a
second HTML renderer: the template renderer already makes PDF/A-2b with
tagged text, spots and tabs; a second one doubles the work and the bugs.

### 2.2 What a sender sends

```json
{
  "documents": [{
    "name": "Order form.html",
    "documentId": "1",
    "htmlDefinition": {
      "source": "<h1>Order</h1><p>Item: <input data-ds-type=\"text\" name=\"item\" data-ds-recipient-id=\"1\"/></p><ds-signature data-ds-role=\"Signer\"/>",
      "maxScreenWidth": "800",
      "showMobileOptimizedToggle": true
    }
  }],
  "recipients": { "signers": [ { "recipientId": "1", "roleName": "Signer", "name": "…", "email": "…" } ] }
}
```

A document with `htmlDefinition.source` HTML has no bytes of its own: no
`documentBase64` or `fileExtension` (D-0242; the contract's `document` has no
`contentType`). An HTML document
sent as bytes (`.html` with `documentBase64`, no `htmlDefinition`) stays as
today: Gotenberg converts it at send (D-0177), page view only.

### 2.3 The signer's path

A document that has a reflowed form opens in it when the screen is narrow
enough (§6); the mobile-friendly toggle switches between the reflowed view
and the page view. Simple mode and all the steps of Plan 1.5 are unchanged:
the same fields, the same values, the same finish and revision.

## 3. `htmlDefinition` on envelope create (D-0242)

The pinned swagger has no `htmlDefinitions` field on `envelopeDefinition`: the
object is `documents[].htmlDefinition` (the brief's `htmlDefinitions` names
the family). Its fields, as the swagger gives them:

| Field | Here |
|---|---|
| `source` | Required. HTML code: the document's source (§4). `source: "document"` with bytes (`documentBase64` beside it) keeps today's behaviour: the whole `htmlDefinition` is ignored and logged, and the signer sees the document's pages — the converting-PDF how-to sends it that way. `source: "document"` without bytes is 400 naming `source`. *Review round:* no `source` at all (absent, `null` or blank) reads like `source: "document"`, so an empty object beside bytes is ignored as before this plan. HTML together with bytes is 400 naming both. Text with no element in it is 400 naming `source`. |
| `maxScreenWidth` | Whole pixels, 1 to 10000, optional. Screens wider than this get the page view by default; absent means reflowed at every width. |
| `showMobileOptimizedToggle` | Optional boolean (or `"true"`/`"false"` in any case), default true. False hides the toggle. Blank text asks for nothing, like the other optional fields (review round 3, finding 12). |
| `headerLabel` | Optional plain text, 1 to 200 characters, shown above the reflowed text. An HTML tag in it is refused: `headerLabel` must be text. |
| `removeEmptyTags` | Optional comma-separated names of block tags of §4 (`p`, `div`, `h1`–`h6`, `ul`, `ol`, `li`, `table`, `tr`, `td`, `th`, `blockquote`). A listed tag with no text in it (children included) is removed. |
| `displayAnchors`, `displayAnchorPrefix` | For an HTML source: `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming the field (smart sections). A hidden section that became visible would show text the sender hid. With `source: "document"` and bytes the whole object is ignored, as above. |
| `displayOrder`, `displayPageNumber`, `documentGuid` | Ignored and logged: they place or name a section of a paged document. |
| `documentId` | If present it must equal the document's ID, else 400 naming `documentId`. |

A document with `htmlDefinition` HTML has no bytes of its own: `documentBase64`
or `fileExtension` beside it is 400 naming both. A document
with bytes and no `htmlDefinition` is as today; so is a document with neither.
`htmlDefinition` works the same on create, on replace documents and on a
draft's documents. Every refusal is 400 with the field, tag, attribute or
kind named.

## 4. HTML sources: what is read (D-0241)

The HTML is parsed with an HTML5 parser and mapped, node by node, into the
resolved document model. DocuSign's allowed element list (the setting-tabs
page, "Supported HTML, attribute, and CSS elements") is walked tag by tag:
every tag there keeps its text, as a block, a mark or plain inline text, or is
refused by name; a tag outside the list is refused by name. Styles, images and
links are not kept (D-0247).

**Kept, mapped**

| HTML | In the model |
|---|---|
| `h1`–`h3` | Heading, level 1–3; `h4`–`h6` → Heading level 3 |
| `p`, `div`, `blockquote`, `section`, `article`, `header`, `footer`, `main`, `nav`, `aside`, `figure`, `figcaption`, `address`, `center`, `pre` | Paragraph, each a block |
| `ul`, `ol`, `li`, `menu`, `dir` | lists; an `ol` keeps `start`; `menu` and `dir` are a `ul` |
| `dl`, `dt`, `dd` | `dl` is a block; `dt` and `dd` are paragraphs in it |
| `table`, `thead`, `tbody`, `tfoot`, `tr`, `th`, `td` | tables; `th` is a header cell; `caption` is a paragraph before the table |
| `hr` | HorizontalRule |
| `br` | HardBreak |
| `b`, `strong`; `i`, `em`; `u` | marks bold, italic, underline |
| `span`, `a` | text only; `a`'s `href` is dropped (a link isn't clickable in the reflowed view) |
| `abbr`, `acronym`, `bdi`, `big`, `cite`, `code`, `data`, `dfn`, `font`, `ins`, `kbd`, `label`, `mark`, `q`, `samp`, `small`, `time`, `tt`, `var` | inline text kept, no mark |
| `html`, `head`, `body`, `col`, `colgroup`, `wbr` | structure that carries no text: ignored |
| `ds-signature` | spot, kind `sign` |
| any element with `data-ds-type` | spot of that kind: `sign`, `initial`, `date`, `name`, `title`, `company`, `email`, `text`, `number`, `checkbox` |
| `{{"tabLabel": "X"}}` in text | a spot at the tab of the request's tabs whose `tabLabel` is X (§4.1) |

**Refused, naming the tag**

- `sub`, `sup`, `s`, `strike`, `del`: dropping them would change what the text
  says (`10<sup>2</sup>` would become `102`, and struck-out text would come
  back).
- `details`, `summary`: they show or hide text.
- form controls: `select`, `textarea`, `button` without `data-ds-type`,
  `input` without `data-ds-type`, `form`, `fieldset`, `legend`, `datalist`,
  `optgroup`, `option`, `output`, `meter`, `progress`, `keygen`.
- images and maps: `img`, `map`, `area`.
- `ruby`, `rp`, `rt`, `menuitem`.
- `script`; and any tag outside DocuSign's allowed list (`svg`, `iframe`,
  `object`, `embed`, `video`, `audio`, `canvas` among them).
- a `data-ds-type` value outside the ten kinds, naming the kind.
- inline `display: none` and `visibility: hidden` in a `style` attribute,
  naming the property: they would show text the sender hid. The other
  declarations of a `style` attribute are dropped and the text kept.
- `colspan` and `rowspan` other than 1 (a merged cell would vanish into one
  cell).

**Ignored and logged**: `<style>` elements and their content (only inline
styles are applied, per the setting-tabs page, so no text is lost), `head`'s
`meta` and `title`, `class`, `id`, and `data-*` attributes other than those
below.

A spot element's attributes: `data-ds-role` or `data-ds-recipient-id`, at most
one of them (both is 400 naming the element). With neither, the spot goes to
the envelope's only signer; with several signers it is 400 naming the element.
`data-ds-type` (or the `ds-signature` tag); `name`, optional, 1 to 60
characters (the tab's `tabLabel`, and its label when `title` is absent; when
absent a label is generated); `title` (the label the signer reads, 1 to 200
characters); `required` (default true, as DocuSign's HTML table has it; a
checkbox defaults to false); `width` (whole points, 24 to 400); `value`,
`checked`, `readonly` and `maxlength` where the tab type already has the
matching field in our API (the same tab sent as JSON can have them). Refused
by name: `disabled`, `pattern`, the conditional attributes
(`data-ds-conditional-parent`, `data-ds-conditional-value`) and the shared
ones (`data-ds-shared`, `data-ds-shared-require-initial`), as JSON tabs refuse
them. A `data-ds-role` names the recipient whose `roleName` is that value;
`data-ds-recipient-id` names the recipient by ID. A role or ID that matches no
recipient, or a role name that matches several, is 400 naming it.

`<ds-signature …/>` is not self-closing in HTML5: the parser makes the text
after it its child. The element is treated as empty and that content stays
after it, as the sender wrote it (a test).

### 4.1 Tabs in HTML sources (D-0246)

Two ways, as the public pages describe:

- **HTML tags**: the spot element names its kind, recipient and `name`. Its
  tab's `tabLabel` is the element's `name`; without one, a label is generated.
- **JSON markers**: `{{"tabLabel": "X"}}` in the text places the tab named X
  from the request's tabs on this document. Its kind must be one of the ten
  kinds; its position fields (`pageNumber`, `xPosition`, `yPosition`,
  `anchorString`, …) are ignored for this document. Each such tab needs
  exactly one marker: a tab of the document with no marker is 400 naming its
  `tabLabel`, and when it has an `anchorString` the message says that anchors
  don't work in HTML sources; a marker naming no tab, or several, is 400
  naming X.

A tab of an HTML-source document cannot be given a position: `pageNumber`,
`xPosition`, `yPosition` and `anchorString` are ignored for a tab that has a
marker (matrix row), and its type must be one of the ten kinds.

When a draft's document is replaced by an HTML source, the sender's fixed
tabs on it are deleted (their places were on the old pages). Those deleted
tabs clear the marks of the documents with `transformPdfFields`, as the same
tabs deleted through the tabs operations would, even when the source places
no field of its own (review round, finding 1). The placed tabs are checked
one by one against the rows planned before them, which are kept as a running
list rather than copied again for each tab, so placing n fields copies n
rows, not n² (finding 5).

### 4.2 Limits (D-0248)

The template format's numbers, where they apply (2.2 §4): source HTML 2 MiB
of UTF-8; nodes 20,000 and depth 32; lists inside lists 6; spots 1,000; the
text after filling 2 MiB; inline elements after filling 100,000. Over a
limit: 400 naming the limit. A document whose layout fails is
`UNABLE_TO_LOAD_DOCUMENT` with its ID, as a template is today.

### 4.3 Settled in the reader (Task 4)

The reader is `read_html` in `signxline-templates` (`src/html_source.rs`).
Where §4 left a detail open, the code settled it as follows. These are our
choices, to point out to the maintainer:

- **Parser.** `html5ever` 0.39 builds the tree by the WHATWG rules into a
  small arena of our own: no DOM package (`markup5ever_rcdom` is not meant
  for production use). 0.39 rather than 0.40, since 0.40 would bring a
  second version of `phf` into the lock file. The new packages (`html5ever`,
  `markup5ever`, `tendril`, `web_atoms`, `string_cache`, their code
  generators, `precomputed-hash`, `new_debug_unreachable`) are MIT or
  MIT/Apache-2.0.
- **The parser is stopped early.** Each tag costs the parser time in
  proportion to how deeply it is nested, and the parser sets no limit of its
  own, so 2 MiB of nested tags would take minutes. The source is fed in
  steps of 1 KiB, and reading stops once the tree has more than 20,000 nodes
  or is more than 128 deep (four times the limit, since the parser can still
  move nodes up; the walk applies the exact limit of 32). Nothing in the
  reader recurses deeper than that.
- **More hidden text refused.** Besides `display: none` and
  `visibility: hidden`: `visibility: collapse`, `content-visibility: hidden`,
  `opacity: 0`, `font-size: 0` and the `hidden` attribute. A `style` with a
  backslash escape in it is refused, since an escape can spell `display`.
  CSS comments are removed before reading. *Review round:* the styles that
  do what the refused tags do are refused too: `text-decoration` or
  `text-decoration-line` with `line-through`, `vertical-align: sub` or
  `super`. The log names a dropped attribute or style property only when it
  is in a fixed list (`other attributes`, `style other` otherwise), so no
  text the sender wrote reaches the log; a refusal's message cuts the
  element path, like its text, at 300 characters.
- **`<link>` and `<base>`** are ignored and logged, like `<style>`: no
  outside stylesheet is applied.
- **Where blocks can stand.** Headings, rules and tables stand only at the
  top, as the layout places them: inside a list, a table cell or a heading
  they are refused, naming the tag. A paragraph inside a heading becomes a
  line of it.
- **Lists.** `ol` keeps `start` (1 to 65535) and `type` (`1`, `a`, `A`, `i`,
  `I`); `reversed` is refused, since the numbers would change. Text or a
  tag other than `li` directly inside a list is refused. `dl`, `dt` and `dd`
  are paragraphs.
- **Tables.** Rows come from the table and from `thead`, `tbody` and
  `tfoot`, in order. A short row gets empty cells, as a browser leaves the
  space blank. Leading rows of only `th` cells repeat on each page, so a
  field in them is refused. `li`, `tr`, `td` and `th` outside their list or
  table (the parser drops those tags) are paragraphs.
- **White space** is shown as a browser shows it: runs are one space; `pre`
  keeps its spaces and each newline is a break. A paragraph with nothing in
  it is dropped (a browser gives it no height); an empty list item or cell
  keeps an empty paragraph, so it keeps its place.
- **Fields.** A field's tab label is its `name`; two fields with the same
  name are refused (DocuSign would make them share a value). Without a
  name the label is `<kind>_<n>`, the first number not already used by a
  name or a marker tab. `required` is true for an empty value, `true` or
  `required`, false for `false`, and refused otherwise. A role in the
  resolved document is a recipient with fields; its name is the recipient's
  `roleName`, or `Recipient <id>`. The tab the reader returns carries the
  tag's `tabLabel`, `tooltip` (from `title`), `required`, `value`,
  `selected` (`checked`), `locked` (`readonly`) and `maxLength`
  (`maxlength`) unchecked, and the API judges them by the rules of the same
  fields sent as JSON (Task 6).
- **Markers.** Only `{{` followed by `"tabLabel"` starts a marker; other
  `{{` text is kept as text. A marker's object has `tabLabel` and nothing
  else.
- **Language.** `<html lang>` when it is a language tag, else the
  document's setting.
- **Places.** A problem's place is the element's path, such as
  `/html[1]/body[1]/p[2]/sup[1]`; a tab without its marker is
  `tabs/<index>`.
- **The two limits after filling** (text 2 MiB, 100,000 inline elements)
  can't be reached once the source and node limits hold; they stay as a
  backstop, untested at the edge.
- **Sizes (settled in Task 11's review).** A tag's field is stored with the
  `required` this section gives it (true, false for a checkbox), and with
  its `width`; `width` on a signature or a checkbox tag is refused, since
  the layout gives those their own size. A marker's tab may name a `width`
  of 24 to 400 points (refused by its path otherwise; ignored on `signHere`
  and `checkbox`); the tab then takes the spot's size: `width` and `height`
  become the spot's when it names either (or a `fontSize`), and
  `scaleValue` is dropped and logged. Without this the tab and its spot
  differed in size, and the signer's text view never opened (the tree
  matches a spot to its tab by page, place and size).
- **`!important`** is read with or without space after the `!`.
- **Fields are never lost without a word (review round 5).** A field on
  `<li>`, `<tr>`, `<td>`, `<th>`, a table section or `<caption>` is refused
  by name: the list and table code reads those tags and makes no spot. So
  is a field on a tag that is passed over (`style`, `meta`, `title`,
  `link`, `base`, `col`, `colgroup`, `wbr`). `removeEmptyTags` never
  removes an element that is itself a field. `value` and `type` on `<li>`
  are refused (they would renumber the list), and so is a zero size in the
  `font` shorthand.
- **The layout's limits, named (review round 5).** The layout refuses a
  field ID over 64 bytes, a label over 200 characters or with control or
  direction characters, and a table over 12 columns, with a message that
  names nothing. The reader checks each first and names the tag. A marker
  tab's `tooltip` becomes its spot's label, so the API checks it before a
  worker is asked (`textTabs[0].tooltip`), which also keeps a very long
  tooltip from passing the worker's 16 MiB request limit as a crash.

## 5. `htmlDefinitions` operations (D-0243)

Built, from the pinned swagger (envelope side):

| Operation | Answer |
|---|---|
| `GET …/envelopes/{envelopeId}/html_definitions` (`ResponsiveHtml_GetEnvelopeHtmlDefinitions`) | 200 `{htmlDefinitions: [documentHtmlDefinitionOriginal]}` for each document with a reflowed source, in document order; `{htmlDefinitions: []}` when none |
| `GET …/envelopes/{envelopeId}/documents/{documentId}/html_definitions` (`…GetEnvelopeDocumentHtmlDefinitions`) | 200 the same with one entry; the `documentId` is our document ID; a document without a reflowed source is 200 `{}` as the public description says |
| `POST …/envelopes/{envelopeId}/responsive_html_preview` (`…PostResponsiveHtmlPreview`) | 201 `{htmlDefinitions: [string]}`: one HTML string per document in document order; a document without a reflowed source is `""` |
| `POST …/envelopes/{envelopeId}/documents/{documentId}/responsive_html_preview` (`…PostDocumentResponsiveHtmlPreview`) | 201 `{htmlDefinitions: [string]}` with one string |

Each `documentHtmlDefinitionOriginal` has `documentId` and `htmlDefinition`.
`documentIdGuid` is left out: our documents have no GUID. `htmlDefinition` is
the original definition: for an HTML source, `source` is the HTML as sent
(with its original text, not the reflowed HTML), with the stored
`maxScreenWidth`, `showMobileOptimizedToggle`, `headerLabel` and
`removeEmptyTags`; for a template document, `source` is the reflowed HTML
generated from the stored resolved document (it has no other source).

The preview body is a `documentHtmlDefinition`: `maxScreenWidth`,
`showMobileOptimizedToggle`, `headerLabel` and `removeEmptyTags` override the
stored ones for this answer; `source` in the body is 400 naming it (a preview
can't change a document's source); the other fields as §3.

Access is that of `getEnvelope`; an envelope or document the caller can't see
is 404. Previews work in every state of the envelope, a draft too. An
envelope that isn't a draft, sent or completed answers the preview too: it is
made from the stored source.

Settled in Task 7: a preview is written in the server process by
`signxline_templates::preview` from the stored resolved document, not read
from the source again in the worker, so no sender HTML is parsed for it:
`<section data-max-screen-width="…" data-show-mobile-optimized-toggle="…">`,
`<header>` with the header label when there is one, `<h1>` with the
document's title, then `html(&Filled)`, everything escaped. The body is read
as a `documentHtmlDefinition`: `maxScreenWidth`, `showMobileOptimizedToggle`
and `headerLabel` with the create's rules (named without a document path);
`source` (even `"document"`) and, on a document preview, a `documentId`
other than the path's are `INVALID_REQUEST_PARAMETER`; the envelope preview
ignores and logs `documentId`; `removeEmptyTags` names are checked, and a
set other than the stored is `NOT_IMPLEMENTED_IN_THIS_RELEASE` (it would
need the source read and laid out again); a document without a reflow
ignores it. A document preview of a document the envelope lacks is
`DOCUMENT_DOES_NOT_EXIST`; the definitions answer `{}` for it, as the
public description says. An empty body is `{}`.

Not offered: `ResponsiveHtml_GetTemplateHtmlDefinitions`,
`…GetTemplateDocumentHtmlDefinitions`, `…PostTemplateResponsiveHtmlPreview`,
`…PostTemplateDocumentResponsiveHtmlPreview` — out of scope (§1.2); Plan
2.1's templates are in pull request #112 and these four are left to a later
item; the matrix rows say so.

The four operations read the document rows and each document's stored
reflow by several queries in one snapshot (`Tx::consistent_list`, repeatable
read on PostgreSQL), so a document replaced meanwhile never pairs one
version's settings with another's resolved document (review round,
finding 11).

## 6. The reflowed view (D-0244)

**Content.** `GET /signing/api/content` gives each document its pages as
today. A document with a reflow is fetched when that document is opened, as
its page images are: a source may have 2 MiB of text, and the content answer
would carry every document's tree before anything is shown. That fetch
answers `reflow`:

```json
"reflow": {
  "blocks": [ {"type":"heading","level":1,"content":[{"text":"Order"}]},
              {"type":"paragraph","content":[{"text":"Item: "},{"field":"<field id>"}]} ],
  "maxScreenWidth": 800, "toggle": true, "headerLabel": "…"
}
```

The tree is the template format's blocks and inline nodes with spots replaced
by `{"field": "<field id>"}`; the field's ID is the one `fields` already
carries. The app renders it with Vue components (headings, paragraphs, lists,
tables, text with marks, `FieldControl` for a field) and never with `v-html`,
so no sender text is parsed as markup in the signing page.

The nodes, as built in Task 3 (`signxline_templates::reflow_tree`, which
answers the `blocks` array; the caller adds the settings): a block is
`{"type": …, "content": […]}` with the template format's type names
(`heading` with `level` 1–3, `paragraph`, `bulletList`, `orderedList` with
`start` and `style` when set, `listItem`, `table`, `tableRow`, `tableHeader`,
`tableCell`, `horizontalRule` without `content`) and `align` when a heading or
paragraph has one; an inline node is `{"text": …}` with `marks` (`bold`,
`italic`, `underline`, in that order, each once) when it has any,
`{"break": true}`, or `{"field": <ID>}`. Page breaks and keep-together groups
only matter on pages: a page break is left out, and a group's blocks stand in
its place. A spot with no field, a heading level outside 1–3 or a list style
outside `1 a A i I` gives no tree, and the document shows its pages.
`html(&Filled)` writes the same structure as fixed tags inside
`<div lang="…">`: `h1`–`h3`, `p`, `ul`, `ol` (`start`, `type`), `li`,
`table`, `tr`, `th`, `td`, `hr`, `br`, `b`, `i`, `u`, alignment as
`style="text-align: …"`, and each spot as `<span data-ds-type="…"
data-ds-role="<role name>" data-tab-label="<spot ID>">label</span>`. Every
text, label, name and ID is escaped; the same document gives the same bytes.

**Settled in Task 8 (the signing API).** The content answer gives each
document that has a reflow `"reflow": {"maxScreenWidth", "toggle",
"headerLabel"}` (`maxScreenWidth` `null` when unset, `toggle` `true` when
unset) and nothing for the others. `GET
/signing/api/sessions/{id}/documents/{doc}/reflow`, at the fields and
read-only steps only, answers `{"reflow": {<the same settings>, "blocks":
[…]}}`. A spot of the signer becomes `{"field": <ID>}` when a tab of theirs
sits exactly at the layout's place for it (page, x, y, width and height),
with the stored tab label, and `fields` carries that tab. A spot of another
recipient becomes `{"other": "<kind>"}` with the template format's kind name
(`sign`, `text`, …): the session holds only the signer's own tabs, so it
shows what kind of field another person fills and nothing of theirs, even
after they signed. The pages don't show them either: the signing page's
images come from the document's prepared copy, or the document itself
before it is prepared (`read_document` in `crates/signxline-api/src/pages.rs`),
and neither holds a signer's values. The answer is 404 for a
document the signer can't see, one without a reflow, one whose stored
resolved document is gone, and one where a spot of the signer has no tab at
its place or a field of the signer on that document is at no spot (a tab
moved or added after the layout): the app then shows the pages. The content
answer still marks such a document, because it doesn't read the resolved
documents; the app falls back to the pages when the fetch is 404. Our
choices (D-0244).

**The screen.** `ReflowView.vue`, a lazy part like `SimpleMode.vue` (within
the 150 KB budget; it loads when the first document with a reflow opens).
The reflowed text is the page: the document's name as its heading, blocks in
order, fields in their line. The bottom bar is Plan 1.5's: "Field N of M" and
Next, which scrolls to the next required empty field and focuses it; Finish
when none is left. Focus and the keyboard work as on the page view: a field
near the bottom scrolls into view.

**Settled in Task 9, part 1 (the app).** `ReflowView.vue` is a lazy part
(3.5 kB, 1.6 kB gzipped; the whole app is 57.9 kB gzipped of the 150 kB
budget) that `PageView.vue` draws in place of a document's pages, so the
field store, saves, Next, Finish and signature adoption stay the page view's.
Each of the signer's fields is the same `FieldControl` as on a simple-mode
card, in its line. Blocks are drawn by a render function from elements and
text nodes only (`src/reflow/Blocks.ts`), never `v-html`; the tree's headings
1–3 become `h3`–`h5`, below the document's name (`h2`). `headerLabel`, when
set, is a bold line under the name. Another signer's field reads "Field for
another signer: <kind>". Our choices:
- The page checks the tree before drawing it (`src/reflow/tree.ts`): only the
  node types, marks, alignments, list styles and nesting of this section,
  every field one of the signer's that `fields` carries, and every field of
  the signer placed on the document present in the text. Anything else, and
  any failed fetch (the signing API's 404 carries no code, so it can't be
  told from other faults), shows the pages and hides the switch for that
  document.
- The switch is a button beside each document ("Page view of <name>" /
  "Text view of <name>"), not Plan 1.5's mode switch, which stays simple
  mode: an envelope can hold documents with and without a reflow, each kept
  its own way. It is hidden when `toggle` is false. The choice is kept per
  document in `sessionStorage` for the session, and dropped when the
  documents changed (a revised envelope opens by the width rule).
- The tree is fetched again each time a document is switched to text.

**Settled in Task 9, part 2.** The tree's answer also carries `language`, the
resolved document's language (`<html lang>` of the source, else `en`). The
text sits in an element with that `lang`, and with `dir="rtl"` when the first
subtag is a language written right to left (`ar`, `arc`, `ckb`, `dv`, `fa`,
`he`, `iw`, `ks`, `ku`, `ps`, `sd`, `ug`, `ur`, `yi`); screen readers then read
a German or Hebrew contract in its language inside an English page (WCAG
3.1.2). A `language` that isn't a language tag shows the pages. The browser
tests (`e2e/reflow.spec.ts`) sign an HTML envelope to the end at 390×844,
carry one value across both views, and run axe on the text at 320 pixels in
English, German and Hebrew, light and dark. They need the render worker, so
they run on Linux (CI), not on a Mac. The audit runs with the page scrolled to
its end: the action bar sticks to the foot of the screen, and axe counts a
field passing under it as too small (the Hebrew text put the signature there
at 640 pixels on the first CI run).

**Settled in Task 9, part 3: speed.** `make signing-ui-speed` measures the
sample agreement twice: as its page (an image and 50 fields), then read as
text (`?text`: a tree of the same 50 fields in headings, paragraphs, lists and
tables, `e2e/sample/tree.json`, drawn by the app's `Blocks` and checked by its
`checked`, in a part loaded lazily as in the app). The text sample is marked
usable once its fields are drawn and painted; it has no image. On an Apple M4
Max under load 4: the page 3,772 ms, the text 3,049 ms (medians of 3 runs, the
Moto G profile); the target stays 5 s on hardware like production's.

**Which view opens.** A document with a reflow opens reflowed when
`maxScreenWidth` is absent or the viewport is at most it; wider screens open
the page view. Plan 1.5's mode switch adds the other view of the same document
when `toggle` is true and is hidden when false; the choice holds for the
session as simple mode does. A document without a reflow shows pages in both
views. In one envelope each document keeps its own way.

**Same fields, same values.** The reflowed view uses the same field store,
saves and revision as the page view: a field has one ID and one value whichever
way it is shown, and changing view mid-way loses nothing.

**Focus while the text is read (review finding 10).** A text view reads its
tree each time it is drawn, so coming back from simple mode, or a finish that
names a missing field, can ask for the focus before the field's control
exists. The page view then keeps the field and focuses it when the text view
says it is ready, or on the pages if the text can't be read
(`ReflowView.test.ts`, both cases).

**Accessibility.** Real text, headings, lists and tables: screen readers get
the contract's words, not page images. axe reports no WCAG 2.2 AA failure on
the reflowed view at 320 pixels in English, German and Hebrew (light and dark).

**Performance.** The tree is fetched when its document opens, as page images
are; it is text, smaller than page images. The 150 KB budget and the 5 s
target of Plan 1.5 stay; `make signing-ui-size` covers the lazy part, and
`make signing-ui-speed` prints a reflowed sample too.

## 7. Template sources (D-0245)

An envelope made from a template (Plan 2.1) keeps the resolved document
(`Filled`, 2.2 §6) with the envelope document: immutable, like the document's
bytes, in the document's own row. Plan 2.4 reads it, never the template: a
template edited later changes nothing a signer saw. When the envelope's tabs
no longer match the spots (someone moved a field after the envelope was
made), the document shows its pages instead: the resolved document is kept
and not shown.

Plan 2.1 is built (pull request #112, open). This plan builds the
template side in parallel, as agreed: `html()` and the tree in
`signxline-templates`, the storage columns, the content and htmlDefinitions
reads. Plan 2.1 merges first; this plan then makes the envelope-from-template
path store the resolved document and adds one test that goes from a template
through the API to the reflowed view — that test is part of "done when", and
the pull request can then say `Closes #14`. The resolved document's column is
this plan's (D-0249); the two specs agree that Plan 2.1's migration adds no
column for it.

**IDs in the copy (§12.1, item 3).** The resolved document names, for each
spot, the recipient and the tab it belongs to. Plan 2.1 gives copied
documents and recipients new IDs, and with `compositeTemplates` merges equal
recipients into one (D-0215), so a resolved document copied byte for byte can
name another signer. The copy therefore rewrites the spots' `recipientId`
(and the roles in `filled`) with the same map Plan 2.1 applies to the copied
tabs, and drops the spots of a role that is left out, which then show as
plain text. Laying the document out again from its source is the other way
the maintainer named; we lean to the map because the PDF and the tabs are
copied as they are, and a new layout could put a spot elsewhere than the
copied tab. Task 10 settles it against the merged Plan 2.1 code. Tests: the
plain `templateId` case and two composite items whose signers both have
`recipientId` 1, each signer seeing only their own fields.

**Settled in Task 10 (our choices).** Merged Plan 2.1 doesn't copy document
rows: it reads each template and sends the create a plain definition whose
documents are the stored PDFs (`documentBase64`). So the reflow rides
beside that definition (`from_templates::Used::reflows`, by the copy's
`documentId`), and the create puts it on the document row.

- The map: each spot takes the `recipientId` of the one recipient of the
  resolved definition that has a tab with the spot's `tabLabel` on the
  copy's document, at the spot's page and point. These are the tabs Plan 2.1
  copied, so the ID follows them through `templateRoles`, composite items
  and the merging of equal recipients. A spot that no tab, or more than one
  recipient, matches is dropped. Today a copy never gives two recipients the
  same tab, so the second case is a safety net that no test reaches.
- A dropped spot reads as empty text in the signer's tree (`{"text": ""}`),
  not as another signer's field: no one fills it, and the PDF has no tab
  there either.
- The roles in `filled` stay the template's role names. Nothing uses them
  to decide who signs: the signing tree reads the spots' `recipientId`.
- The copy has no HTML source blob, only the PDF, so its kind is
  `template`: `htmlDefinitions` answers the HTML that `signxline-templates`
  writes from the copy's resolved document. That corrects §13.1, which
  assumed copied rows keep `html`.
- Bulk send copies the source envelope's rows. `documents()` leaves out the
  resolved document, so the bulk worker reads it with `document_reflow` and
  copies it unchanged: a bulk copy keeps the source's recipient IDs. Before
  this, a bulk copy of an HTML document failed on every attempt
  ("Bulk copy unavailable").

## 8. Storage and upgrade (D-0249)

- One migration (`-- oldest-server: this`): the document table gets nullable
  columns — kind of reflowed source (`html` or `template`), the resolved
  document JSON and the settings (`max_screen_width`, `toggle`,
  `header_label`, `remove_empty_tags`); §13.1 names them. The original source
  HTML needs no column of its own: it is the document's `source_blob_id`
  (§13.1). An old server reads the rows, but one that replaced such a
  document would leave its reflow beside the new bytes; hence `this`. Existing rows get nothing; documents
  sent before behave as today. These columns are this plan's migration only:
  agreed with Plan 2.1, whose migration adds none for the resolved document.
- A new dependency for parsing HTML: `html5ever` (MIT/Apache-2.0), reasons in
  the PR; it runs in the render worker child process, not in the server
  (1.4b: strangers' input is parsed there with limits), like template layout.
- `docs/compat/matrix.md` and `decisions.md` rows: `htmlDefinition` moves from
  ignored to accepted; `source: "document"` with bytes ignored and logged (the
  signer sees pages), without bytes refused; smart sections refused; template
  htmlDefinitions operations not offered; the HTML source subset; ignored
  position fields of HTML-source tabs; `documentIdGuid` absent; example 038
  doesn't run yet (formula tabs refused everywhere, and a `colspan`).

## 9. Security (D-0247)

- Sender HTML never reaches the signing page as markup: the server maps it to
  the resolved model and the app renders the model. The previews' HTML is
  written by `signxline-templates` from the model, all text escaped, with a
  fixed set of tags and attributes.
- No scripts, links, images or external requests: `img`, `svg`, `iframe` and
  `script` are refused, `<style>` is ignored and logged (only inline styles
  would be applied, so no text is lost), `a`'s `href` is dropped, and inline
  `display: none` and `visibility: hidden` are refused by name. Tags that
  change what the text says (`sub`, `sup`, `s`, `strike`, `del`) and tags that
  show or hide text (`details`, `summary`) are refused.
- Parsing and layout of the HTML run in the render worker child process with
  the limits of §4.2 and of 1.4b; the server process never parses a
  stranger's HTML.
- One call can carry many HTML documents, each read up to the child's own
  limits. All the reads of one call share one `api.send_budget_secs`, as the
  worker work of `POST …/recipients` does (review finding 6): a read still
  running at its end is dropped, which ends its child, and its document fails
  with `UNABLE_TO_LOAD_DOCUMENT`; a later read of the call is not started
  (`html_reads_keep_to_the_call_budget`). Known limit: html5ever's tokenizer
  checks a tag's attributes for repeats one by one, so a tag with a very large
  number of attributes costs time that grows with their square. The child's
  CPU limit and this budget bound it; signxline adds no cap of its own on
  attributes per tag.
- A read still waiting for a render slot when the budget ends is the
  server's being busy: 503 with a warning in the log, as for a send
  (`run_until`; `a_read_waiting_for_a_slot_is_busy`). A worker that can't
  start is 500, as in a send, and the pool now logs why. A create that also
  sends spends this budget on its HTML reads, then the send's own.
- HTML-source documents are like any document: visibility, signing sessions,
  access codes, revision and completion as today.

## 10. Tests

- Envelope create with `htmlDefinition.source` HTML: accepted; tabs from tags
  and markers; a signer signs in the reflowed view (Playwright at 390×844);
  the finished PDF places the values at the spots; each refused field, tag,
  attribute and kind answers 400 naming it; `source: "document"` with bytes is
  ignored and logged and the signer sees pages; without bytes it is 400.
- HTML mapping: each block, mark, table and spot kind, `number` included;
  every tag of DocuSign's allowed list kept or refused as §4 says; `sub`,
  `sup`, `s`, `strike`, `del`, `details`, `summary` and inline `display: none`
  and `visibility: hidden` refused; `<style>` ignored and logged; `<ds-signature
  …/>` treated as empty with the text after it kept; a spot with neither role
  nor ID goes to the only signer, and with several signers is 400; `name`
  absent → a generated label; `value`, `checked`, `readonly`, `maxlength`
  accepted where the tab type has the field; `disabled` and `pattern` refused;
  markers with no tab, several tabs, or no marker (and an `anchorString` in
  the message); the limits of §4.2.
- The four htmlDefinitions operations: shapes, draft and sent, hidden → 404,
  preview overrides, `source` in the preview body, a template document's
  source, `""` and `{}` for documents without a reflow.
- Template source: a stored resolved document renders in the reflowed view
  from the `Filled`; a moved tab switches to pages; a template edited after
  the send changes nothing; one test from a template through the API to the
  reflowed view (after Plan 2.1 merges).
- The app: reflow opens by width and `maxScreenWidth`; the toggle; simple mode
  and page view unchanged; one field, one value across views; the tree is
  fetched when its document opens; axe; size and speed budget.
- Upgrade: existing envelopes and HTML documents sent as bytes unchanged.

## 11. Decisions

| | Decision | Why |
|---|---|---|
| D-0240 | One resolved document model for template and HTML sources; an HTML source is laid out when the document is created or replaced, not at send | §2.1, §13.1: PDF, tabs and reflow from one layout; tabs need their place before the send |
| D-0241 | HTML sources map into the template format's blocks and spots; every tag of DocuSign's allowed list keeps its text or is refused by name; `number` a spot kind; `sub`, `sup`, `s`, `strike`, `del`, inline `display: none` and `visibility: hidden` refused; `<style>` ignored and logged; images, merged cells, `list`, `radioGroup`, `note` refused (follow-up issue) | §4, §4.3: what the sender wrote, nothing silently hidden |
| D-0242 | `htmlDefinition` accepted: `source` HTML, `maxScreenWidth`, `showMobileOptimizedToggle`, `headerLabel`, `removeEmptyTags`; `source: "document"` with bytes ignored and logged, without bytes refused; smart sections refused for HTML sources; `displayOrder`, `displayPageNumber`, `documentGuid` ignored and logged | §3 |
| D-0243 | Four envelope htmlDefinitions operations; template ones left out; `documentIdGuid` absent; original source for HTML documents, generated HTML for template documents | §5 |
| D-0244 | The app gets a JSON tree and renders it with components; lazy `ReflowView`; toggle and `maxScreenWidth` | §6 |
| D-0245 | Template sources keep the resolved document with the envelope document; moved tabs → pages; built in parallel, Plan 2.1 merges first, then the API test from a template to the reflowed view | §7 |
| D-0246 | Tabs in HTML: spot tags and JSON markers; ten spot kinds; no positions for HTML-source tabs; neither role nor ID → the only signer; `name` optional; `ds-signature` treated as empty; `value`, `checked`, `readonly`, `maxlength` accepted where the tab type has the field; `disabled`, `pattern`, conditional and shared attributes refused | §4.1 |
| D-0247 | No sender HTML as markup in the signing page; parse and layout in the worker child | §9 |
| D-0248 | Template limits reused for HTML sources; budget and target of 1.5 stay | §4.2, §6 |
| D-0249 | One migration, nullable columns `reflow_kind`, `reflow_document`, `reflow_max_screen_width`, `reflow_toggle`, `reflow_header_label`, `reflow_remove_empty_tags` (the resolved document column is this plan's only); the source HTML in the existing `source_blob_id`; `html5ever` dependency; matrix rows | §8, §13.1 |

## 12. The maintainer's answers (2026-12-27)

Comment on #14 (thomasmeadows, 2026-12-27T22:03:38Z). The claim on #14 is
confirmed. The answers, as folded in:

1. **Our own layout and a smaller HTML: yes** (D-0240 as written), with
   changes to D-0241: `number` added as a spot kind of the resolved document
   only; `sub`, `sup`, `s`, `strike`, `del` and inline `display: none` and
   `visibility: hidden` refused; every tag of DocuSign's allowed list says
   whether its text is kept or it is refused (§4); `<style>` ignored and
   logged, `script` refused; images, merged cells, `list`, `radioGroup` and
   `note` stay refused by name, with a follow-up issue; example 038 needs
   formula tabs (refused everywhere) and a `colspan`, so it doesn't run yet —
   recorded in the matrix.
2. **Tabs as HTML tags and JSON markers: yes** (D-0246), with: neither role
   nor ID takes the only signer (several signers → 400 naming the element);
   `name` optional, a label generated; `<ds-signature …/>` treated as empty
   and the text after it kept; `value`, `checked`, `readonly`, `maxlength`
   accepted where the tab type has the field; `disabled`, `pattern`, the
   conditional and shared attributes refused; positions ignored for a tab with
   a marker, a tab without one stays 400, and its message says anchors don't
   work in HTML sources when it has an `anchorString`.
3. **Refusals: yes, except `source: "document"`**: with bytes the whole
   `htmlDefinition` stays ignored and logged (the converting-PDF how-to sends
   it that way) and the signer sees pages; without bytes, or HTML together
   with bytes, 400. `displayAnchors` and `displayAnchorPrefix` refused for HTML
   sources; `displayOrder`, `displayPageNumber` and `documentGuid` ignored and
   logged.
4. **Template side in parallel: yes**, with: merge Plan 2.1 first, then one
   test from a template through the API to the reflowed view (`Closes #14`);
   the resolved document column agreed between the two specs — only this
   plan's migration adds it.
5. **Reflow tree fetched per document** when it opens, as page images are,
   not carried in the content answer (§6).

### 12.1 The maintainer's answers (2026-12-29)

Comment on #14 (thomasmeadows, 2026-12-29T16:38:45Z) on the three choices of
the §13 pass:

1. **Stored like a converted document: yes.** Deleting the source's `blob`
   row on replace, delete and purge (found in Task 2) belongs to it (§13.1,
   §13.2).
2. **Layout at create and replace, not at send: yes.** A mistake in the HTML
   is a 400 when the document is given (§13.1).
3. **A copy of a template's HTML document: yes, with one thing to watch.**
   `reflow_document` names a `recipientId` and a `tabLabel` for each spot.
   With `compositeTemplates`, documents and recipients get new IDs and equal
   recipients become one (Plan 2.1, D-0215): a row copied as it is can name
   another signer. The copy either maps the IDs or lays the document out again
   from its source, which also covers a role that is left out. Tested with two
   composite items whose signers both have `recipientId` 1, besides the plain
   `templateId` case. Keeping `template` in the `CHECK` is fine (§7, §13.1,
   plan Task 10).
4. **Order:** #112 (Plan 2.1) merges first, then #117 (Plan 3.2), which
   changes many of the same files and takes the next migration number; this
   plan's migration is then probably `0029`. Rebase after both are in. #116
   is right as the follow-up.

### 12.2 The maintainer's review of PR #124 (2026-12-30)

The review of commit `6379d10` asked for eleven changes, with a test for
each of the first eight. What changed:

1. **Composite items** (§7, D-0245). An HTML source sent in a composite
   template's item names only that item's recipients. `DocumentSource`
   carries, for each new recipient ID, the IDs and roles the item gave it;
   an ID or role the item gives two recipients is left out, so it names
   neither and the tag is refused. The HTML is not rewritten. Test:
   `a_composite_source_names_its_own_items_recipients`.
2. **A list inside a heading** (§4.3, D-0241) becomes lines of the heading
   instead of losing its text; nothing inside a heading may become a block of
   its own. Test: `heading_keeps_every_line`.
3. **Refused tags stay refused as fields** (§4.1, D-0241). The field branch
   no longer skips the tag's class: `<del>`, `<sup>`, `<details>`, images and
   unknown tags with `data-ds-type` are refused; form controls (`FORM_TAGS`)
   still become fields. Test: `refused_tags_stay_refused_as_fields`.
4. **Styles read as CSS reads them** (§4.3, D-0241). Comments and `;` are
   looked for outside quoted strings and `url(…)` only. A value of
   `display`, `visibility`, `content-visibility`, `opacity`, `font-size` or
   `font` with a function
   in it, or a size that is not a plain number or keyword, is refused as
   unreadable. Test: `styles_read_as_css_reads_them`.
5. **The text view's own styles** (§6). `<pre>` text keeps its spaces
   (`white-space: pre-wrap` on the view; the reader already makes runs of
   spaces one space outside `<pre>`); lists get their own markers and indent at each
   level, since the page's style sheet resets them. Tests: `ReflowView.test.ts`
   and the browser test `lists keep their levels, <pre> its spaces, and a wide
   table scrolls by keyboard`.
6. **One count per replaced document** (§4.2, D-0242). The first size check
   of `PUT …/documents` leaves out the old size of a document an HTML source
   replaces. Test: `put_documents_counts_a_replaced_html_document_once`.
7. **`source: "document"` ignores the whole object** (§3, D-0242), even
   fields of the wrong type: the object is kept raw until `source` is known.
   Test: `a_definition_for_pages_is_ignored_whole`.
8. **The worker's answer is checked** (§13.4 item 5, D-0242). Each field of
   the source must be placed once with exactly one tab; otherwise the call is
   a 500 and nothing is stored. Test:
   `a_reply_without_a_tab_for_each_field_is_refused`.
9. **A wide table** (§6) that scrolls sideways takes the keyboard focus and
   is a named region ("Table, scrolls sideways") while it is wider than
   the screen, and loses both once it fits.
10. **The page's own words** (§6) inside the document, such as "Field for
    another signer", carry the page's `lang` and `dir`, so a reader of a
    Hebrew contract hears them in the page's language.
11. **Docs.** The matrix row says a checkbox is optional unless its tag
    says `required`; D-0243 links the public reference page and the pinned
    schema for the `{}` answer; §6 no longer says the pages show another
    signer's values.

The migration is `0030_reflow.sql`: Plan 3.1 (#121) took 0029 and merged
first (§12.4). A follow-up issue asks that the 100,000-element limit be
counted while the document is built.

### 12.3 The maintainer's second review of PR #124 (2026-12-30)

The review of commit `01ea46b` found the first round's cases fixed and asked
for four more changes, with a test for the last three:

1. **The fuzz workspaces' lock files** take the HTML reader's crates
   (`crates/signxline-{api,templates}/fuzz/Cargo.lock`), at the versions of
   the main lock file; nothing else moved.
2. **A marker's tab in a composite item** (§7, D-0245) is looked up by the
   envelope's recipient ID, which its tab already carries once the items'
   recipients are renumbered; only `data-ds-recipient-id` is matched against
   the item's own IDs. Two items whose signers both have `recipientId` 1 and
   a `{{"tabLabel": "here"}}` marker each were refused; an item whose IDs
   were swapped by the renumbering could have given the spot the other
   signer's role. Test: `a_composite_marker_keeps_its_own_signer`.
3. **The role an item gave** (§7, D-0245). `DocumentSource` carries, for
   each new recipient, the `roleName`s the item gave it
   (`ItemRecipient { ids, roles }`); `data-ds-role` is matched against
   those, and the resolved document shows the item's role for the spot.
   A person who is "Buyer" in one item and "Tenant" in another is named by
   "Buyer" in the first item's source and by "Tenant" in the second's; an
   item that gave the person no role, or another one, doesn't name it by
   the envelope's role. Test: `a_composite_source_names_the_role_its_item_gave`.
4. **Styles tokenized as CSS tokenizes them** (§4.3, D-0241). The style
   reader follows the CSS tokenizer: an unquoted `url(…)` (the word `url`
   not preceded by a name character) runs to its `)` with quotes and
   comments as text, comments are removed inside brackets too, and a line
   break inside a string is refused as an unclosed quote (our choice: CSS
   ends the string there, and refusing is the safe reading). A style with a
   quote, comment, `url(…)` or bracket that is never closed, or a bracket
   closed by another kind, is refused. Test:
   `styles_are_tokenized_as_css_tokenizes_them`.

### 12.4 The maintainer's third review of PR #124 (2026-12-30)

The review of commit `4808fa1` found the four points fixed and asked for two
more changes before the merge:

1. **The migration** is `0030_reflow.sql` in both databases: Plan 3.1 (#121)
   merged with `0029_identity.sql`. The branch took `main` at `ac5f261` in
   one merge commit, which resolved the migration lists of both drivers.
2. **`#url(` and `@url(`** (§4.3, D-0241). In CSS, `#url` is a hash and
   `@url` an at-keyword, so the bracket after them is an ordinary one and a
   quote inside it opens a string. The style reader took both for a URL;
   now `url(` is a URL only when neither a name character nor `#` or `@`
   comes before it. `color:#url(a')');display:none` is refused for
   `display: none`; the review's examples, which end in a string never
   closed (`…;a:'`), are refused as an unclosed quote. A CSS escape such as
   `u\72l(` can't make a URL that the reader misses, since a style with a
   backslash is refused whole. Test: `styles_are_tokenized_as_css_tokenizes_them`.

## 13. Full-spec pass (2026-12-29)

The pass the maintainer's reply asked for, against `main` at `f865421` and the
head of `plan-2.1-templates-api` (pull request #112).

### 13.1 Storage, checked against the migrations

What `document` has today (`crates/signxline-store/migrations/{sqlite,postgres}`):

| Migration | Columns of `document` |
|---|---|
| `0004_envelopes.sql` | `envelope_id`, `document_id`, `doc_order`, `name`, `file_extension`, `blob_id` (NOT NULL), `size`, `sha256` |
| `0005_connect.sql` | `source_blob_id`, `source_extension`: "set together, once a document was converted: `blob_id` is then the PDF" |
| `0006_pdf_server.sql` | `transform_pdf_fields`, `assign_tabs_to_recipient_id`, `working_blob_id`, `prepared_build`, `page_count` |
| `0010_completion.sql` | `omitted_files` |
| `0027_templates.sql` (Plan 2.1, not merged) | none on `document` (`envelope.kind`, `recipient.template_required`, table `template`) |

No column for a reflowed source exists, and none of the names below is taken.
Two things follow from the table:

1. **`blob_id` is NOT NULL**, so a document always has bytes. An HTML-source
   document is stored in the shape of a converted one: `source_blob_id` and
   `source_extension = 'html'` hold the HTML as sent (the "original source
   HTML" of the first draft of §8 needs no new column), and `blob_id` with
   `file_extension = 'pdf'` holds the PDF laid out from the resolved document.
   `GET …/documents/{documentId}` gives that PDF, as for a converted document.
2. **The layout happens when the document is created or replaced**, in the
   render worker child, not at send. Its tabs (from tags and markers) need a
   page and a place like every tab: `GET …/tabs` of a draft, preparation and
   completion read them. The send converts only documents whose
   `file_extension` isn't `pdf` (`envelopes.rs` `convert`), and
   `store_converted_document` refuses a row whose `source_blob_id` is set, so
   an HTML-source row is never converted again. For a sender this means a mistake in the HTML is a 400 on
   create, not on send. Our choice (D-0240, D-0249).

The migration `<next>_reflow.sql` (number taken at merge time, the next free
one after `upstream/main`; Plan 2.1 (#112) and then Plan 3.2 (#117) merge
first, so it is probably `0029`, §12.1), both
drivers, first line `-- oldest-server: this`:

| Column | SQLite / PostgreSQL | Rule |
|---|---|---|
| `reflow_kind` | `TEXT` | `CHECK (reflow_kind IN ('html', 'template'))`, NULL for every other document |
| `reflow_document` | `BLOB` / `BYTEA` | the resolved document JSON with the laid-out spots (below); `CHECK ((reflow_kind IS NULL) = (reflow_document IS NULL))` in the `ADD COLUMN`, as `0016_notice.sql` does |
| `reflow_max_screen_width` | `INTEGER` | `CHECK (reflow_max_screen_width BETWEEN 1 AND 10000)`; NULL = reflowed at every width |
| `reflow_toggle` | `INTEGER` / `BOOLEAN` | NULL = true |
| `reflow_header_label` | `TEXT` | 1 to 200 characters |
| `reflow_remove_empty_tags` | `TEXT` | the names as given, normalised to lower case and sorted |

`reflow_document` is JSON with a version of its own:
`{"version": 1, "filled": <Filled>, "spots": [{"id", "tabLabel", "recipientId", "page", "x", "y", "width", "height"}]}`.
The spots are where the layout put each one; §7's "a moved tab shows pages" is
a comparison of the tab rows with this list. It is kept in the row, not as a
blob: a resolved document is at most 2 MiB of text (§4.2), and it is read only
by its own store method, never by the document list.

Existing rows get NULL: documents sent before behave as today. Why `this`: an
older server that replaced an HTML-source document would leave its reflow
beside the new bytes.

**`'template'`, and where template documents come from.** Plan 2.1's D-0219:
the server takes no native template; a template holds documents as an envelope
does, and an envelope made from it gets copies of the template's document rows
through `insert_document` (`envelopes.rs`, `write.rs` and the bulk worker on
the 2.1 branch). A reflowed document made from a template is therefore an
HTML-source document of the template, copied with its reflow columns: its kind
stays `html`, and the copy keeps its own resolved document, so a template
edited later changes nothing a signer saw (§7). Nothing in this plan writes
`template`. *Corrected in Task 10 (§7, "Settled in Task 10"):* merged Plan
2.1 sends the template's PDF, not its row, so a copy has no HTML source and
is written as `template`. The value is in the CHECK so that a later plan that stores a native
template's `Filled` (4.3, document generation) adds no new value to a column
older servers read; this plan reads it (§5's generated HTML) and a store test
writes it. The test of §7 "from a template through the API to the reflowed
view" is: `Templates_PostTemplates` with an `htmlDefinition` document,
`Envelopes_PostEnvelopes` with its `templateId`, then the signer's reflowed
view. Our reading of §7 (D-0245).

### 13.2 Store queries the design touches

A scan of `crates/signxline-store/src/{sqlite,postgres}/*.rs` for
`(FROM|JOIN|INTO|UPDATE)\s+document\b`, attributed to the enclosing `fn`; the
two drivers have the same set.

| Method | Change |
|---|---|
| `insert_document` | writes the reflow columns from `DocumentRow.reflow`; a reflow without its resolved document is a `Db` error, so a copy of a row read by `documents` can't drop it |
| `replace_document` | writes them, or clears them when the new row has none (a document replaced by bytes is an ordinary document); also writes the row's source, and deletes the old source's `blob` row when the row doesn't keep it. Returns `Option<Vec<BlobMeta>>`: the old blob, then the old source's |
| `delete_document` | also deletes the source's `blob` row and returns its meta after the document's (`Option<Vec<BlobMeta>>`) |
| `purge_draft` | also collects the sources' `blob` rows, after the documents' and before the working copies' |
| `documents` (`DOCUMENT_COLUMNS`) | reads `reflow_kind` and the four settings, not `reflow_document` (`DocumentReflow.document` is `None`) |
| `store_converted_document` | unchanged; its `source_blob_id IS NULL` guard skips an HTML-source row (a store test) |
| `document_blob`, `document_visible`, `order_document`, `take_derived_blobs`, `set_document_prep`, `document_preps`, `insert_pages_if_none`, `insert_page_image_if_current` | unchanged: they read the PDF, the order or derived blobs; the row's columns go with the row |
| `signing.rs` `delete_unused_blobs` | unchanged: the source HTML is held by `source_blob_id`, which it already checks |
| new `document_reflow(account, viewer, envelope, document)` | reads `reflow_kind`, `reflow_document` and the settings under `VISIBLE`; forwarded in the API tests' `FaultTx`; after Plan 2.1 merges it takes `kind: EnvelopeKind` like every method |

Found while building Task 2: until now a document had a source only after
the send (conversion), when it can no longer be replaced or deleted, and the
draft purge never met one, so `replace_document`, `delete_document` and
`purge_draft` handled the main blob only. An HTML-source draft has its source
from the create, so the three now handle the source's `blob` row too; without
it the HTML would stay in storage after a replace, a delete or a purge.

### 13.3 Contract operations (pinned swagger)

Built (no query parameters on any of them):

| Method and path (under `/v2.1/accounts/{accountId}`) | Operation | Body | 2xx |
|---|---|---|---|
| `GET /envelopes/{envelopeId}/html_definitions` | `ResponsiveHtml_GetEnvelopeHtmlDefinitions` | — | 200 `documentHtmlDefinitionOriginals` |
| `GET /envelopes/{envelopeId}/documents/{documentId}/html_definitions` | `ResponsiveHtml_GetEnvelopeDocumentHtmlDefinitions` | — | 200 `documentHtmlDefinitionOriginals` |
| `POST /envelopes/{envelopeId}/responsive_html_preview` | `ResponsiveHtml_PostResponsiveHtmlPreview` | `documentHtmlDefinition` | 201 `documentHtmlDefinitions` |
| `POST /envelopes/{envelopeId}/documents/{documentId}/responsive_html_preview` | `ResponsiveHtml_PostDocumentResponsiveHtmlPreview` | `documentHtmlDefinition` | 201 `documentHtmlDefinitions` |

Not offered: the four `ResponsiveHtml_*Template*` operations on
`/templates/{templateId}/…` (§5). `documents[].htmlDefinition`
(`documentHtmlDefinition`: `displayAnchorPrefix`, `displayAnchors`,
`displayOrder`, `displayPageNumber`, `documentGuid`, `documentId`,
`headerLabel`, `maxScreenWidth`, `removeEmptyTags`,
`showMobileOptimizedToggle`, `source`) is read on `Envelopes_PostEnvelopes`
and `Documents_PutDocuments` (both take an `envelopeDefinition`'s documents),
and, after Plan 2.1 merges, on the template creates that take documents.
`Documents_PutDocument` takes bytes only: it replaces an HTML-source document
with an ordinary one. `maxScreenWidth` is a string in the swagger: a string of
digits or a JSON number is taken.

### 13.4 Order of work

Each step names its tests; the plan's tasks follow this order.

1. **Migration.** `<next>_reflow.sql` in both drivers. Tests: the migration
   applies on an old database and existing documents read NULL; each CHECK
   refuses a bad row (kind outside the two, kind without document, width 0
   and 10001) on SQLite and PostgreSQL.
2. **Store.** `DocumentRow.reflow: Option<ReflowSettings>`, `StoredReflow`,
   `document_reflow`; `insert_document` and `replace_document` write or clear;
   `FaultTx`. Tests: a storetest per method on both databases; a replace by
   bytes clears; another account or a hidden envelope reads nothing;
   `store_converted_document` leaves an HTML-source row alone.
3. **The model and its HTML.** `signxline-templates`: `SpotKind::Number` (the
   resolved document only: the native schema and `parse` refuse it),
   `html(&Filled)`, `reflow_tree(&Filled, field ids)`. Tests: every block,
   mark and spot kind in the HTML and in the tree; text escaped; the same
   input gives the same bytes.
4. **The HTML reader.** `signxline-templates::html_source::read`, with
   `html5ever`: the tag table of §4, spot attributes, markers, limits.
   Tests: every tag of DocuSign's allowed list kept or refused as §4 says;
   each refused attribute and style; `<ds-signature …/>` with text after it;
   neither role nor ID with one and with two signers; markers with no tab,
   two tabs, a tab with none (and its `anchorString` message); each limit.
5. **The render worker.** One request, `Renderer::read_html(&HtmlJob)`
   (source, settings, recipients and marker tabs in; the resolved document,
   its tabs, the PDF and the placed spots out, or the sender's problems), in
   `render.rs`, the child (`apps/signxline/src/render/html.rs`) and the tests'
   `LocalRenderer`, with caps. Tests: the call in this process, through the
   child and through the pool; over a cap; a child that dies.

   Settled in Task 5 (our choices): reading and layout run in **one** child,
   not two calls, since no caller needs one without the other (a copy from a
   template carries its PDF and resolved document, §13.1). The request
   follows `flatten`'s pattern, its own first frame `{"html":1}`, rather than
   new calls of the PDF protocol, whose calls all open a PDF. It takes a file
   worker on the send slot wherever the process takes requests, also in a
   process that runs jobs too (`file_slot` would pick the job slot there, so
   the read has its own `html_slot`); only a process of background jobs
   alone uses the job slot. The caller names the account with `for_account`
   as a send does. A source over 2 MiB
   is refused before a child starts. The reply is `{"refused": problems}` or
   `{"laid": {document, pages, spots}}` and a `B` frame with the PDF, read
   with unknown fields refused under caps of 32 MiB (JSON: the resolved
   document of a 2 MiB source, each character at most 6 bytes) and 64 MiB
   (PDF); a frame over its cap ends the child at once and fails as
   `TooLarge`; a PDF without its header, zero pages or an empty refusal is a
   protocol fault. A tab crosses the pipe with only the fields of its input
   the reader writes (`tabLabel`, `tooltip`, `required`, `value`, `selected`,
   `locked`, `maxLength`, `recipientId`). Content that does not fit the
   page (a spot too wide, past 500 pages) is the sender's problem, a 400;
   the PDF library's own failure text is not shown.
6. **Intake.** `documents[].htmlDefinition` on create, `Documents_PutDocuments`
   and a draft's documents (§3, §4.1): read, lay out, store as converted,
   tabs from the layout; `source: "document"` with bytes ignored and logged.
   Tests: each row of §3's table; tabs from tags and from markers with their
   pages and places; a 400 per refused field, tag, attribute and kind;
   `GET …/documents/{id}` gives the PDF; a replace by bytes clears the reflow;
   send and completion put each value at its spot.

   Settled in Task 6, the field checks (`crates/signxline-api/src/html_definition.rs`;
   our choices where §3 is silent): `source` is `document` in any case and
   with spaces around it; HTML code is text with at least one `<` followed by
   a letter, `/`, `!` or `?`, else 400 naming `source`; a part of a multipart
   body for the document counts as bytes, like `documentBase64`, and so does a
   `fileExtension` that is not blank (400 naming `source` and the other
   field); `displayAnchors` and `displayAnchorPrefix` are refused only when
   they ask for something, so `null`, `[]`, `{}` and blank text pass, as for
   the other fields refused by value (`fields.rs`); blank `headerLabel` and
   `maxScreenWidth` count as absent; `headerLabel` counts characters, not
   bytes, and is refused when it holds what reads as a tag;
   `removeEmptyTags` is split on commas, trimmed, lower-cased, without
   repeats and sorted before the reader checks the names and the row stores
   them joined by commas. Every refusal names the field's path
   (`documents[0].htmlDefinition.maxScreenWidth`), never its value.

   Settled in Task 6, the read on create (`crates/signxline-api/src/html_intake.rs`;
   our choices where the public pages are silent): an HTML source is laid
   out on US Letter with one-inch margins in an 11-point serif face, in
   English when `<html lang>` is absent. The request's tabs whose
   `documentId` names an HTML-source document are taken out before the other
   tabs are checked and are given to the reader as marker tabs; a tab there
   whose type has no spot kind is 400 naming its `documentId`, one without
   `tabLabel` 400 naming `tabLabel`. Each placed tab, from a tag or a marker,
   then goes through the same tab rules as JSON tabs, with `documentId`,
   `pageNumber`, `xPosition` and `yPosition` from the layout and its anchor
   fields cleared. A rule's refusal of a tag's field names the spot in the
   source (`documents[0].htmlDefinition.source field "city".maxLength`)
   instead of the internal item path; a marker tab keeps its own path
   (`textTabs[0]`). The reader's own refusals are `INVALID_REQUEST_PARAMETER`
   with a message naming the place and the reader's text (the tag, attribute,
   kind or the sender's tab label), cut at 300 characters: a new error
   variant, `SourceRefused`, since the other messages carry a path only. A
   worker that is busy or cannot start is `503` as elsewhere; a layout past
   its CPU, wall clock, memory or reply cap is `UNABLE_TO_LOAD_DOCUMENT` with
   the document's ID; a crash or protocol fault is a server error. The source
   is stored as sent with `fileExtension` `html` as the document's source;
   the PDF is the document, and a create with `status: sent` prepares that
   PDF (the HTML never reaches the converter). The resolved document stored
   is `{"version": 1, "filled": …, "spots": [{"id", "tabLabel",
   "recipientId", "page", "x", "y", "width", "height"}]}`; tags and
   attributes passed over are logged by name at `info`. A tab without
   `documentId` and with an `anchorString` is searched on the laid-out PDF
   as on any other document. A document without a `name`, or with one that
   can't be a title (control or direction characters), is titled
   `Document <id>`; a longer name is cut to 200 characters.
   *Review round:* the PDFs that sources lay out keep to
   `api.document_max_bytes` each and, with the other documents' bytes, to
   `api.envelope_max_bytes` (`REQUEST_TOO_LARGE`, as for bytes sent), as
   `PUT …/documents` already did. In `compositeTemplates`, an item's
   document gets a new ID; an `htmlDefinition.documentId` that named the
   old ID follows it.

   Settled in Task 6, a draft's documents (`crates/signxline-api/src/documents.rs`;
   our choices where the public pages are silent): documents can be changed
   only on a draft, so `Documents_PutDocuments` is how a draft's documents
   take `htmlDefinition`; the console's uploads are files and take none.
   Each document is checked and read as on create, with the envelope's
   recipients as the read found them and no marker tabs (`documents[].tabs`
   is refused there already). A document's own refusal (a field, a tag, a
   tab rule, a layout past its limits) is that document's `errorDetails`
   and the other documents are written, as for any other document error of
   this call; a busy worker is the call's `503`. An HTML source that
   replaces a document takes the place of the fixed tabs on it, since their
   places were on the old pages; anchor-placed and transformed tabs go with
   the document's change as for any replace. If the envelope's recipients
   change between the read and the write, the call is `503` and can be sent
   again. `Documents_PutDocument` (bytes) makes the document an ordinary one
   again: the store clears its source and reflow, and its tabs stay.
7. **The four operations.** `api/operations.yaml`, `make api`, routes, the
   route count in `tests/http.rs`, an arm each in
   `apps/signxline/tests/isolation.rs`. Tests: shapes; draft and sent; hidden
   → 404; preview overrides; `source` in a preview body → 400; `""` and `{}`
   for a document without a reflow; a `template` kind's generated HTML.
8. **Signing API.** The content answer says which documents have a reflow
   and their settings; `GET /signing/api/sessions/{id}/documents/{doc}/reflow`
   answers the tree; a moved tab → no reflow. Tests: the tree with field IDs;
   another signer's fields; a document the signer can't see; a moved tab.
9. **The signing app.** `ReflowView.vue` (lazy), the mode switch, which view
   opens. Tests: unit tests of the tree's components and the choice of view;
   Playwright at 390×844 signing an HTML envelope to the end; one value
   across views; axe at 320 px in English, German and Hebrew, light and
   dark; `make signing-ui-size` and `make signing-ui-speed`.
10. **Template side (after Plan 2.1 merges).** Rebase; `kind` on
    `document_reflow`; the template creates read `htmlDefinition`; copies keep
    the reflow. Test: a template with an HTML document → an envelope from it
    → the reflowed view, through the API.
11. **Docs.** Matrix rows, decisions D-0240 to D-0249, changelog "Upgrade",
    the follow-up issue's text (images, merged cells, `list`, `radioGroup`,
    `note`; posted only with the user's OK); review rounds.
