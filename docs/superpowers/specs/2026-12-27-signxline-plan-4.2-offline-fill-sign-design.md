# signxline — Plan 4.2 Design: Offline Fill and Sign

- **Status:** Draft, for review
- **Date:** 2026-12-27
- **Covers:** Plan 4.2 ([#24](https://github.com/occupysaas/signxline/issues/24)),
  and the four points that Plan 4.1 handed on (4.1 spec §1.3)
- **Parents:** [roadmap](2026-11-06-signxline-roadmap-design.md) (§2.1 goal 5,
  §2.2, §3.4, §3.5, §4.4, §7.4),
  [breakdown](2026-11-06-signxline-breakdown-estimates.md) (§5),
  [Plan 4.1 design](2026-12-03-signxline-plan-4.1-desktop-shell-design.md),
  [Plan 1.6 design](2026-12-23-signxline-plan-1.6-completion-evidence-design.md),
  [brief](../../paths/plan-4.2-offline-fill-sign.md)

## 1. Purpose

The desktop app opens a PDF from the computer, lets a person fill in its form
fields or place their own, sign it, and save a flattened copy. If they have a
personal seal key, the copy can also carry a digital seal made with it. Nothing
goes over the network.

### 1.1 Done when

- With the network switched off, someone can open a PDF, fill it in, sign it and
  save a flattened copy. They can do this with or without a personal seal key (the brief's
  "done when").
- A PDF can be opened from the app, by dropping it on the window, from the system's
  file manager ("Open with", or a double click once the app is the handler), and from
  the command line.
- The saved copy has no form fields left. Its pages look like the pages
  the app showed (§4.1), with the values and the signature drawn on them. With a seal,
  pyHanko, run by hand, validates it as PAdES B-B (§9).
- A crash or endless loop on a hostile PDF ends only a worker process (§5).
  The app stays open and says that the file can't be used.
- The four points of 4.1 §1.3 are done (§8).

### 1.2 Out of scope

- Sending for signature, accounts, anything with a server (Plan 4.6).
- Qualified electronic signatures and any legal claim beyond the roadmap's wording
  (roadmap §2.2, §3.4). The app makes no claim about what a signature or seal means in law.
- A timestamp from a timestamp authority (B-T). It needs the network, which the
  app does not use until 4.6 (4.1 §2). A sealed copy is B-B.
- Saving a copy that is still a fillable form. That needs appearances for
  new values to be written into form fields, and `signxline-pdf` can't write them
  (§4.2). Track P owns that crate (brief, "Code areas").
- PDFs that already carry a digital signature, and PDFs that open only with a
  password. The app refuses both. Keeping an earlier signature valid needs an
  incremental update, which the crate doesn't write.
- Drafts: work on a document is not saved between runs of the app. Closing
  over unsaved work asks first (§8).
- Templates (4.3, 4.4), import of other formats (4.5), several documents at once.
- RSA seal keys. The seal crate takes ECDSA P-256 and P-384 only (D-0009).

## 2. How it is built

| Part | Where | What it does |
|---|---|---|
| The page | `apps/desktop/src` (Vue 3) | Shows page images, the field inputs over them, the signature editor and the dialogs. It never holds the file or a path |
| The app | `apps/desktop/src-tauri` | Holds the document's bytes, its values and the seal key; file dialogs; starts the workers; signs the CMS |
| A worker | same executable, started as `signxline-desktop --pdf-worker`, one process per request | Opens, reads, renders, flattens and draws PDFs, with limits (§5) |
| The engine | `signxline-pdf`, `signxline-fonts`, `signxline-core` (layout) and `signxline-seal` without its server parts (§6.4), by path | The server's library code |

This follows 4.1 §2: files, keys and PDFs are handled in Rust, and the page only
displays and asks through named commands. 4.1 §3 already planned for the app to use
`signxline-pdf` by path from 4.2 on. The app stays a workspace of its own, and the
engine crates are path dependencies that resolve with the app's own lock file.
`signxline-core` brings `aws-lc-rs`, and with it C code built by `aws-lc-sys`, into the
app's build on all three platforms. The plan checks that the macOS and Windows
builds of `desktop.yml` still pass.

## 3. What the person does

1. **Open.** "Open PDF…", a dropped file, or a file the system hands to the app.
   The app reads the file (at most 256 MiB, checked before reading) and asks a worker
   to prepare it (§4.1). A file that can't be used gets one message saying why, in plain words.
   The reasons are: password, already signed, damaged, too large or too complex, layers, and a
   field or annotation that can't be drawn. The message names no content of the file.
2. **Fill.** Every visible form field the worker finds (`Document::form_fields`) is
   shown as an input at its place on the page:

   | Field kind | Input |
   |---|---|
   | Text (one line or several, with its maximum length) | text input or text area |
   | Check box | check box |
   | Radio button | one choice in its group |
   | Choice (combo or list) | a selection from its options. A multiple selection keeps the first value and says so |
   | Signature (not signed) | a place to put the signature (step 4) |
   | Push button | not shown |

   - `form_fields` gives one entry per widget. Widgets with the same non-empty name share one
     value. A radio group is its name, and each button is its `on_state`. A field with an empty
     name stands alone.
   - Read-only fields keep their value and can't be edited. Hidden fields are neither shown
     nor drawn.
   - Required fields are marked, and saving with one empty asks first.
   - A value already in the file that the bundled fonts can't draw is found when the file
     is opened (§4.3). The field is marked, and it must be changed or cleared before saving.
     A read-only field can be neither, so a file with such a value in a read-only field is
     refused at open (a field that can't be drawn, step 1).
3. **Place.** The person can add their own items anywhere on a page: text, date
   (today's date as text, editable), check mark, signature and initials. An item
   can be moved, resized and deleted. Placed items are sized with the server's layout rules
   (`signxline_core::layout`).
4. **Sign.** The person makes a signature and initials once per run: they draw them, or type
   their name. The page makes a PNG of each and hands it to the app (`set_signature`), which keeps
   it for the run. A signature field or a placed signature takes that image.
5. **Seal (optional).** If a personal seal key is set up (§6), "Save signed copy"
   offers to seal it. The key's passphrase is asked for each time.
6. **Save.** "Save signed copy…" asks where. The default name is the original's
   name with `-signed` added. The original file is never overwritten: a target that is
   the same file as the original is refused, also when it is reached through a link or by
   another name. The check compares the device and inode, or the file ID on Windows. The app builds the copy (§4), writes it to a temporary
   file in the same folder and renames it, and the document then counts as saved. A copy
   that replaces another file keeps that file's permission bits on Linux and macOS (not its owner,
   group or access list; if the new file has another group, that group and the others get only
   what both had); a new one gets those of any new file. While the page has work that the app refused (§7.1), nothing
   is saved.

Keyboard use, labels, focus order and contrast follow WCAG 2.2 AA, as the 4.1 page
does. Every text is in `strings.ts`.

## 4. The saved copy

### 4.1 Prepared when opened

All the PDF steps are existing library calls. The server flattens when it completes an
envelope (`crates/signxline-api/src/complete.rs`), and draws, reserves the space and
checks it in its worker (`apps/signxline/src/render/finished.rs`). The app does the same,
in this order, each step in a worker:

1. **Open** (request `prepare`):
   - `Document::open(original)`. Then `has_signatures()`: a signed file is refused here,
     because the next call deletes signature fields without a word (`remove_form_fields`).
   - `form_fields()`.
   - `remove_form_fields()`, then `Document::open` of that and `flatten()`. Annotations
     become part of the page, and scripts, actions and embedded files go.
   - The result is the **prepared file**. Every refusal of `flatten`
     (`AnnotationWithoutAppearance`, `LayersNotSupported`, `CannotRewrite`) therefore comes
     at open, before the person has typed anything.
   - The app keeps the prepared file and the field list. Page images are rendered from
     the prepared file, so the person sees what will be saved, link borders included, as
     `flatten`'s documentation asks.
   - A file encrypted with an empty password opens. Its copy is not encrypted, so the
     permission flags of the original are gone. This is the crate's behaviour, and the app
     says nothing about it.
2. **Build** (request `build`): `Document::open(prepared)`, then `draw(items, fonts, meta)`:
   - field values at the bounds of their widgets;
   - placed items at their place;
   - signatures as `Drawn::Image`, check boxes as `Drawn::Check`, radio buttons as
     `Drawn::Radio`, and text as `Drawn::Text` laid out with `layout::lay_out`.

   A value that does not fit is refused (`UnusableValue`), nothing is written, and the
   page shows which item it is. With a seal, the same request goes on with
   `with_space(size, now)` on the drawn file. It then calls `find_space()` on a fresh open of
   that file and compares the two spaces, as `finished.rs` does.
3. **Seal** (§6.3), in the app.
4. **Check.** `find_space` only finds a space that is still empty (all zeros), so a
   sealed file can't go through it. The server checks the unsealed file, as `build` does
   here. After the seal, the app checks by bytes, without parsing: the sealed file is the
   built file except inside `space.contents`. Then a `verify` request gets a copy of the
   sealed file whose `/Contents` digits the app has set back to `0`. A fresh worker opens it,
   finds the space and compares it with the one sealed. That copy equals the file `build`
   already checked, so this second check finds nothing the byte check misses. It is kept
   as defence in depth. A copy that fails either check is not written.

### 4.2 Why fields are removed and drawn, not filled

`signxline-pdf` reads fields, but it has no function that writes a value into a
field together with an appearance for it. `flatten` bakes in the appearance a field
already has. So the old appearance of a field whose value the person changed
would stay under the new value, or the field would be refused because it has no
appearance (`FieldWithoutAppearance`). Removing the fields first and drawing every
value avoids both. It uses only functions that exist, and the result looks the same
in every viewer. Writing values into fields belongs to track P, and a later plan can
add it there. The price is that the copy can't be filled in again (§1.2, question 3).

A field's own font, size and alignment are not read. Values are drawn in the bundled
fonts at the size that fits (§4.3). A check box or radio button is drawn with the
server's mark, not with the file's own look.

### 4.3 Values and layout

- The worker gets the items as page, rectangle in PDF points, kind and value. It
  lays out the text with the server's layout functions and the bundled fonts
  (`Fonts::load(None)`).
- A text field's area is its bounds. One-line fields are one line, and a multi-line
  field wraps. The font size is 10 pt, or smaller down to 6 pt if the text
  doesn't fit otherwise. A field's maximum length is enforced while typing.
- The bundled fonts cover Latin, Greek, Cyrillic and Hebrew (`signxline-fonts`).
  At open, the `prepare` request lays out every value already in the file. A value that
  fails is reported by field, without its text (step 2 of §3).
- `Meta`: `stamp: false`, no audit hash. The crate writes `envelope_id` into the
  metadata (`signxline:envelopeId`), so the app passes `offline-` and 32 random hex
  digits, new for each saved copy. The server's IDs are UUIDs, so the two can't be confused.
  The crate is not changed for this.

## 5. The workers

The roadmap requires that "rendering untrusted PDFs is sandboxed (time and memory
limits, separate worker)" (§4.4). The server starts a fresh child process for every
request (`apps/signxline/src/render/child.rs`). The app does the same:

- **One process per request.** A worker is the app's own executable, started with
  `--pdf-worker`. It reads one request, answers it and ends. `main` handles that flag
  before anything else: no Tauri builder, no plugin, no window, no settings, no log
  file. The first instance ignores every argument that a second start forwards
  (§7.3), except a single path to a file.
- **Frames.** Each frame is a length followed by JSON, and the bytes of a file or an image
  follow as one length-prefixed block. Frames are limited to 256 MiB, the server's `CAP`.
  The first frame carries a protocol version, and a worker that doesn't know it ends
  at once. After an update in place, a new worker can be a newer binary than the app.
- **Inputs.** A worker gets bytes only, never a path or a file name. It opens no file
  and makes no network request. On Linux and macOS it starts with an empty environment;
  on Windows it keeps `SystemRoot` and nothing else, which the system needs to start a
  process. It runs in the system's temporary folder. Its standard error goes to nothing.
- **Panic.** As the crate asks (`signxline-pdf/src/lib.rs`), the worker installs a
  panic hook that prints nothing, as `child.rs` does. A panic ends it with an exit code.
- **Limits on Linux** (as `child.rs`, with `rustix` and `nix`, which close descriptors and set the
  signal mask without `unsafe` code in the app):
  - `RLIMIT_AS` of 2 GiB, `RLIMIT_CPU` of 60 s, and `RLIMIT_FSIZE`, `RLIMIT_NPROC` and
    `RLIMIT_CORE` of 0, `RLIMIT_NOFILE` of 3;
  - `no_new_privs`, and the parent-death signal followed by `child.rs`'s check that the parent is
    still the one that started it, which closes the race where the parent died first;
  - no inherited descriptors beyond its three pipes.
- **Limits on macOS:** `RLIMIT_CPU`, `RLIMIT_FSIZE`, `RLIMIT_NPROC`, `RLIMIT_CORE` and
  `RLIMIT_NOFILE` as on Linux. There is no memory limit: macOS doesn't keep `RLIMIT_AS`, and
  `RLIMIT_DATA` doesn't hold either. The spec claims none.
- **Limits on Windows:** none from the system. A job object would need `unsafe` code,
  which the app forbids (`#![forbid(unsafe_code)]`), or a new crate, and this plan adds neither.
  The deadline below is the guard there. Question 6 asks whether that is enough.
- **Deadline.** The app gives each request a deadline: 60 s to prepare, 20 s per page
  image, 120 s to build or verify. A worker that misses it is killed. Creating the worker's
  process has 60 s of its own before that, in which it gets nothing of the document, so a
  page image can take up to 80 s once it has its turn. Both limits only end
  what hangs, and no test depends on how fast anything is (CONTRIBUTING,
  "Tests that depend on speed").
- **Crash.** If a worker ends without an answer, the request fails with "the file can't
  be used". The document stays open if it was open already, and the next request starts a
  new worker.
- One worker at a time. Requests wait for each other, so a page image never runs beside a save.

| Request | Gets | Answers |
|---|---|---|
| `prepare` | original | pages (size, rotation), fields, values that can't be drawn, the prepared file; or the reason for a refusal |
| `render` | prepared file, page, width | PNG of the page, at most 8192 px on its longest side (the crate's limit) |
| `build` | prepared file, items, signature PNGs, space size or none | the copy, and its space if one was asked for |
| `verify` | sealed copy with its `/Contents` digits set back to `0`, expected space | yes or no |

Signature PNGs are decoded with `signature_pixels` in the worker, never in the app.

## 6. The personal seal key

### 6.1 What it is

A personal seal key is an ECDSA P-256 or P-384 key with a certificate. A copy sealed
with it shows in a viewer that it hasn't changed since, and which certificate sealed it.
Whether a viewer trusts that certificate depends on who issued it:

- **Made in the app.** The app makes a P-256 key and a self-signed certificate for a
  name and an optional email address that the person types. It is valid for 3 years,
  with key usage `digitalSignature` and `nonRepudiation`. The address is in the subject and in
  the subject alternative name. A viewer shows the
  seal as made by an unknown signer. The app says so where the key is made: such a seal
  shows that the copy is unchanged, not who made it.
- **Imported.** A PKCS#12 file (`.p12`, `.pfx`) with its password, or a PEM
  certificate chain with a PKCS#8 or SEC1 key (`EC PRIVATE KEY`). The loading and checks are those of
  `SealIdentity::from_pkcs12` and `from_pem`: exactly one key, the key matches the
  certificate, and the key usage fits. The app then calls `check_validity(now)`, at import and before each
  seal, because the loaders don't check dates. An RSA key is refused with a
  message that says only ECDSA keys work.

One key at a time. It can be replaced, exported as PKCS#12, and deleted.

### 6.2 How it is kept

- The key is kept as one PKCS#12 file, `seal-key.p12`, in the app's data folder. It is protected by a
  passphrase that the person chooses, of at least 10 characters.
- The encryption is PBES2 (PBKDF2 with HMAC-SHA256, AES-256-CBC), with an HMAC-SHA256 MAC. The file
  is written by `p12-keystore` 0.4 (`writer`, `PbeWithHmacSha256AndAes256`), with both iteration
  counts set to 600,000 instead of its default of 10,000.
- The passphrase is asked for at each seal and is never stored.
- `p12-keystore` holds the decrypted key in a plain `Vec<u8>`, which isn't wiped, and so does
  `SealIdentity::from_pem` for the key of a PEM file while it reads that. The app keeps its own copies
  (the passphrase, the PKCS#8 bytes) in `Zeroizing` buffers. It drops the keystore once the key is
  read, the identity once the `Sealer` is made, and that as soon as the seal is made, before the
  copy is checked. The seal crate's `PrivateKey` is wiped when dropped. The spec claims no
  more than this.
- The file is written to a temporary file and renamed, with mode `0600` on Linux and macOS.
- `p12-keystore` encrypts the certificates in the file too. So the app writes the key's
  certificate chain beside it, as `seal-key.pem` (public, not secret), and `seal_key()` reads the
  subject, issuer and expiry from there. Both files are replaced and deleted together, and
  a replacement that fails leaves the old key. At
  each seal the app compares `seal-key.pem` byte for byte with the chain of the identity it
  decrypted (`chain()`). If they differ or the file is missing, it writes `seal-key.pem` again
  from the identity, so settings show the key that really seals. The settings file holds neither.
- The app seals only with a certificate that the person was shown. So if `seal-key.pem` had to be
  written again, or another instance has replaced the key since `seal_key()` last answered,
  nothing is saved, and the error is `OtherCertificate`. The page then reads the key again and
  asks again. The page asks for the key at its start, before anything can be saved; if nobody had
  asked, only the file would be compared. (Changed after the review of the pull request. Before, it sealed at once.)
- A copy is never saved over one of the two files, nor at the place of one that is missing,
  because there may be no other copy of the key.

**Why not the system's keychain.** The keychain would mean a new crate with a
different backend on each platform. On Linux it also needs a running secret service, which
many desktops don't have. A passphrase file works the same everywhere, can be
backed up, and the export is the same file. A keychain can come later, as an option.

### 6.3 Sealing

The app loads the identity, checks its validity, makes a `Sealer` without a timestamp
(§6.4) and calls `seal(&mut bytes, &space)`. That is B-B with an invisible signature
field, like the server's seal (Plan 1.6). `seal` is async, so the app runs it on its Tauri
runtime. It works on bytes and parses no PDF: it checks the space by bytes (`check`)
and signs the hash. There is no timestamp. `/M` is the computer's clock, and the app says
so. `TooSmall` says how many bytes the seal needs. Then the app asks for a new `build` with
twice the space, or with what is needed if that is more, up to the crate's maximum.
Then the result is checked as step 4 of §4.1 says.

The seal is invisible, as the server's is. The visible mark on the page is the signature
image the person placed.

### 6.4 The seal crate without its server parts

`signxline-seal` depends on `signxline-store` (sqlx), `signxline-oauth`, `reqwest` and
`metrics`, because the server's key store and authorities (`keys.rs`, `authority.rs`) and the
timestamp (`tsa.rs`) live there too. The app needs the CMS, the loading of an identity and
the `Sealer`. The plan adds a cargo feature `server`, on by default, and keeps it additive.
The server's code and its calls don't change.

- **Always built:** `cms.rs`; `operator.rs`; `SealIdentity` with `from_pem`, `from_pkcs12`,
  `check_validity`, `chain` (moved out of `keys.rs` into a module of its own); `shown` (used by
  `operator.rs`); the list of signature algorithms that `operator.rs` takes from `tsa.rs`
  (moved, and `tsa.rs` uses it from there); `Sealer` with a new constructor
  `Sealer::without_timestamp(key, chain)` and `SealIdentity::sealer_without_timestamp()`;
  `seal`; `Space`.
- **Only with `server`:** `keys.rs` (`Keys`, `trial`), `authority.rs`, `tsa.rs` (`Tsa`),
  `Sealer::new(key, chain, tsa)` and `SealIdentity::sealer(tsa)` unchanged, `SealError::Timestamp`,
  the `tsa` field of `Sealer`, and the dependencies on store, oauth, reqwest, url and metrics.
- `SealError` becomes `#[non_exhaustive]`, because its variant `Timestamp` exists only with
  `server`. The only matches outside the crate already have a fallback
  (`signxline-api/src/complete.rs`, `tests/complete.rs`). So turning `server` on only adds
  items, and a dependency tree that turns it on still compiles the app's calls.
- The root `make test` builds the crate with its default features as before. The plan adds a build
  and test of the crate with `--no-default-features` to the root checks (question 1).

This is a change in a crate of track P, so it is question 1 for the maintainer (§10). If the
answer is no, the app depends on the whole crate instead. That also works offline, with
`tsa: None`, but it builds the store and its database drivers into the app.

Making a self-signed certificate is new code in the app (the `x509-cert` builder with `p256`,
which the root workspace already uses). The authority code in `signxline-seal` takes server
IDs, and it is not public.

## 7. Commands and the page

### 7.1 New commands

Each is listed in `build.rs`, in `generate_handler!` and in the capability file;
`tests/security.rs` checks that these three agree. Each also gets a wrapper in `api.ts`.

| Command | Does |
|---|---|
| `open_document()` | Shows the system's open dialog (Rust side) and opens the file chosen |
| `open_dropped(token)` | Opens a file dropped on the window; the page never sees its path (§7.3) |
| `document()` | What the page shows: name without folder, pages, fields, unsaved or not |
| `page_image(document, page, width)` | PNG of a page of the prepared file, as `ipc::Response` bytes. `document` is the ID that `document()` gives: a request for another document answers `NoDocument` |
| `set_values(document, values)` | The current field values and placed items; marks the document unsaved, also when it refuses them or when others come during an update, which aren't kept |
| `set_signature(which, png)` | The signature or initials PNG for this run (decoded by the worker at build). One that is refused, or another one that comes during an update, also drops the one before, so that nothing is signed with an image the person replaced |
| `close_document(force)` | Closes; refused while unsaved unless `force` |
| `save_copy(document, seal, passphrase?)` | Builds the copy (§4), shows the save dialog, checks the target (§3), writes it. `document` is the ID that `document()` gives. The document then counts as saved, unless the person went on working since the build began. While the page has values that `set_values` refused, nothing is saved |
| `seal_key()` | Whether a key exists, its subject, issuer and expiry |
| `make_seal_key(name, email?, passphrase)` | §6.1 |
| `import_seal_key(file_password, passphrase)` | Shows the open dialog; §6.1 |
| `export_seal_key()` / `delete_seal_key()` | Save dialog / deletes after the page asked the person |
| `watch(channel)` | The page passes a channel once. The app sends it a token when a file arrives from outside (§7.3), and a notice when the window is closed over unsaved work or while a copy is being saved. The page can't listen to Tauri events, which 4.1 refuses |

File dialogs come from `tauri-plugin-dialog`, called from Rust only. The capability file
grants none of the plugin's permissions, so the page can't open dialogs or read paths
itself (4.1 §4.3).

### 7.2 The page

- Page images are PNGs fetched with `page_image`. The page decodes each one with
  `createImageBitmap` and draws it on a canvas. The content policy doesn't change: no
  `blob:` or `data:` image source is needed. Only the pages in view and the next ones are
  fetched, at the width of the view times the device's pixel ratio.
- Inputs lie over the canvas at the widgets' bounds, converted from PDF points to
  pixels. The page keeps the values and sends them with `set_values` after each change.
- Signature and initials come from a drawing pad and a typed name, as in the signing page
  (Plan 1.5). The typed name uses the three script fonts of `apps/signing-ui` (question 2).
  The pad's PNG has transparency, which `signature_pixels` reads.
- Roadmap §3.5 says that the desktop app shares the signing UI's components, and 4.1 §2 expects
  that when both use Vue. This plan copies the components it needs (the signature editor, the
  field controls) into `apps/desktop/src` and adapts them to commands in place of HTTP.
  A shared package needs a build change in both apps, so question 5 asks the maintainer
  whether it should come now.

### 7.3 Opening from outside

- **File type.** The packages register the app for `application/pdf` (`.pdf`) as an
  alternative handler, not the default (Tauri's `fileAssociations`, role `Viewer`). On Windows,
  Tauri's installer writes the app's file type into the default value of
  `Software\Classes\.pdf`, which counts where the user has made no choice of their own. The
  app's installer hook gives the earlier value back.
- **Second start.** `tauri-plugin-single-instance` on Linux and Windows: a second start hands its
  arguments to the first window and ends. The first window takes only a single path to a file
  from them, and comes to the front. On macOS the system does that itself for the Finder, the
  Dock and `open`, and files arrive as `RunEvent::Opened`. The plugin isn't used there: its
  socket has a fixed place in `/tmp`, which another user of the computer could take first.
- **Drop.** Tauri's drag-and-drop event carries the path to Rust. The app keeps the
  path and gives the page an opaque token over the `watch` channel, which `open_dropped` takes.
  A file from the file manager or a second start gets a token the same way.
- If a document is open and unsaved when another arrives, the page asks first. If an update
  is being installed, the file is opened once that has failed. If the update succeeds, the
  app starts again and the file has to be opened again.

## 8. The four points of 4.1

1. **Opening from the file manager:** §7.3.
2. **Second start:** goes to the first window (§7.3). Two exceptions: on macOS, starting the
   program inside the bundle or `open -n` gives a second app, and so does every start on Linux
   where there is no session bus. Each app has its own document. They share the
   settings and the seal key, and each of those files is only ever replaced as a whole.
3. **`may_close()`:** returns `false` while the open document is unsaved or a
   copy is being saved. An update then waits, as 4.1 §5.2 describes for `false`.
   Closing the window over unsaved work asks first.
4. **No document content in errors.** The page stops sending an error's message text.
   From this plan on, `api.ts` sends only the error's kind and where it happened. The kind
   is the constructor name. The place is a file of the bundle with its line and column, or,
   where the error has none, a fixed name of where it was caught, such as the command. A
   breach of the content policy is sent as its directive only. The command `page_error`
   and its tests stay as they are. Its limits on length and number still hold, so no existing
   assertion changes. The page's own tests check that no message text is sent. The log and every
   message the app shows name no file and no document content.

## 9. Testing

- **Rust, the app** (mock runtime, as in 4.1):
  - every new command;
  - unsaved state and `may_close`, and a refused close;
  - the capability check covering the new commands;
  - the target check of §3 step 6;
  - the key file: made, imported, refused for a wrong passphrase, refused for RSA, refused
    when expired, kept for P-384, and exported and read back;
  - a self-signed key made in the app loads through `from_pkcs12`.
- **Rust, the workers:** tests start the worker as a process. They are unit tests of the
  library (`#[cfg(test)]` in `src/`), which start the test binary itself as the worker, so
  that the three-platform job of `desktop.yml` reaches them. That job runs `cargo test --lib`;
  `make desktop-test` and `tests/` run on Linux only. How:
  - The worker is one library function, `worker::serve`. Both `main` (for `--pdf-worker`) and a
    hidden `#[test]` entry call it, so the code under test is the code that ships.
  - A test starts `current_exe()` with that entry's exact name and a marker argument. The marker
    is an argument, not a variable, because the worker's environment is empty. Without the
    marker the entry does nothing.
  - libtest writes a line to standard output before the entry runs. So the worker first writes a
    fixed start marker, and the parent skips everything before it. The entry ends the process
    with `std::process::exit` right after the answer, so no result line follows.
  - One real-process test in `tests/` also starts the built app with `--pdf-worker`, on Linux.
  - `prepare`, `render`, `build` and `verify` on the test PDFs that `signxline-pdf`'s tests
    already use, and on a signed and a password-protected one (refused at `prepare`);
  - a worker that is killed in the middle of a request, followed by a request that works;
  - a frame with a wrong protocol version;
  - no test measures time.
- **The copy:**
  - for a form with each field kind and with widgets that share a name, the copy opens
    with no form fields;
  - the values can be found with `Document::text`;
  - hidden fields' values are absent;
  - the signature PNG made by a drawing (built in the test, since happy-dom has no canvas)
    is drawn;
  - a sealed copy passes both checks of §4.1 step 4, and its CMS verifies with the certificate's key;
  - a sealed copy changed by one byte outside `/Contents` fails the byte check.
- **pyHanko:** `make test-validators` builds only the server, and running a copy made by the
  desktop crate there would need changes in CI. So the plan puts a sealed copy made with a key made
  in the app through pyHanko by hand, with the image `make test-validators` already uses. The pull
  request records the command and the result. The plan names that image by its digest: if it is
  not on the machine yet, pulling it is asked for first. Whether CI should do it is question 7.
- **The page** (Vitest, happy-dom, commands mocked):
  - inputs per field kind;
  - placing, moving and deleting items;
  - the unsaved prompt;
  - that an error report carries no message text.
- **macOS and Windows:** the worker's unit tests, its limits included, run there through the
  `--lib` run of `desktop.yml`'s platform job. No change to the jobs of `desktop.yml` is needed.
- **Start tests of the built app:** one starts it as before, on Linux without a session bus. A
  second one opens a sample PDF given on the command line, and on Linux and Windows also one
  given to a second start, and waits for its first page.
- **`signxline-seal`:** its tests run with the default features as before, plus a build and the
  tests that apply with `--no-default-features`.
- `make desktop-lint`, `desktop-test` and `desktop-deny` run the app's tests.

## 10. Questions for the maintainer

The plan assumes the first answer in each.

1. **May `signxline-seal` get the additive default feature `server`** (§6.4), so that the app can
   use the CMS signer without the store? *Assumed: yes.* If no: the app depends on the
   whole crate.
2. **May the app ship OFL fonts?** The Liberation fonts of `signxline-fonts`, which draw the values, are
   OFL-1.1. So are the three script fonts of the signing page. The OFL approval of 2026-12-23
   names Plans 1.5 and 1.6. *Assumed: yes, for this plan too.* `cargo-about` reports
   `signxline-fonts` as Apache-2.0, so the plan adds the OFL text and the fonts' notice to the app's
   licence texts (`licences()`) itself. If no: the app can't draw text and has no plan.
3. **Is a copy that can't be filled again acceptable** (§4.2), until track P can
   write field values? *Assumed: yes.* The brief's "done when" asks for a flattened copy.
4. **Is a self-signed key made in the app wanted**, next to import (§6.1)? *Assumed:
   yes*, with the warning about unknown signers.
5. **Should the signing page's components become a package shared by both apps now** (§7.2)?
   *Assumed: no, they are copied and adapted.*
6. **Is a deadline without a memory limit enough for the worker on Windows** (§5)? *Assumed:
   yes for now.* A job object would need a new crate, or `unsafe` code in a small crate of its own.
7. **Should CI validate a desktop copy with pyHanko** (§9)? *Assumed: not in this plan.* It needs
   a change to the workflows.
8. **New crates:** `tauri-plugin-dialog` and `tauri-plugin-single-instance` (Apache-2.0 OR MIT,
   Tauri's own), `rustix`, `nix`, `winapi-util`, `png`, `rand` and `same-file` in the app, `tempfile` for the app
   itself and not only its tests, `lopdf` for its tests only, and the engine crates by path. `p12-keystore`,
   `x509-cert`, `p256`, `p384`, `zeroize`, `rustix` and `nix` are already in the root lock. *Assumed: yes*, if
   `make desktop-deny` passes with `deny.toml` unchanged.

## 11. Decisions

Nothing here concerns DocuSign's behaviour, so there is no entry in
`decisions.md`, and D-0420 to D-0429 stay free. No DocuSign account, web app,
signing page or email was observed.

## 12. Sources

- The roadmap, the breakdown, the Plan 4.1 and Plan 1.6 designs and the brief, as named above.
- The code of `signxline-pdf` (`document.rs`, `form.rs`, `overlay.rs`, `space.rs`,
  `flatten.rs`), `signxline-seal` (`cms.rs`, `operator.rs`, `keys.rs`, `lib.rs`, `tsa.rs`),
  `apps/signxline/src/render` (`child.rs`, `finished.rs`), `crates/signxline-api/src/complete.rs`
  and `apps/desktop`, at upstream `db89909`.
- `p12-keystore` 0.4.3 source (`keystore.rs`, `keychain.rs`), for writing PKCS#12.
- Tauri 2 documentation for file associations, the dialog and single-instance plugins and
  drag-and-drop (to be read again when the plan is written).
