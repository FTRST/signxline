# signxline — Plan 1.6 Design: Completion and Evidence

- **Status:** Draft, for the maintainer's review
- **Date:** 2026-12-23
- **Item:** [Plan 1.6](../../paths/plan-1.6-completion-evidence.md), issue
  [#8](https://github.com/occupysaas/signxline/issues/8)
- **Parent:** [sub-project 1 design](2026-11-06-signxline-sp1-core-api-design.md)
  ("SP1 design"), §7, §8, §9.4 and §10
- **Builds on:** Plans 1.4b
  ([#6](https://github.com/occupysaas/signxline/issues/6)) and 1.5
  ([#7](https://github.com/occupysaas/signxline/issues/7)), neither merged.
  Their specs were read on the branches `plan-1.4b-pdf-server` (1c89487, in
  dneidig's fork) and `plan-1.5-signing-experience` (39783b2). Parts that rest
  on them are marked **(1.4b)** and **(1.5)** and are checked again when they
  merge. No implementation starts before that.

## 1. Purpose

When the last person has signed, the sender and everyone who took part get a
PDF that shows what was agreed, who agreed and when, and that anyone can check
for later changes with ordinary PDF software.

### 1.1 Done when

1. A signed envelope becomes `completed` and gives the `combined`,
   `certificate` and `archive` downloads.
2. In CI the sealed `combined` PDF gets a full pass in both pyHanko and the EU
   DSS validator: as B-T with a test timestamp authority, and as B-B without.
3. Everything a signer saw and entered is on the pages, at its place.
4. A stopped process, a lost connection to the timestamp authority or two
   workers at once never give an envelope two completions, or none.

Milestone M1 (SP1 design §17) is reached here.

### 1.2 Out of scope

- PAdES B-LT and B-LTA; RSA seal keys (D-0009); keys in an HSM or KMS
- `portfolio`, `encrypt`, `documents_by_userid`, `shared_user_id`
- Certificates in other languages; brands
- Purging completed envelopes (no owner yet, `design-owners.md`)
- Anything learned from a DocuSign account, certificate or email. The
  certificate's layout and wording are original.

### 1.3 What would make this a failure

- An envelope that everyone signed can never be completed.
- The sealed PDF differs from what a signer saw.
- An envelope is `completed` without its files, or its files can change.
- A hostile PDF reaches the seal key.

## 2. Approaches

**Who writes the PDF, and who signs it**

| Approach | Trade-off |
|---|---|
| **A. The render worker writes the finished file with an empty space for the signature; the server hashes and signs (chosen)** | The key never meets an untrusted PDF, and the server never parses one. Needs a strict check of the space the worker names. |
| B. The server parses and signs, as the spike did | Simpler, but the process with the seal key and the database parses files made from strangers' uploads. |
| C. The worker signs | No second step, but a hostile PDF could reach the key. |

**How values are drawn**

| Approach | Trade-off |
|---|---|
| **A. `krilla` makes a transparent page of text and images, which is laid over the document's page (chosen)** | Font embedding, shaping and images come from the library that also makes the certificate. |
| B. Write text operators with `lopdf` | No new crate, but subsetting and shaping would be our own code. |

**When `combined` is made**

| Approach | Trade-off |
|---|---|
| **A. All files are sealed once, at completion (chosen)** | A download is always the same bytes. Costs storage. |
| B. Seal on request | Less storage, but each download differs, and a read needs the key. |

## 3. Parts

| Part | Where |
|---|---|
| Flattening, overlay, merging, signature space | `crates/signxline-pdf`, called in the render worker |
| CMS, timestamps, seal certificates | `crates/signxline-seal` (new); knows no PDF beyond offsets |
| Certificate of completion | `crates/signxline-certificate` (new), with `krilla` |
| The job, downloads | `apps/signxline`, `crates/signxline-api` |
| Keys, sealed files | `crates/signxline-store` |
| Download page | `apps/signing-ui`, `crates/signxline-signing` **(1.5)** |

## 4. Completing an envelope

### 4.1 From the last signature to `completed`

1. The transaction that leaves nobody to act also queues the job
   `complete_envelope`. It may be a finish, a certified delivery, or the
   removal of the last open recipient. The envelope stays `delivered`
   (D-0156).
2. The job reads the envelope with its version, and makes the files (§5, §6).
3. It writes them as blobs, outside any transaction.
4. In one transaction it checks that the version is the same and that still
   nobody has to act, applies `Finalize`, records the files, adds the audit
   event `completed`, and queues mails (§8) and Connect events.

If step 4 finds another version, the new files are dropped and the job starts
again from step 2, or ends if the envelope was voided or has someone to act
again. After an unclear commit the blobs are kept, as `write.rs` does. The
blob sweep removes those that nothing refers to.

- **Once only.** Two workers may both make files; one commit wins. The other
  finds the envelope final and drops its own.
- **Retries.** Ten attempts with growing pauses. Then a warning is logged and
  the metric `signxline_completions_stuck` goes up. An hourly job queues every
  envelope that waits without a job, so a stuck one is tried again. It also
  completes those signed before this plan was installed.
- **Meanwhile** the envelope can still be voided (Plan 1.5 spec §6.6).
- An envelope with only carbon copies left to serve completes the same way.
  Their recipients become `completed` with it (SP1 design §6.1).

### 4.2 Nothing may fail for the first time after everyone signed

Everything that can go wrong because of a document goes wrong **before the
send**, where the sender can act. Plan 1.4b already tries a stamp then. This
plan widens the trial: preparation runs the whole of §5.1 with sample values
and drops the result.

- A document that already has a digital signature is refused with
  `UNABLE_TO_LOAD_DOCUMENT`: drawing on it would break that signature, and the
  public troubleshooting page uses the code for this case. 1.4b refuses it
  only with `transformPdfFields`.
- Text that no font can draw is refused where it is entered (§5.2).
- Envelopes sent before this plan had no trial. If one can't be flattened, it
  stays `delivered` and is reported as stuck.

## 5. The finished pages

### 5.1 What happens to a document (D-0160)

In the worker, starting from the working copy **(1.4b)**:

1. **Form fields that are left** are drawn as they look, then removed.
2. **Active content is removed:** JavaScript, `OpenAction` and other automatic
   actions, launch, submit and import actions, XFA, sound, video, 3D and
   embedded files. Links to web addresses and to places in the document stay.
   Because nobody saw an embedded file while signing, the certificate says how
   many were left out.
3. **Values are drawn** (§5.2), and the envelope ID if `envelopeIdStamping` is
   set.
4. Metadata gets the envelope ID and the audit hash (§6.4).

The written file is compared with its source object by object, as 1.4a does.
Only what these steps change may differ. The result has no form but the one
the seal adds.

### 5.2 Drawing values (D-0161)

| Tab | Drawn |
|---|---|
| sign here, initials | the adopted image, whole and undistorted, at the bottom left of the tab |
| date signed | the signer's date (below) |
| names, email, company, title, text, number, numerical, date, list | the value |
| checkbox, radio | a mark if chosen; the empty box or circle otherwise |
| note | the sender's text |

- Font, size, bold, italic, underline and colour come from the tab **(1.4b)**.
- Text starts on the tab's first line. What doesn't fit its width goes on to
  the next line, and below the tab if need be. **It is never cut off or left
  out.** The signing page uses the same rule, from `signxline-core`, so that a
  signer sees the line breaks that will be printed.
- **Fonts.** Built in: metric-compatible replacements for the usual sans,
  serif and fixed-width fonts, for Latin, Greek and Cyrillic. The Docker image
  adds Noto fonts for more scripts, and `completion.font_dir` takes others.
  Text with a character that no font has is refused at the send, or at the
  field for a signer. Otherwise it would be found missing too late.
- **Date signed** is the time of the signer's finish, in the account's format
  and time zone. It is fixed at that moment, and later changes of the settings
  don't touch it. The account settings `dateFormat` (default `MM/dd/yyyy`) and
  `timeZone` (default UTC) are set by `seed` and a new command `account set`.

### 5.3 `combined` (D-0162)

The documents in order, as one PDF. The public pages say that the certificate
is included when `certificate=true` and that the default is `false`.
**SP1 design §10 always includes it; this plan follows the public pages.**

- So there are two files, with and without the certificate. With one document,
  the one without is that document's own sealed file.
- Bookmarks, page labels, tags and layers of each document are carried over
  under new names. Hidden layers must stay hidden. Each page of the result is
  rendered small and compared with its source page; a difference stops the
  job. The trial of §4.2 includes this.

## 6. Evidence

### 6.1 The seal (D-0163)

Each document, both combined files and the certificate get one PAdES
signature. The worker writes the file with an invisible signature field and a
space of zeros, and returns the file and the space's offsets.

The server then:

1. checks that the space lies inside the file, holds zeros only between `<` and
   `>`, and that `/ByteRange`, read as plain bytes at its named place, covers
   everything else;
2. hashes the two ranges with SHA-256, and builds a detached CMS signature with
   `signing-certificate-v2` and without `signing-time`;
3. adds a timestamp if one is configured (§6.3), and writes the result into the
   space. The space is sized for the certificates plus 16 KB for a timestamp.

The seal says "this server made this file for this account, and it hasn't
changed since". It is not the signature of the people named in it, and the
certificate says so.

### 6.2 Keys and certificates (D-0164)

- By default the instance makes its own authority (ECDSA P-256) at first use,
  and one seal certificate per account. Both keys are stored under the master
  key, like the token keys. `account.seal_key_id` names the account's current
  one.
- The authority is valid for 20 years and a seal certificate for 5. A new one
  is made a year before the end. Old certificates stay on record.
- **Revocation.** A strict validator asks whether the seal certificate was
  revoked, and without an answer it can't give a full pass. So the authority
  signs a revocation list, renewed weekly and valid for 30 days. It is served
  at `<seal.public_url>/seal/<authority>.crl`, and the certificates name that
  address. The list must stay reachable for as long as files are checked; the
  README says so.
- An operator can use their own certificate and key instead
  (`seal.certificate_file`, `seal.key_file` as PEM, or `seal.pkcs12_file`):
  ECDSA P-256 or P-384, for all accounts. Key and certificate must match, the
  certificate must allow signing and be valid, or `serve` refuses to start.
- `keys rotate seal --account <id>` makes a new seal key;
  `--revoke` also puts the old one on the list. `keys export-ca` prints the
  authority's certificate, for people who want to trust it. Without that trust
  Adobe Reader shows "unknown signer", which the README explains.

### 6.3 Timestamps

- `seal.tsa_url` names an RFC 3161 authority; `seal.tsa_ca_file` the
  certificates to trust for it. Only the hash of the signature is sent.
- The answer must be granted, for our hash and our random number, signed by a
  certificate for timestamping that chains to that file.
- **If the authority fails, the job fails and is retried.** A file is never
  quietly sealed at the lower level.
- Without `seal.tsa_url` the seal is B-B and rests on the server's clock. The
  README recommends an authority, since a B-B seal can't be judged with
  confidence once its certificate has expired.

### 6.4 The audit trail (D-0165)

The certificate must hold the trail's hash, but the trail ends with
`completed`, which comes after the certificate. So each names the other:

- The files hold the number and hash of the last event **before** completion.
- The event `completed` holds the SHA-256 of every sealed file.

A change to either is then noticed. The trail may get other events between the
two, for example a sent mail; that doesn't matter, because the chain covers
them.

### 6.5 The certificate of completion (D-0166)

An original layout in English, PDF/A-2b and tagged for screen readers:

- envelope ID, subject, sender, status, times, account
- each document: name, pages, SHA-256 of the original and of the sealed file,
  and embedded files left out
- each recipient: name, email, role, how they were identified (link by email,
  access code, or the sender's own app with what it stated), addresses,
  browser, signature image, disclosure accepted, times
- the hash of the audit trail, and in plain words what the seal does and
  doesn't show

The certificate can't state its own hash or that of a file that contains it.
Those are in the `completed` event only. All wording is marked as a
placeholder in the source. The maintainer reviews it before 1.0 (roadmap
§9.1).

**PDF/A of the documents:** SP1 design §10 asks for PDF/A-2b "where the input
allows". No Rust tool can check that, and a wrong claim is worse than none. So
only the certificate claims it, and a document's own claim is removed when its
pages are drawn on.

## 7. Downloads (D-0167)

`GET …/documents/{documentId}`:

| Asked for | `completed` | Before that, or `declined` / `voided` |
|---|---|---|
| a number | the sealed document | the stored original, as today |
| `combined` | sealed, per `certificate` | made on request, unsealed, with the values of those who finished |
| `certificate` | sealed | made on request, unsealed, with the present status |
| `archive` | ZIP of the sealed documents and the certificate | the same, unsealed |
| `portfolio` | `NOT_IMPLEMENTED_IN_THIS_RELEASE` | the same |

- `archive` holds what the public page lists and nothing else. **SP1 design
  §10 adds a JSON summary; it is left out.** File names come from the document
  names, cleaned and made unique.
- Unsealed files say "Not completed" on each page of the certificate and carry
  no seal. The documented `watermark` needs an account feature that signxline
  doesn't have, so it is ignored, as are `show_changes` and `language`.
  `encrypt=true` is refused.
- A draft with a document that isn't converted yet answers
  `ENVELOPE_IS_INCOMPLETE` for the three collections.
- Files made on request use the worker slots of page images **(1.4b)**, never
  those of completion.
- `Content-Disposition` has the file name, and `documentid` for single
  documents, as documented. `Content-Transfer-Encoding: base64` in a request
  gives base64.
- The list of documents gains an entry with `documentId` `certificate` once
  completed. The examples for this operation expect a `type` of `content` or
  `summary`; the plan's first task looks for a public page that confirms it.
- Each download of a sealed file adds the audit event `downloaded`, with the
  user or recipient.
- Connect payloads with documents or the certificate get the sealed files
  (D-0172), if Plan 1.7 has merged. Otherwise 1.7 does this.

## 8. Telling people

### 8.1 Mail

When an envelope is completed, the sender, each recipient without a
`clientUserId`, and each carbon copy get one mail with a link and no
attachment. Embedded recipients get none, as with invitations **(1.5)**; the
sender's app tells them.

### 8.2 The download page

`/signing/d/<token>` in the signing app: the envelope's subject, its documents,
and buttons for the combined file with the certificate and for each document.

- The token is bound to the recipient as a signing link is (Plan 1.5 spec
  §4.6), and works for 90 days. Opening the page needs a tap, so a mail
  scanner opens nothing.
- **A recipient with an access code must enter it here too.** The same limits
  apply.
- The sender's mail links to a page of the same kind, bound to the envelope
  and the sender's address at that time.

### 8.3 The signer's own copy

The done screen of Plan 1.5 gets a download. Before completion it is the
unsealed `combined` with "In progress" across each page; afterwards it is the
sealed one.

## 9. Data

One migration, numbered at merge time:

- `sealed_file`: envelope, kind (`document`, `combined`,
  `combined_certificate`, `certificate`), document number, blob, size, SHA-256
- `seal_authority` and `seal_key`: certificate, wrapped key, times, revoked at;
  `account.seal_key_id`
- `download_link`: hash, recipient or sender, times
- the account settings of §5.2

Rows of a completed envelope are never changed. Triggers refuse it, as for the
audit trail.

## 10. Testing

- **First of all, a trial of the riskiest part:** a spike file, sealed as in
  §6.1 to §6.3, gets a full pass in EU DSS. The earlier spike only ran pyHanko.
  If DSS wants more than a revocation list, §6.2 changes before anything is
  built on it.
- **Validators in CI:** pyHanko and DSS, pinned, in containers without a
  network, each with only the test authority trusted. B-B and B-T; each kind of
  file; and files that must fail: one byte changed, a foreign authority, a
  revoked certificate, a timestamp for another hash.
- **Values:** golden renders per tab type; long text, every script of the
  bundled fonts, rotated and cropped pages; the signing page and the PDF break
  the same lines.
- **Merging:** layers, bookmarks and equal object names from the corpus; every
  corpus file that passes the trial at send also completes.
- **Hostile input:** a worker that names a wrong space, sends a bad
  `/ByteRange`, or dies; active content of each kind is gone.
- **Job:** stop at each step, two workers at once, finalize against void and
  against an added recipient, an authority that hangs, ten failures and the
  hourly rescue. On both databases.
- **HTTP:** the table of §7, isolation, links after a changed address.
- **Browser:** the download page, with axe, and M1 from an SDK call to the
  sealed file.

## 11. Dependencies

- `krilla` (MIT or Apache-2.0); `cms`, `x509-cert`, `p256`, `p384` (Apache-2.0
  or MIT; `cms` is a release candidate and is pinned exactly); an RFC 3161
  crate or about 100 lines of our own; `zip` (MIT); a time-zone crate.
- **Fonts under OFL-1.1.** This licence is **not** on `CLEAN_ROOM.md`'s
  approved list. Plan 1.5's script fonts need it too.
- **EU DSS is LGPL-2.1.** It runs only in a CI container and is never shipped,
  but the list allows LGPL only for system libraries.

## 12. Decisions to log

| ID | Decision |
|---|---|
| D-0160 | What flattening removes and keeps; signed documents refused (§4.2, §5.1) |
| D-0161 | How values are drawn, fonts, dates (§5.2) |
| D-0162 | `combined` leaves the certificate out by default (§5.3) |
| D-0163 | The seal: what, by whom, how (§6.1) |
| D-0164 | Seal certificates and the revocation list (§6.2) |
| D-0165 | How certificate and audit trail name each other (§6.4) |
| D-0166 | Content of the certificate; no PDF/A claim for documents (§6.5) |
| D-0167 | Downloads before and after completion (§7) |
| D-0168 | Who gets the completion mail, and the download link (§8) |

The same pull request updates SP1 design §10, the matrix and the README.

## 13. Questions for the maintainer

1. **Licences:** may OFL-1.1 fonts be bundled, and may EU DSS (LGPL-2.1) run in
   CI? *Proposed: yes to both, added to `CLEAN_ROOM.md`.* Without DSS, §1.1(2)
   can't be met.
2. **`combined` without the certificate by default**, and `archive` without the
   JSON summary. *Proposed: yes, as the public pages say.*
3. **Documents that are already digitally signed** are refused at the send.
   *Proposed: yes.*
4. **No PDF/A claim for documents.** *Proposed: yes.*

## 14. What other plans must provide

- **1.4b:** the worker's protocol must allow requests with several documents
  and with images. Tab font fields are stored as sent.
- **1.5:** `Finalize`; values fixed at the finish, dates included; sessions and
  links that a download can reuse; a hook to refuse text that can't be drawn.

## 15. Left to the builder

The certificate's look, the format of worker messages, how pages are compared,
the wording of mails, and retry times.
