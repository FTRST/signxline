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
| **A. The render worker writes the finished file with an empty space for the signature; the server hashes and signs (chosen)** | The key never meets an untrusted PDF, and the server never parses one. It must rely on the worker for what the file shows (§6.1). |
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
   `complete_envelope`: a signer's finish or a certified delivery. (The last
   open recipient can't be removed, D-0133.) The envelope stays `delivered`
   (D-0156).
2. The job reads the envelope with its version and the head of its audit trail,
   takes **one time** as the time of completion, and works out the final state:
   status, times, carbon copies completed.
3. It makes the files from that state (§5, §6) and writes them as blobs,
   outside any transaction.
4. In one transaction it checks that the version and the head of the trail are
   the same, applies `Finalize` with that time, records the files, adds the
   audit events (§6.4), and queues mails (§8) and Connect events.

If step 4 finds something changed, the files are dropped and the job starts
again from step 2, or ends if the envelope was voided. After an unclear commit
the blobs are kept, as `write.rs` does; the sweep of orphaned blobs removes
them where an operator has turned it on.

- **Once only.** Two workers may both make files, also when one lost its lease.
  One commit wins; the other finds the envelope final and drops its own.
- **No lost job.** The job's dedupe key is the envelope and its version, so a
  later change that again leaves nobody to act gets a job of its own.
- **Retries.** Ten attempts with growing pauses. Then a warning is logged and
  the metric `signxline_completions_stuck` goes up. An hourly job queues every
  open envelope with nobody left to act and no waiting job. This state is SP1
  design's "completing" flag; it needs no column. The hourly job also completes
  envelopes signed before this plan was installed.
- **Meanwhile** the envelope can still be voided (Plan 1.5 spec §6.6).

### 4.2 Nothing may fail for the first time after everyone signed

What can go wrong because of a document or a text goes wrong **before the send
or at the field**, where someone can act. Plan 1.4b already tries a stamp at
the send. This plan widens the trial: it makes all files of §5 and §6.5 with
the real names and subject, the largest signature images that Plan 1.5 allows,
and the longest value of each tab, and drops the result.

- **Limits for the whole envelope**, checked at the send: 2000 pages and 10,000
  tabs together, besides the 100 MB of SP1 design. The trial runs under the
  same worker limits as the completion, so what passes once passes again. The
  limits for completion are higher than those for page images.
- Changes after the send that alter an input (a recipient's name, a new
  recipient, their tabs) are checked in the same way.
- **At each finish**, before it is accepted, the signer's text is laid out, and
  refused at its field if it has no place or no font (§5.2). The server also
  adds up what all values so far bring into the files: text, images, and every
  font used, at its full size and once per document. This must stay within a
  reserve that the trial at the send left free. The largest signature images of
  every signer are set aside in it from the start, and text can't use that
  part. So a signature always fits, and only unusual text can exceed the rest;
  it is refused at the field too.
- What the server itself records for the certificate can't stop it: browser
  names and what a sender's app states about a signer are cut to 256
  characters, and a character without a font is written as its code.
- A document that already has a digital signature is refused with
  `UNABLE_TO_LOAD_DOCUMENT`: drawing on it would break that signature, and the
  public troubleshooting page uses the code for this case. 1.4b refuses it
  only with `transformPdfFields`.
- **Envelopes sent before this plan** had no trial. If one can't be completed,
  it stays `delivered`, the log names the document and the reason, and the
  sender can void it and send again. Nothing is completed with less than all
  its files.

## 5. The finished pages

### 5.1 What happens to a document (D-0160)

In the worker, starting from the working copy **(1.4b)**:

1. **Form fields that are left** are drawn as the page images of the signing
   page show them, then removed. A visible field without a usable appearance is
   refused at the send; the spike would have dropped it silently. Other visible
   annotations (comments, stamps, drawings) are drawn into the page in the same
   way and removed, since a reader would paint them over the signatures. Links
   stay as bare areas: an appearance or border of their own is drawn into the
   page too and then taken off the link. An annotation that can't be drawn is
   refused at the send.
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

- Font, size and bold come from the tab. Italic, underline and colour are
  ignored, as Plan 1.4b decided.
- A list prints the `text` of the chosen item, not its `value`; a numerical tab
  prints the formatted number, not `numericalValue`.
- **Every value has a fixed area**, set at the send and shown to every signer:
  the tab's width and height. Without a height it is one line; without a width
  it reaches to the next tab or the edge of the visible page.
- Text wraps within its area. If it doesn't fit, it gets smaller, down to 6
  points. If it still doesn't fit, it is refused, at the send or at the
  signer's field. **It is never cut off, left out, or drawn over anything
  outside its area,** so nobody's later answer can hide what an earlier signer
  saw.
- The rule is in `signxline-core`, and the signing page shows its result. The
  finish stores the lines and the font used, and exactly those are drawn, so a
  later change of fonts moves nothing.
- **Fonts.** Built in: metric-compatible replacements for the usual sans,
  serif and fixed-width fonts, for Latin, Greek and Cyrillic. The Docker image
  adds Noto fonts for more scripts, and `completion.font_dir` takes others.
  Text with a character that no font has is refused in the same two places.
- **Date signed** is the time of the signer's finish, in the account's format
  and time zone. It is fixed at that moment, and later changes of the settings
  don't touch it. The envelope ID stands where 1.4a puts it (D-0143). The
  account settings `dateFormat` (default `MM/dd/yyyy`) and
  `timeZone` (default UTC) are set by `seed` and a new command `account set`.

### 5.3 `combined` (D-0162)

The documents in order, as one PDF. The public pages say that the certificate
is included when `certificate=true` and that the default is `false`.
**SP1 design §10 always includes it; this plan follows the public pages.**

- So there are two files, with and without the certificate. With one document,
  the one without is that document's own sealed file.
- **What is carried over:** page content, resources, page boxes, rotation, web
  links, links and bookmarks to places in the same document (each written as a
  direct target), and layers with the states of the document's default view.
- **What is not:** page labels, further layer views and automatic layer states,
  and tags for screen readers. Each document's own sealed file keeps its tags.
- A document whose visible layers depend on more than its default view is
  refused at the send, since a reader could show something else than was
  signed.
- Tests check targets and layers in the file's structure. In addition each page
  is rendered small and compared with its source page; a difference stops the
  job.

## 6. Evidence

### 6.1 The seal (D-0163)

Each document, both combined files and the certificate get one PAdES
signature. The worker writes the file with the signature objects and a space
of zeros. The server then hashes and signs.

- **In the file,** as in `spikes/pades`: a signature dictionary with `/Filter
  /Adobe.PPKLite`, `/SubFilter /ETSI.CAdES.detached`, `/M`, `/ByteRange` and
  `/Contents`; an invisible, locked field on page 1; `/SigFlags 3`.
- **In the CMS:** detached, SHA-256, `content-type`, `message-digest` and
  `signing-certificate-v2`, no `signing-time`, and the certificates up to but
  not including a foreign root; the instance's own authority is included.
- **The space** is sized for the certificates plus 16 KB. If the signature
  doesn't fit, the file is made again with twice the space, up to 128 KB; then
  the job fails.

**Who checks what.** The server checks bytes only: the space holds nothing but
zeros between `<` and `>`, and `/ByteRange` covers all the rest. Before that a
**second, fresh worker** opens the finished file, from the server's own copy of
the bytes. It finds the signature field in effect by itself, without being told
the first worker's offsets, and returns the place of its `/Contents` and
`/ByteRange`. **The server signs only if both workers name the same place, and
only that copy.** The second worker also checks that the pages are those of the
source with the values on them, and that nothing of §5.1(2) is left.

This keeps the key away from hostile files and catches faults. It doesn't
protect against someone who has taken over both workers: they could have a
false file sealed. The certificate and the audit trail would still name the
original document's hash. The README says this plainly.

The seal says "this server made this file for this account, and it hasn't
changed since". It is not the signature of the people named in it, and the
certificate says so.

### 6.2 Keys and certificates (D-0164)

- By default the instance makes its own authority (ECDSA P-256) at first use,
  and one seal certificate per account. Both keys are stored under the master
  key, like the token keys. `account.seal_key_id` names the account's current
  one.
- The authority is valid for 20 years, a seal certificate for 5, but never
  longer than its authority. A new seal certificate is made a year before the
  end, and a new authority when the old one has less than 5 years left. Old
  ones stay on record.
- Making and choosing the current key is one transaction, so two workers can't
  make two. A job uses one key throughout, and checks in its last transaction
  that it is still valid and not revoked.
- **Revocation.** A strict validator asks whether the seal certificate was
  revoked, and without an answer it may not give a full pass. So each authority
  signs a revocation list: made with the authority, again at once when a key is
  revoked, and else weekly, valid for 30 days. If renewal fails, a warning and
  a metric say so. All authorities' lists are served at
  `<seal.public_url>/seal/<authority>.crl`, and the certificates name that
  address. It must stay reachable for as long as files are checked.
- A server without a public address leaves `seal.public_url` empty. Its
  certificates name no list, and `keys export-crl` gives it to whoever checks a
  file.
- An operator can use their own certificate and key instead
  (`seal.certificate_file`, `seal.key_file` as PEM, or `seal.pkcs12_file`):
  ECDSA P-256 or P-384, for all accounts. Key and certificate must match, the
  certificate must allow signing and be valid, or `serve` refuses to start. It
  is checked again for each job, and a warning is logged from 60 days before it
  expires. Its issuer answers for revocation.
- `keys rotate seal --account <id>` makes a new seal key;
  `--revoke` also puts the old one on the list. `keys export-ca` prints the
  authority's certificate, for people who want to trust it. Without that trust
  Adobe Reader shows "unknown signer", which the README explains.

### 6.3 Timestamps

- `seal.tsa_url` names an RFC 3161 authority; `seal.tsa_ca_file` the
  certificates to trust for it. What is stamped is the SHA-256 of the
  **signature value** in the CMS; the token becomes its unsigned attribute
  `signature-time-stamp`. Nothing else is sent.
- The answer must be granted, for our hash and our random number, signed by a
  certificate that chains to that file and whose only extended use, marked
  critical, is timestamping. Its time may differ from the server's by at most
  5 minutes. The request ends after 15 seconds or 64 KB.
- **If the authority fails, the job fails and is retried.** A file is never
  quietly sealed at the lower level.
- Without `seal.tsa_url` the seal is B-B and rests on the server's clock. The
  README recommends an authority, since a B-B seal can't be judged with
  confidence once its certificate has expired.

### 6.4 The audit trail (D-0165)

The certificate must hold the trail's **final** hash (SP1 design §9.4), and the
trail ends with `completed`. This works because the event is known before it is
written: the job has the head of the trail and the time of completion (§4.1).

- The job works out the event `completed` and its hash. That hash goes into the
  certificate and into each file's metadata.
- The last transaction adds exactly this event, and only if the head hasn't
  moved.
- Right after it comes the event `files_sealed` with the SHA-256 of every
  sealed file. A file can't contain its own hash, so these stand only in the
  trail.

So the certificate vouches for everything up to and including `completed`.
Later events, such as downloads, are in the trail but not in the certificate.
`signxline envelope verify --id <id>` checks both: the trail against the hash,
and the stored files against `files_sealed`.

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

The certificate can't state its own hash or that of a file that contains it;
see §6.4. All wording is marked as a
placeholder in the source. The maintainer reviews it before 1.0 (roadmap
§9.1).

**PDF/A.** SP1 design §10 asks for PDF/A-2b "where the input allows". The
certificate claims it, and CI checks the sealed certificate with veraPDF as a
condition. For documents, no Rust tool can tell whether the result conforms,
and a wrong claim is worse than none. So documents claim nothing, their own
claim is removed when they are drawn on, and the log says so. As SP1 design
§1.1 asks, CI also records veraPDF's verdict on the documents.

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
  (D-0172), if Plan 1.7 has merged. Otherwise 1.7 does this. **Only events of
  a completed envelope get sealed files.** An event from before that gets the
  originals, also if it is delivered late or again. Neither kind ever changes,
  so the event's own status is enough to choose. 1.7's size limit counts the
  certificate too.

## 8. Telling people

### 8.1 Mail

When an envelope is completed, the sender, each recipient without a
`clientUserId`, and each carbon copy get one mail with a link and no
attachment. Embedded recipients get none, as with invitations **(1.5)**; the
sender's app tells them.

### 8.2 The download page

`/signing/d/<token>` in the signing app: the envelope's subject, its documents,
and buttons for the combined file with the certificate and for each document.

- A link belongs to one envelope and to either a recipient, with their GUID and
  `link_version` (Plan 1.5 spec §4.6), or the sender, with their user ID and
  address. It works for 90 days and ends when that address changes.
- Opening needs a tap, so a mail scanner opens nothing. It starts a **download
  session**: the cookie and guards of Plan 1.5's sessions, but of its own kind,
  for 20 minutes. It can read the sealed files of this envelope and nothing
  else. Every file request checks it. A recipient's session holds their
  `auth_version`, as in Plan 1.5, so a changed access code ends it.
- **A recipient with an access code must enter it here too,** before the
  subject or a file name is shown. The same limits apply.
- The address is logged by route only, as for signing links.

### 8.3 The signer's own copy

The done screen of Plan 1.5 gets a download for signers who came by email.
Finishing ends their signing session and starts a download session of a second
kind, "own copy", with the same `auth_version` check and 20 minutes. It gives
one file: the unsealed `combined` with "In progress" across each page and with
the values of those who finished, or the sealed one once completed. If the
envelope is declined or voided, it gives nothing more. An embedded signer is
sent back to the sender's app, which can fetch the files over the API.

## 9. Data

One migration, numbered at merge time:

- `sealed_file`: envelope, kind (`document`, `combined`,
  `combined_certificate`, `certificate`), document number (0 where there is
  none, so that the unique key over envelope, kind and number works on both
  databases), blob, size, SHA-256
- `seal_authority` and `seal_key`: certificate, wrapped key, times, revoked at;
  `account.seal_key_id`
- `download_link`: hash, envelope, recipient with `link_version` or sender with
  address, times
- `download_session`: hash, envelope, kind, recipient with `auth_version` or
  sender with address, times
- the area, lines, font and size of each drawn value
- the account settings of §5.2

The blob rows and `sealed_file` rows are written in the last transaction.
Triggers refuse any change of a `sealed_file`. The envelope's row still changes
when it is moved to the recycle bin; its evidence doesn't.

## 10. Testing

- **First of all, a trial of the riskiest part:** a spike file, sealed as in
  §6.1 to §6.3, gets a full pass in EU DSS, as B-B and as B-T. The earlier spike
  only ran pyHanko. If DSS wants more than a revocation list, §6.2 changes
  before anything is built on it.
- **Validators in CI:** pyHanko and DSS, pinned, in containers without a
  network. Each gets the trusted certificates **and the current revocation
  lists** of the seal and the timestamp authority as files. DSS runs with a
  pinned policy. Checked apart: the verdict, the level, the timestamp. B-B and
  B-T; each kind of file; and files that must fail: one byte changed, a foreign authority, a
  revoked certificate, a timestamp for another hash.
- **Values:** golden renders per tab type; long text, every script of the
  bundled fonts, rotated and cropped pages, annotations under a signature; the signing page and the PDF break
  the same lines.
- **Merging:** layers, bookmarks and equal object names from the corpus; every
  corpus file that passes the trial at send also completes.
- **Hostile input:** a first worker that names another space than the one in
  effect, sends a bad
  `/ByteRange`, or dies; active content of each kind is gone.
- **Largest allowed envelope:** completes within the worker's limits.
- **Job:** stop at each step, an audit event in between, two workers at once, finalize against void and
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
| D-0162 | `combined` leaves the certificate out by default; what a merge keeps (§5.3) |
| D-0163 | The seal: what, by whom, how (§6.1) |
| D-0164 | Seal certificates and the revocation list (§6.2) |
| D-0165 | The final hash and `files_sealed` (§6.4) |
| D-0166 | Content of the certificate; no PDF/A claim for documents (§6.5) |
| D-0167 | Downloads before and after completion (§7) |
| D-0168 | Who gets the completion mail, and the download link (§8) |

The same pull request updates SP1 design §10, the matrix and the README.

## 13. Questions for the maintainer

1. **Fonts under OFL-1.1:** may they be bundled? *Proposed: yes, added to
   `CLEAN_ROOM.md`.*
2. **EU DSS (LGPL-2.1):** may it run in CI, in a container that is never
   shipped? *Proposed: yes.* Without it, §1.1(2) can't be met.
3. **`combined` without the certificate by default.** *Proposed: yes, as the
   public reference page says (read 2026-12-23).*
4. **`archive` without the JSON summary.** *Proposed: yes, same page.*
5. **Refusals at the send:** documents that are already digitally signed, that
   have form fields or annotations that can't be drawn, or whose layers depend on more than
   the default view. *Proposed: yes; better than changing what people sign.*
6. **No PDF/A claim for documents**, only a record in CI. *Proposed: yes.*
7. **Completion mail:** also to the sender, but not to embedded recipients,
   where SP1 design §10 says "every recipient". *Proposed: yes.*
8. **The revocation list** needs an address that stays reachable for years.
   *Proposed: yes by default, with `seal.public_url` empty for private servers.*

## 14. What other plans must provide

- **1.4b:** the worker's protocol must allow requests with several documents
  and with images, and limits that differ per kind of request.
- **1.5:** `Finalize`; values fixed at the finish, dates included; sessions and
  links that a download can build on; a check at the finish that lays out a
  signer's text, adds up its size and can refuse it; the area of each value
  shown on the page.

## 15. Left to the builder

The certificate's look, the format of worker messages, how pages are compared,
the wording of mails, and retry times.
