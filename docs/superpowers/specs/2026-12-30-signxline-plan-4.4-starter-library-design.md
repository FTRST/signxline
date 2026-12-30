# signxline — Plan 4.4 Design: Starter library

- **Status:** Decided 2026-12-30 under the maintainer's general go-ahead. The
  maintainer hasn't reviewed the choices in §6 one by one and can change any.
- **Item:** [Plan 4.4](../../paths/plan-4.4-starter-library.md), issue
  [#26](https://github.com/occupysaas/signxline/issues/26)
- **Builds on:** the [template format](2026-12-26-signxline-plan-2.2-template-format-design.md)
  (Plan 2.2). **Used by:** the editor (Plan 4.3).

## 1. Purpose

Someone who needs a common, short agreement shouldn't start from an empty page.
They pick a text they can read in a few minutes, fill in the blanks and send it.

**Done when** eight templates are in the repository, each parses, renders on Letter
and A4 as valid PDF/A-2b, carries the note that it isn't legal advice, and names its
source if it is adapted.

**Not in this plan:** a picker in the desktop app or the console (4.3 and later),
translations, versions for single states or countries, and conditions in the text,
which the format doesn't have.

**Failure would be:** a text that sounds safer than it is; wording taken from
somebody else; a blank that someone forgets and signs.

## 2. Approaches

| Approach | Trade-off |
|---|---|
| **A. Original texts in plain words (chosen)** | We own every sentence, so there is nothing to attribute and Apache-2.0 covers it. Needs care and a legal review before 1.0. |
| B. Adapt CC BY 4.0 agreements | Tested wording, but each needs attribution wherever it is offered (D-0224), and most assume a certain kind of company. |
| C. Generate them from building blocks | More flexible, and far more than eight files need. |

## 3. The files

`templates/NAME.sxl.json`, with `templates/README.md` as the index: what each is for,
when not to use it, its roles and blanks. No crate embeds them yet; Plan 4.3 decides
how the editor gets them.

| File | For | Roles |
|---|---|---|
| `mutual-nda` | Two sides share confidential information | Party A, Party B |
| `one-way-nda` | Only one side shares | Discloser, Recipient |
| `contractor-agreement` | Work by an independent contractor | Client, Contractor |
| `statement-of-work` | One job under an agreement that exists already | Client, Provider |
| `offer-letter` | Offering someone a job | Employer, Candidate |
| `media-release` | Using photos or recordings of an adult | Person, Organization |
| `bill-of-sale` | Selling a used thing between two people | Seller, Buyer |
| `contract-amendment` | Changing an agreement that both signed | Party A, Party B |

## 4. Rules for each

- **Language:** `en-US`, short sentences, "must" and "may" instead of "shall". One to
  three pages. A term is explained where it is first used.
- **Original:** written for this project from general knowledge of what such an
  agreement covers. Nobody opens another template, form book or generator to write
  one. If a text is adapted after all, only from CC BY 4.0, with `sources` and `NOTICE`.
- **`notice`:** every file has this sentence, then what to check in this one:
  "This template is not legal advice. Laws differ from place to place, so have a
  lawyer check it before you rely on it."
  It is for the person who fills the template in and isn't printed (D-0224). The
  index repeats it.
- **Nothing assumed in silence:** the governing law, every length of time and every sum
  is a blank without a default, or a plain sentence that the index names. No text
  says that it is enforceable or complete.
- **Blanks:** required, unless the sentence reads right without the value. `help` says
  what belongs there, with an example. The names of the parties are blanks; signers'
  names come from the `name` spot.
- **Spots:** each role has a `sign` and a `date` spot, and who signs for an
  organisation also `name` and `title`. The block is in `keepTogether`.
- **Sensitive data** isn't asked for: no birth date, no identity or account number.
- **Particular care:** the offer letter doesn't state "at will" as a fact but has the
  terms of ending the job as a blank. The contractor agreement says that what counts is how
  the work is really done, not the title. The NDAs keep the right to report
  unlawful conduct to authorities. The media release is for adults only, can be
  withdrawn for future use, and asks for commercial use with a checkbox of its own.
  The bill of sale isn't for land, or for vehicles that need an official form.

## 5. Tests

In `crates/signxline-templates/tests/library.rs`, for every file of the folder:

- it has the content that `to_json` writes, with a line for each field, so that edits can be reviewed;
- it has the sentence of §4 in `notice`, the language, and every rule on spots;
- every declared blank and role is used;
- with the values of `tests/files/library/NAME.json`, and with the longest names a
  sender would use, it renders on Letter and A4, in one to three pages, and the text of
  each value is in the PDF;
- the index names exactly the files that exist, with their roles.

`tests/validators/templates.sh` checks each on both sizes with veraPDF, as for the
example. A person reads every rendered page once before merging.

## 6. Choices for the maintainer

1. Eight templates, and which (§3).
2. All original, none adapted.
3. The United States as the first reader: Letter, `en-US`. The size is one field.
4. The legal review before 1.0 stays with the maintainer (breakdown §7). The README and
   the index say until then that no lawyer has reviewed the texts.

Decisions: D-0440 (original texts and the notice), D-0441 (which templates, and what
they leave out).

## 7. Follow-up

A picker in the editor and the console; other languages.
