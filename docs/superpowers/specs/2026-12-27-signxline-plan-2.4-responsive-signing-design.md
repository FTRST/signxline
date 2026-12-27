# signxline — Plan 2.4 Design: Responsive signing

- **Status:** Agreed 2026-12-27. The maintainer answered §12 the same day
  (comment on #14) with a few changes, folded into §3, §4, §4.1, §6, §7 and §8;
  the claim on #14 is confirmed. §12 records the answers. §3 to §9 give the
  rules; the tables, the SQL and each operation's errors are written down in
  the plan.
- **Item:** [Plan 2.4](../../paths/plan-2.4-responsive-signing.md), issue
  [#14](https://github.com/occupysaas/signxline/issues/14)
- **Parent:** [roadmap](2026-11-06-signxline-roadmap-design.md) §3.6 and §7.2;
  [breakdown](2026-11-06-signxline-breakdown-estimates.md) §3
- **Beside it:** [Plan 2.2](2026-12-26-signxline-plan-2.2-template-format-design.md)
  (merged; the template format and its resolved document),
  [Plan 1.5](2026-12-23-signxline-plan-1.5-signing-experience-design.md)
  (merged; the signing app and its budget), and Plan 2.1 (claimed, D-0210
  answered, being built on `plan-2.1-templates-api` — its envelope-from-template
  path is where template-sourced documents come from)
- **Sources:** the code of `main` at `db89909`; DocuSign's MIT-licensed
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
and the document is laid out by `signxline-templates` at send, not by
Gotenberg. So the PDF of record, its tabs at the spots, the reflowed text and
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
`documentBase64`, `fileExtension` or `contentType` (D-0242). An HTML document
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
| `source` | Required. HTML code: the document's source (§4). `source: "document"` with bytes (`documentBase64` beside it) keeps today's behaviour: the whole `htmlDefinition` is ignored and logged, and the signer sees the document's pages — the converting-PDF how-to sends it that way. `source: "document"` without bytes is 400 naming `source`. HTML together with bytes is 400 naming both. Text with no element in it is 400 naming `source`. |
| `maxScreenWidth` | Whole pixels, 1 to 10000, optional. Screens wider than this get the page view by default; absent means reflowed at every width. |
| `showMobileOptimizedToggle` | Optional boolean, default true. False hides the toggle. |
| `headerLabel` | Optional plain text, 1 to 200 characters, shown above the reflowed text. An HTML tag in it is refused: `headerLabel` must be text. |
| `removeEmptyTags` | Optional comma-separated names of block tags of §4 (`p`, `div`, `h1`–`h6`, `ul`, `ol`, `li`, `table`, `tr`, `td`, `th`, `blockquote`). A listed tag with no text in it (children included) is removed. |
| `displayAnchors`, `displayAnchorPrefix` | For an HTML source: `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming the field (smart sections). A hidden section that became visible would show text the sender hid. With `source: "document"` and bytes the whole object is ignored, as above. |
| `displayOrder`, `displayPageNumber`, `documentGuid` | Ignored and logged: they place or name a section of a paged document. |
| `documentId` | If present it must equal the document's ID, else 400 naming `documentId`. |

A document with `htmlDefinition` HTML has no bytes of its own: `documentBase64`,
`fileExtension` or `contentType` beside it is 400 naming both. A document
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

### 4.2 Limits (D-0248)

The template format's numbers, where they apply (2.2 §4): source HTML 2 MiB
of UTF-8; nodes 20,000 and depth 32; lists inside lists 6; spots 1,000; the
text after filling 2 MiB; inline elements after filling 100,000. Over a
limit: 400 naming the limit. A document whose layout fails is
`UNABLE_TO_LOAD_DOCUMENT` with its ID, as a template is today.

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

Not offered: `ResponsiveHtml_GetTemplateHtmlDefinitions`,
`…GetTemplateDocumentHtmlDefinitions`, `…PostTemplateResponsiveHtmlPreview`,
`…PostTemplateDocumentResponsiveHtmlPreview` — no templates yet (Plan 2.1);
the matrix rows say so.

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

**The screen.** `ReflowView.vue`, a lazy part like `SimpleMode.vue` (within
the 150 KB budget; it loads when the first document with a reflow opens).
The reflowed text is the page: the document's name as its heading, blocks in
order, fields in their line. The bottom bar is Plan 1.5's: "Field N of M" and
Next, which scrolls to the next required empty field and focuses it; Finish
when none is left. Focus and the keyboard work as on the page view: a field
near the bottom scrolls into view.

**Which view opens.** A document with a reflow opens reflowed when
`maxScreenWidth` is absent or the viewport is at most it; wider screens open
the page view. Plan 1.5's mode switch adds the other view of the same document
when `toggle` is true and is hidden when false; the choice holds for the
session as simple mode does. A document without a reflow shows pages in both
views. In one envelope each document keeps its own way.

**Same fields, same values.** The reflowed view uses the same field store,
saves and revision as the page view: a field has one ID and one value whichever
way it is shown, and changing view mid-way loses nothing.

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

Plan 2.1 is being built (claimed, D-0210 answered). This plan builds the
template side in parallel, as agreed: `html()` and the tree in
`signxline-templates`, the storage columns, the content and htmlDefinitions
reads. Plan 2.1 merges first; this plan then makes the envelope-from-template
path store the resolved document and adds one test that goes from a template
through the API to the reflowed view — that test is part of "done when", and
the pull request can then say `Closes #14`. The resolved document's column is
this plan's (D-0249); the two specs agree that Plan 2.1's migration adds no
column for it.

## 8. Storage and upgrade (D-0249)

- One migration (`-- oldest-server: this`): the document table gets nullable
  columns — kind of reflowed source (`html` or `template`), the original
  source HTML (a blob), the resolved document JSON (a blob) and the settings
  (`max_screen_width`, `toggle`, `header_label`, `remove_empty_tags`). Old
  servers cope: new nullable columns. Existing rows get nothing; documents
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
| D-0240 | One resolved document model for template and HTML sources | §2.1: PDF, tabs and reflow from one layout |
| D-0241 | HTML sources map into the template format's blocks and spots; every tag of DocuSign's allowed list keeps its text or is refused by name; `number` a spot kind; `sub`, `sup`, `s`, `strike`, `del`, inline `display: none` and `visibility: hidden` refused; `<style>` ignored and logged; images, merged cells, `list`, `radioGroup`, `note` refused (follow-up issue) | §4: what the sender wrote, nothing silently hidden |
| D-0242 | `htmlDefinition` accepted: `source` HTML, `maxScreenWidth`, `showMobileOptimizedToggle`, `headerLabel`, `removeEmptyTags`; `source: "document"` with bytes ignored and logged, without bytes refused; smart sections refused for HTML sources; `displayOrder`, `displayPageNumber`, `documentGuid` ignored and logged | §3 |
| D-0243 | Four envelope htmlDefinitions operations; template ones left out; `documentIdGuid` absent; original source for HTML documents, generated HTML for template documents | §5 |
| D-0244 | The app gets a JSON tree and renders it with components; lazy `ReflowView`; toggle and `maxScreenWidth` | §6 |
| D-0245 | Template sources keep the resolved document with the envelope document; moved tabs → pages; built in parallel, Plan 2.1 merges first, then the API test from a template to the reflowed view | §7 |
| D-0246 | Tabs in HTML: spot tags and JSON markers; ten spot kinds; no positions for HTML-source tabs; neither role nor ID → the only signer; `name` optional; `ds-signature` treated as empty; `value`, `checked`, `readonly`, `maxlength` accepted where the tab type has the field; `disabled`, `pattern`, conditional and shared attributes refused | §4.1 |
| D-0247 | No sender HTML as markup in the signing page; parse and layout in the worker child | §9 |
| D-0248 | Template limits reused for HTML sources; budget and target of 1.5 stay | §4.2, §6 |
| D-0249 | One migration, nullable columns (the resolved document column is this plan's only); `html5ever` dependency; matrix rows | §8 |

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
