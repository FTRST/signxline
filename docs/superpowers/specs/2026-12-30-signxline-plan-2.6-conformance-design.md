# signxline — Plan 2.6 Design: Conformance of Sub-project 2

- **Status:** Written 2026-12-30 while the maintainer was away. They asked for the work to go
  on without waiting for approval. §8 lists what they should look at.
- **Item:** [Plan 2.6](../../paths/plan-2.6-conformance.md), issue
  [#16](https://github.com/occupysaas/signxline/issues/16)
- **Parents:** [roadmap](2026-11-06-signxline-roadmap-design.md) §7.2 and §9.1;
  [Plan 1.8 design](2026-12-23-signxline-plan-1.8-conformance-release-design.md), whose
  harness, isolation and rules for a pass (D-0184) apply here unchanged
- **Needs:** Plans 2.1 to 2.5, all merged

## 1. Purpose

Show that software written for DocuSign's templates works with signxline by changing only its
configuration, and that the PHP and Ruby SDKs can use signxline at all.

### 1.1 Done when

1. DocuSign's examples 8, 9, 13 and 17 pass in Node, Python, Java and C#, their code unchanged:
   16 more results in the matrix.
2. Example 38 has a result that says what is missing (§3.2), 4 more.
3. The PHP and Ruby SDKs pass the smoke test of §4.
4. All of it runs on GitHub, each job under 15 minutes, and the matrix is from a full run.

### 1.2 What the other examples of sub-project 2 do already

Plans 2.3 and 2.5 brought their own: bulk send, pausing, conditional recipients, scheduled
sending, delayed routing, signing in person, document visibility, embedded sending and the
embedded console are scenarios 14 to 23. They stay as they are.

### 1.3 Out of scope

- Changing an example, or a special case in the server for one
- PHP's and Ruby's example repositories. The roadmap asks for smoke tests of the SDKs.
- Examples of other items: brands (3.3), SMS and identity checks (3.4), payments, document
  generation, focused view and 21 CFR part 11
- Formula tabs and merged table cells (§3.2)

### 1.4 What would make this a failure

- A cell says "pass" though nobody looked at what the server kept.
- "Not offered" becomes a place to hide a bug.

## 2. Approaches

| | Approach | Trade-off |
|---|---|---|
| **A** | **More scenarios in the harness of Plan 1.8, and PHP and Ruby as clients with one check of our own (chosen)** | The isolation, proof of unchanged source, reports and weekly run are there. PHP and Ruby need no example repository. |
| B | PHP and Ruby as full languages, with their example repositories | 66 more cells and two web frameworks to install. More than the roadmap asks. |
| C | PHP and Ruby in `spikes/sdk-smoke` | That kit runs by hand and has a server set-up of its own. Nobody would notice when it breaks. |

## 3. The scenarios

They are numbered after the last scenario on `main` at the merge. Plan 3.3 also brings
scenarios; whichever merges second moves up. Below they are named by DocuSign's number.

| Example | What it does | The harness gives | Also checked |
|---|---|---|---|
| 8 Create a template | looks for a template by name and creates it if there is none | a name, where the example takes one | the stored template: name, document, both roles, each tab with its label, kind and place. A second call finds it and makes no other. |
| 9 Use a template | sends from the template with two roles | the template of 8 | recipients and tabs came from the template; the signer signs by mail; `completed`; the copy gets its mail |
| 13 Add a document | composite template: the stored one and an HTML document, embedded | the template of 8 | two documents in order, tabs on both; signs in the browser; `completed` |
| 17 Set tab values | sends from the template with values, a further tab and a custom field, embedded | the template of 8 | each value as stored and as shown to the signer; the custom field; the finished values in `form_data` |
| 38 Responsive signing | an HTML document with formula tabs, embedded | nothing further | §3.2 |

- 9, 13 and 17 use what 8 made. If 8 fails they are **not run**, as in Plan 1.8.
- Each language's 8 has a server of its own, so each really creates.
- The stored template is read with a plain request, never only through the SDK.
- Sealing isn't judged by the validators again. Scenarios 1, 2, 10 and 11 do that, at both
  levels, and templates change nothing about it. One level is enough here.
- The browser fills what is required: it takes a list's value, a radio button and a number if
  the field is empty and required.

### 3.1 Where the examples differ

Their arguments are those of each example's own page. Known from reading them at the pinned
commits; the runs of 2026-12-30 agree:

- Node's 17 writes one new text tab with field names in another style. The SDK drops them, so
  the tab arrives without a label or a place. signxline leaves such an item out (D-0214).
  The check for Node asks for the other values only.
- No language's 17 sets the number. The signer types it, and it has to arrive.
- C# asks for the template by name in its launcher, not in the example's function.

The runs found two faults of signxline, both mended (D-0260): a role's value for a list tab
was refused, and in composite templates a carbon copy got its recipient ID before the signer.
No example has a fault. A fault of an example needs the proof
that Plan 1.8 asks for: the run must see that very fault.

### 3.2 Example 38

It can't work today. It sends three `formulaTabs`, which signxline refuses everywhere (matrix,
"refused lists and fields"), and its HTML has a cell over three columns, which Plan 2.4 refuses.
A formula is arithmetic over other fields. It has to be worked out while someone types, checked
by the server at the end, and kept in the sealed file. That is a feature with a design of its
own, not a repair.

- A fourth kind of result, **not offered**: only for a cell named in a list, with the exact
  refusal that is expected. The harness runs the example and passes this result only if the
  server answers `NOT_IMPLEMENTED_IN_THIS_RELEASE` and names `formulaTabs`. Any other answer,
  success included, is a failure, so the entry can't outlive the gap.
- It isn't a pass. The table shows "not offered" and the reason stands below it.
- A release may go out with it, as with "faulty example".
- Follow-up tickets ask for formula tabs (#127) and merged cells (#116).
- What signxline does offer of responsive signing is proved in the smoke test (§4, step 6) and
  by the browser tests of Plan 2.4.

## 4. PHP and Ruby

A small client of ours per SDK, run as a test client and pinned: `docusign/esign-client` 10.0.0
and `docusign_esign` 8.0.0, both MIT. Their packages are locked, installed with the network and
run without it, like the others.

Each step uses the SDK's own classes and prints one line. The first that fails ends the run.

1. A token by the JWT grant, and the account from userinfo.
2. A draft with a PDF, a signer with an anchored signature and a text field, a carbon copy and
   a custom field. Sent afterwards by an update.
3. Read back: status, recipients with tabs, documents, custom fields, form data, the list of
   envelopes.
4. The combined PDF: a file that starts as a PDF, byte for byte what a plain request gets.
5. A template, then an envelope from it by role.
6. An HTML document with a signature and a text field in the text, embedded. The recipient view
   gives an address, and the harness's browser signs there.
7. An unknown envelope gives the SDK's own exception, with status 400 and
   `ENVELOPE_DOES_NOT_EXIST`.
8. Into the recycle bin and back.

The harness then looks at each envelope with a plain request. The client's word isn't enough.

- In the report this is one of signxline's own checks, beside `settings`, and not in the table
  of examples. `matrix.md` names the two SDKs and the versions in prose; the harness compares
  that text with the pins.
- `settings` stays with the four languages. An own check says which languages it has.

## 5. When it runs

| When | What is new |
|---|---|
| Pull request | Node: the new scenarios. `php` and `ruby`, a job each |
| Push to `main` or a plan branch | all languages; `php` and `ruby` |
| Weekly | the newest PHP and Ruby SDK too |

If a language's job comes near 15 minutes, its scenarios are split over two jobs. No check fails
because something took long, beyond the harness's existing limits that end a hang.

## 6. Testing the harness

These must turn a result red:

- a template that is stored without one of its tabs
- an example that is "not offered" and gets another refusal, or succeeds
- a list of "not offered" cells that names a cell twice, or one that isn't there
- a smoke client that ends early with status 0
- a smoke client that says a step passed whose envelope isn't on the server

## 7. Decisions

| ID | Decision |
|---|---|
| D-0260 | The scenarios of sub-project 2 and what each must show (§3) |
| D-0261 | "Not offered", and that example 38 has it (§3.2) |
| D-0262 | What the PHP and Ruby smoke test covers (§4) |

A difference that a run finds gets the next ID, with the public page that settles it.
`CLEAN_ROOM.md` applies: what is seen only in an example or SDK isn't yet confirmed.

## 8. For the maintainer

1. **Example 38 as "not offered"**, with a ticket for formula tabs, rather than building formula
   tabs in this item. The roadmap says that the matching scenarios pass. This one doesn't.
2. **Smoke tests of the SDKs only** for PHP and Ruby, without their examples.

## 9. Dependencies

Test only, never shipped: the two SDKs (MIT) and what they need (`firebase/php-jwt`, BSD-3-Clause;
Ruby's `jwt`, `addressable`, `typhoeus`, `ethon`, `ffi`, `public_suffix`, `json`), and the official
`php` and `ruby` images. The builder checks each licence against `CLEAN_ROOM.md` and names it in
the pull request.
