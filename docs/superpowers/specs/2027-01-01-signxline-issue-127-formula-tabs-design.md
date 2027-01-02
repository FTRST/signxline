# Formula fields (`formulaTabs`), issue #127: design

Status: draft of 2027-01-01. The choices in §§3–9 are the builder's; the
maintainer hasn't seen them. The claim on #127 is confirmed (`claimed`
label). §12 lists what the maintainer should look at first.

Sources: main at 4690f67f; the pinned swagger (`formulaTab` definition); the
developer guide pages *Calculated fields*, *Number fields* ("Use
numericalTab values in calculations") and *Requesting payment with tabs*;
the support pages *Calculated Fields*, *Mathematical Operations in
Formulas* and *Floor and If Functions* (read without a login); DocuSign's
example 038 (`responsiveSigning.js` and `demo_documents/order_form.html` of
code-examples-node at the pinned commit 079c5eb2).

## 1. Purpose

A formula field shows a value worked out from other fields: a line total,
a sum, a date 30 days after signing. Today `formulaTabs` is refused with
`NOT_IMPLEMENTED_IN_THIS_RELEASE` wherever tabs can be given (D-0145).

**Done when**

- envelopes, templates and the tab operations accept `formulaTabs` with the
  formulas of §3, and refuse the rest by name;
- the signing page shows the value while the recipient types (§6), and the
  server works it out again when a recipient finishes; the server's value
  is the one stored;
- the value is in the sealed PDF, in `form_data`, in the tabs a GET returns,
  in Connect payloads and in documents made from a template;
- example 38 passes in Node, Python, Java and C#, and its "not offered"
  entry (D-0261, matrix scenario 33) is removed.

**Out of scope**

- payments (`paymentDetails`, refused by name as today's payments are);
- list fields and text fields as inputs (§3.3);
- conditional fields driven by a formula (conditional fields are refused,
  D-0145);
- changing a formula after sending except through the tab operations that
  already allow tab changes.

**What would make this a failure**

- the page and the server disagree about a value a signer saw;
- a value worked out with binary fractions (0.1 + 0.2 shown as
  0.30000000000000004, or a cent lost);
- a formula that loops, or that costs unbounded time or memory;
- a formula that lets one recipient learn a value they couldn't see
  otherwise.

## 2. Approaches

1. **Evaluate in the server only.** The page shows the value once the
   recipient saves a field (one round trip per keystroke pause). Simple,
   one evaluator. Rejected: the issue asks for the value while someone
   types, and a signing page that waits on the server for each field feels
   broken on a slow phone line.
2. **One evaluator in Rust, the same one compiled for the page
   (WebAssembly).** One implementation, so they can't disagree. Rejected
   for now: the signing app has no WebAssembly build, and adding a toolchain
   for one feature is large.
3. **Two evaluators, one grammar, one shared table of cases (chosen).** The
   core crate has the evaluator (`signxline_core::formula`); the signing
   app has a small TypeScript one. A JSON file of cases
   (`crates/signxline-core/tests/formula-cases.json`: formula, inputs,
   rounding, expected text or error) is read by a Rust test and by a vitest
   test, so a difference fails CI. The server's value counts (§6.3).

## 3. What a formula may say

### 3.1 Grammar

Taken from the guide and support pages; where they are silent the rule is
ours and is marked (D).

```
formula  := compare
compare  := sum ( ("<" | ">" | "<=" | ">=" | "<>") sum )?
sum      := product ( ("+" | "-") product )*
product  := unary ( ("*" | "/") unary )*
unary    := "-" unary | primary
primary  := number | reference | call | "(" formula ")"
number   := digits ( "." digits )?          period only; "1,25" is an error
reference:= "[" label "]"                   the tabLabel of another field
call     := name "(" formula ( "," formula )* ")"
```

- Multiplication and division before addition and subtraction; brackets
  change the order (support page).
- A comparison gives 1 when true and 0 when false (D: the support page uses
  it for a total checked against 100, and `if` takes its result as the
  test). At most one comparison, outside a call's arguments only within
  `if`'s first argument (D).
- Functions, names matched without regard to case (D): `Floor(x)`,
  `if(test, a, b)` (support page); `AddDays(d, n)`, `AddMonths(d, n)`,
  `AddYears(d, n)`, `DateDiff(d1, d2)`, `Day(d)`, `Days(d)` (guide).
- References are in square brackets, as the guide and the swagger write
  them. A bare word is a syntax error naming the word (D): the support
  pages show the web editor's form without brackets, which the API doesn't
  document.
- White space is allowed between tokens.

### 3.2 Types

Every expression is a number or a date, checked before sending (D):

| Expression | Type |
|---|---|
| number, `Floor`, `Day`, `Days`, `DateDiff`, comparison | number |
| `AddDays`, `AddMonths`, `AddYears` | date |
| reference | the field's type (§3.3) |
| `if(t, a, b)` | `a`'s type; `b` must match |

Arithmetic takes numbers. A comparison takes two numbers or two dates (D).
The guide says a formula draws its input from number fields or from date
fields, not both: a formula that references both kinds is refused (the
number literals of `AddDays([signed], 30)` are not references, so that
stays allowed).

### 3.3 What a reference may name

`numberTabs`, `numericalTabs`, `dateTabs`, `dateSignedTabs` (guide) and
other `formulaTabs` (the issue asks for formulas over formulas). A label
that names a field of any other type, or no field, is refused naming the
formula tab and the label. Text fields with number validation and list
fields are inputs in the web editor but not in the API pages; signxline
refuses `validationPattern` anyway (D-0145), and list fields stay out (D).

A label must name exactly one such field in the envelope (D): two fields
with one label would make the value depend on which one was read. This
checks labels across recipients, because the issue asks for formulas over
other recipients' fields.

### 3.4 Values

- **Numbers are decimals, never binary fractions.** The evaluator works on
  a signed 128-bit integer with a scale of up to 18 places (D). Addition,
  subtraction and multiplication are exact within the bounds; division is
  worked to 18 places, rounded half away from zero. A result or an input
  past ±10^15 makes the formula empty with an overflow reason (D). No new
  crate: `Cargo.lock` has no decimal type, and 128 bits cover the bounds.
  The TypeScript side uses `BigInt` the same way.
- **Dates** are days, read from a date tab's `MM/dd/yyyy` value
  (`fields.rs`) and a date signed field's date. `AddMonths` and `AddYears`
  keep the day, or the month's last day when the month is shorter (D:
  31 January + 1 month = 28 or 29 February). `DateDiff(d1, d2)` is d1 − d2
  in days (guide). `Day(d)` is the day of the month, `Days(d)` the number
  of days in that month (guide).
- **An empty number counts as 0** (D), so a total shows the lines filled
  so far. **An empty date makes the formula empty** (D): there is no
  sensible zero date.
- **Division by zero** makes the formula empty (D), and the page says why
  beside the field.

### 3.5 Rounding and how the value is written

- `roundDecimalPlaces`: 0 to 2 accepted (the SOAP guide names 0 and 2;
  1 is ours). Anything else is refused by name. When absent: 2 (D; the
  docs give no default).
- Rounding is half away from zero, as `numerical::render` already rounds.
  `Floor` rounds down before it (support page: 1.5 + 1.25 gives 2 with
  Floor, 3 without, at 0 places).
- The stored `value` is plain: digits, a period, exactly
  `roundDecimalPlaces` decimals, a leading `-` when negative. A date result
  is written `MM/dd/yyyy` like a date tab.
- When every `numericalTabs` input shares one `localePolicy`, the field is
  drawn and shown in that format, with `numerical::display`; inputs whose
  currency policies differ are refused at send (guide: an API error); a
  `localePolicy` on the formula tab itself is ignored and logged (guide:
  "will be ignored"). The stored `value` stays plain, so `form_data` and
  Connect carry a number a program can read (D).

### 3.6 Bounds (D)

| Bound | Value | Why |
|---|---|---|
| formula length | 2000 characters | the swagger's maximum |
| nesting of brackets and calls | 32 | the parser is recursive |
| references in one formula | 100 | |
| formula tabs in an envelope | 1000 | evaluation is linear in these |
| chain of formulas over formulas | 16 | |

Each is refused by name at create, update and template save. Evaluation is
then at most 1000 × 2000 tokens, well under a millisecond each.

### 3.7 Circles

The references between formula tabs form a graph; a cycle is refused at
send (and at template save), naming the labels of one cycle. Evaluation
runs in topological order, so each formula is worked out once.

## 4. Fields of `formulaTab`

Compared field by field with the pinned swagger's `formulaTab` (131
fields, of which the `…Metadata` ones are ignored as today).

| Field | Treatment |
|---|---|
| `formula` | required, §3 |
| `roundDecimalPlaces` | §3.5 |
| position, anchor, page, document, size, font, `bold`, `tabLabel`, `tooltip`, `name`, `tabOrder`, `hidden`… | as a text tab |
| `required` | kept: the recipient can't finish while the formula is empty (division by zero, an empty date) (D) |
| `locked` | ignored: a formula field is always read-only (D); example 38 sends `true` |
| `value` | ignored on create and logged; the server's value replaces it (D) |
| `originalValue` | as other tabs: the value before the last finish wrote over it |
| `paymentDetails`, `isPaymentAmountMetadata` with a value | refused by name (payments not offered) |
| `concealValueOnDocument`, `validationPattern`, `validationMessage`, conditional and shared fields | refused by name, as for every tab (D-0145) |
| `maxLength` | ignored (D): the value is the server's |
| `disableAutoSize` | ignored, as for every tab |
| `localePolicy` | ignored and logged, §3.5 |

`formula` leaves `REFUSED_TAB_FIELDS` for this tab type only; on other tab
types it stays refused.

## 5. Where formulas can be given

Everywhere tabs can: envelope create, template create, the recipient tab
operations, composite templates, documents from templates. The formula is
checked when the tabs are checked; the reference checks of §3.3 and the
cycle check of §3.7 need every tab of the envelope, so they run where the
envelope is complete: at send, at template save, and at a tab change of a
sent envelope (the whole envelope is read then anyway). A draft may hold
a formula whose label names nothing yet; sending it is refused.

### 5.1 HTML sources (example 38)

Example 38 places its three formula tabs with `anchorString` (`/l1e/`,
`/l2e/`, `/l3t/`) written in the HTML source in white text. D-0246 refuses
a request tab on an HTML document unless a `{{"tabLabel": …}}` marker
places it: anchors don't work in HTML sources today. So example 38 can't
pass by formulas alone. Options:

1. **Anchors in HTML sources (recommended).** The reader finds the anchor
   text in the source's text runs, removes it, and puts the field's spot
   there, as a marker's spot; offsets are ignored (the layout places the
   spot, as for markers). Removing the text means its colour doesn't
   matter. It changes D-0246 and the reader #116 is changing (PR #189).
2. **Leave D-0246 as is** and name example 38 "not offered" for anchors in
   HTML instead of for formulas. The issue's "done when" would not be met.

This needs the maintainer's word (§12, question 1), and the work starts
after PR #189 merges.

## 6. The signing page

### 6.1 What the page receives

The field projection gets a `formula` part for a formula field: the
parsed expression (a small JSON tree, never the source text), the rounding,
the display format, and for each reference either the ID of a field of
this recipient on the page or a constant: the current value of a field of
another recipient, a date signed value, or another formula's value worked
out by the server (D). So the browser never gets a value the recipient
couldn't see on the documents anyway: a constant comes only from a field
the server would draw for this recipient (§8).

### 6.2 While typing

The page works out every formula field of the recipient after each change
of an input, in topological order, with the TypeScript evaluator of §2,
and shows the value in the field (read-only, announced to screen readers as
the field's value changes, with `aria-live="polite"` on the field). Both
views (pages and the phone view) show it.

### 6.3 At finish

`finish.rs` `answers` works out every formula tab of the envelope from the
stored values plus this recipient's answers, in the same transaction, and
writes each changed value with `fill_tabs` (D: formulas of other
recipients that depend on this one's fields are updated too). A required
formula that comes out empty is missing, as an empty required field is.
The page's value is never read.

## 7. When the server works formulas out

Whenever an input value can change, inside the same transaction:
recipient finish, a tab value change by the sender on a sent envelope,
a correction, a template applied with values, and envelope send (sender
values of inputs). A formula tab's stored value is therefore always the
one its inputs give. An envelope that completes has its final values
before it is sealed.

## 8. Security

- **No code in formulas.** The parser accepts the grammar of §3.1 only;
  the page gets a tree, not text to `eval`.
- **Bounds** of §3.6 are checked before evaluation; the evaluator has no
  loops and runs once per formula.
- **Values across recipients.** A constant in §6.1 is sent only when the
  referenced field is one this recipient would see drawn: its document is
  visible to them (document visibility) and its owner has finished. Other
  references are sent as "not yet" and count as empty, and the server's
  value at finish replaces the page's. So a formula can't reveal a field
  on a document hidden from its recipient — but the formula's value itself
  can, when it is drawn on a visible document. That is the sender's
  design; the guide says nothing about it. We refuse a formula whose
  reference lies on a document hidden from the formula's recipient (D).
- **Logs** never hold a value (as `fields::Value`'s `Debug`).

## 9. Storage and upgrade

- `tab_type = 'formula'` is a new kind of value in a column old servers
  read: an older server that reads the envelope fails to map it. So the
  migration is a fence, `-- oldest-server: this`, with no table change
  (as #116's `0040_reflow_v2`), and the changelog gets an Upgrade line.
- `TabProps` gains `formula: Option<FormulaProps>` (source text, rounding,
  display policy), kept in the existing `props` JSON column; no column.
- The stored `value` is the server's value; `original_value` as for other
  tabs.
- Migration number taken at merge time.

## 10. Tests

- Core: the shared case table (grammar, precedence, each function, month
  ends, leap years, empty inputs, division by zero, rounding 0/1/2 at .5,
  Floor, overflow, the bounds one past each, circles, mixed types);
  parser fuzz target beside the existing ones.
- Signing app: the same case table in vitest; a component test that the
  field follows an input as it changes.
- API: create/send refusals by name (unknown label, duplicate label, wrong
  type, cycle, payment, bounds); GET tabs and `form_data` return the value;
  templates carry formulas; Connect payload has the value.
- Signing: a finish writes the value; a second recipient's finish updates a
  formula of the first; the page's value is ignored (a test posts a wrong
  one); a reference on a hidden document is refused; both databases.
- PDF: the sealed PDF draws the value (text extraction).
- Conformance: example 38 in four languages; the "not offered" entry is
  removed.
- Break round: every refusal, the topological order, the fence.

## 11. Decisions

IDs are not yet assigned: #127 is not a roadmap item and owns no block
(§12, question 4). Provisional names:

| # | Decision |
|---|---|
| F1 | Grammar of §3.1: brackets only, one comparison giving 1/0, function names in any case |
| F2 | Types of §3.2, no mixing of number and date references |
| F3 | Inputs: number, numerical, date, date signed, formula; one field per label |
| F4 | 128-bit decimal, 18 places, ±10^15, half away from zero |
| F5 | Empty number = 0; empty date, division by zero → empty; required blocks finish |
| F6 | `roundDecimalPlaces` 0–2, default 2; plain stored value; numerical format for display |
| F7 | Bounds of §3.6; cycles refused |
| F8 | Server works formulas out in every writing transaction that changes an input, for every recipient |
| F9 | Page gets a tree and constants only for fields it could see; references to hidden documents refused |

Amended: D-0145 (`formulaTabs`, `formula` leave the refused lists),
D-0246 (anchors in HTML, if question 1 says so), D-0261 (example 38).

## 12. For the maintainer first

1. **Anchors in HTML sources (§5.1).** Example 38 places its formula tabs by
   anchor text inside the HTML source, which D-0246 refuses. Shall #127 add
   anchors to HTML sources (find the text, remove it, place the field
   there), after PR #189 merges? Otherwise the example can't pass.
2. **Empty values (§3.4).** An empty number counts as 0, and a required
   formula that can't be worked out (an empty date, division by zero)
   stops the finish. Right, or should an empty input make the formula
   empty?
3. **Default rounding (§3.5).** The docs give none: 2 places when
   `roundDecimalPlaces` is absent?
4. **Decision IDs.** #127 owns no block. Which IDs shall it use?
