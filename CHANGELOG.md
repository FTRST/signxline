# Changelog

All notable changes to the signxline server are recorded here. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions
follow [Semantic Versioning](https://semver.org/). Before `1.0` a minor version
may change things that others rely on; this file then says so.

The desktop app has versions and releases of its own.

## [Unreleased]

### Upgrade

Stop **all** servers and workers before `signxline migrate`. An older one doesn't know
that a key is for an account's members only, or that a brand is for some groups only.
An older one also can't show a signer an HTML document with pictures, merged cells,
lists, radio groups or notes, and would answer with an error.
An older one would send a text to a number that was given for WhatsApp.
An older one would take passwords from people who have to use their account's login provider.

### Added

- In the console, admins can manage brands and senders can choose a draft’s brand.
- A bulk list can name a signing group in place of a person.
- Each copy of a bulk list can ask for a phone check with its own number.
- The console shows what to enter in the desktop app: the server’s address and the
  account’s integration key. Without a key, admins can make one there.
- Admins can make, list and delete integration keys of their account in the console.
  These keys work only for the account’s members and only in that account. Keys made on
  the command line work as before.
- A brand can be given to user groups, in the API and the console. Then only their members
  can choose it. Brands without a group stay open to everybody.
- `limits.login_page_per_minute` (default 60) limits how often one client address opens
  the sign-in pages (`GET /oauth/auth` and `GET /console/login`). Each opening stores a
  row before anyone has signed in.
- `console.access_retention_days` (default 365) sets how long the console's record of who
  did what is kept. **Until now it was kept for ever; the hourly cleanup now deletes rows
  older than this.** Set a higher value (up to 3650) before upgrading to keep more.
- The API's envelope list can be limited to one sender (`user_id`, `user_filter=sender`,
  or `email` with `user_name`) and sorted (`order_by`, `order`). Orders it can't do are
  refused; before, all of these were ignored.
- The API and webhooks give the reason of a recipient who declined (`declinedReason`).
- HTML sources (`documents[].htmlDefinition`) can hold pictures as `data:` PNG,
  JPEG or GIF, merged table cells, and drop-down lists, radio groups and notes.
  Signers see them in the text view too.
- If a text turns out not to have arrived, the sender gets a mail and the history says so.
  Twilio and your own adapter can report it.
- The console has a page for the operator of the server: all accounts with their use, limits
  and suspension. `signxline operator add` says who may open it. A change of limits is now in
  the account's audit log, also when it is made on the command line.
- Invitations and notices can go by WhatsApp, alone or beside email, with templates that
  the operator gets approved first ([docs/whatsapp.md](docs/whatsapp.md)).
- An account can have its own login provider for its email domains, optionally as the only
  way in: `signxline account login-provider set`.

### Fixed

- A small PDF that draws the same content an enormous number of times is refused
  within seconds. It kept a worker busy until its time limit.
- In the text view of a document from HTML, a table's header cells name their
  row or their column as the finished PDF's tags do. A header spanning down
  beside values, or one after the first column, was read with the other one.

## [0.2.0-rc.1]

The third preview. **Senders have a web page of their own now**, and the API has
templates, workflows, brands, signing groups, users with roles, text messages and
your own sign-in. It is for trying out, not for production.

### Upgrade

From 0.1.0-rc.2, all of this is one upgrade:

1. Stop **all** servers and workers. An older one that goes on running doesn't know
   the new rules. It could send a template as if it were a draft, or send past
   a pause.
2. Make a backup of the database, the documents and the master key. Older versions
   don't start on the new database, so this backup is the only way back.
3. Run the new version's `signxline migrate` once. Nobody can write to the database
   meanwhile, and it reads all envelopes.
4. Start only the new version.

What is different afterwards:

- Envelopes that were sent go on as before, without a deadline. New ones expire after
  120 days, see below.
- Admins get the profile DS Admin and senders DS Sender, with the rights they had.
  Repeating a seed no longer resets an existing member's profile.
- An envelope or template with a `brandId` that the account doesn't have is
  refused. Until now the field was ignored.
- The operator can't set a password of less than six characters any more. Existing
  passwords stay valid, and a seed file that holds one can run again.
- If you set limits for accounts, what was sent this month counts already.
  Recipients who were removed since can't be counted.

### Added

- **Sending console.** Open `/console/` on the OAuth host. Sign in with
  your password and, when enabled, your second factor. Upload documents,
  prepare a draft, place fields, send, track progress and download files.
  Drafts follow account defaults. If a required account field is empty,
  review names it so an application or administrator can fill it in.
  Restore deleted drafts before the worker purges them after
  `api.draft_retention_days` (30 days by default).
- **Hosting.** For those who run signxline for others, see [the guide](https://github.com/occupysaas/signxline/blob/main/docs/hosting.md):
  people can sign up by themselves, accounts can have limits for envelopes,
  recipients, users, storage and API calls, and an account can be suspended. All of
  this is off until the operator sets it.
- Metrics for each account at `/metrics/accounts`, and `signxline account usage`.
- The master key can stay wrapped by Vault, OpenBao or AWS KMS, see [the guide](https://github.com/occupysaas/signxline/blob/main/docs/kms.md).
- `abuse_url` puts a link "Report abuse" into mails to recipients and the help of the signing page.
- **Texts and phone checks.** Send invitations by text or by email and text with an optional SMS
  provider. Check a phone by text or call. The console shows delivery and
  checks, and senders set them there in a draft. Recipient answers and Connect include authentication results,
  including access codes. Certificates record the signing session’s proof.
- Send envelope notices by text alone or alongside email. The sender gets
  mail if a text is refused or the provider is no longer configured.
- Eight [starter agreements](https://github.com/occupysaas/signxline/blob/main/templates/README.md) with sample values to try
  on Letter or A4 paper. No lawyer has reviewed these texts yet.
- **Brands.** Give mails and the signing page your name, logo and colours.
  Add links and landing pages to the signing page. Choose a brand for one
  envelope, a template or the whole account.
- **Signing groups.** Send to a team, and any one member signs. Each member gets
  a link of their own, and one at a time can have the documents open. The
  certificate names the member who signed.
- The PHP and Ruby SDKs are tested against signxline, and so are DocuSign's
  template examples in Node, Python, Java and C#.
- **Sign in with your own login provider.** People can use your organisation's OpenID
  Connect provider beside signxline's passwords, or instead of them with
  `password_login: false`. The operator allows existing users once with
  `user identity allow`. See [the guide](https://github.com/occupysaas/signxline/blob/main/docs/sign-in.md).
- **Users and permissions.** Manage users, groups, permission profiles and shared access through the
  API. Invite members by email or print a replacement link with
  `user activate`. See [account access](https://github.com/occupysaas/signxline/blob/main/README.md#account-access).
- **Templates over the API.** These work as in DocuSign's API, unless
  [the matrix](https://github.com/occupysaas/signxline/blob/main/docs/compat/matrix.md) or the
  [decisions](https://github.com/occupysaas/signxline/blob/main/docs/compat/decisions.md) (D-0210 to D-0219) say otherwise:
  - Create, list, read and change a template, with its documents, recipients
    (each a role with a `roleName`), tabs, custom fields and page images.
  - Delete a template by moving it to the recycle bin with `PUT
    /folders/recyclebin`, and bring it back the same way.
  - Make an envelope from a template with `templateId` and `templateRoles`, or
    from several with `compositeTemplates`, in JSON or multipart. A role left
    without a name and an address is left out unless the template requires it.
  - A new error code, `TEMPLATE_DOES_NOT_EXIST` (404), and
    `INVALID_USERNAME_FOR_RECIPIENT` for a role sent with an email but no
    name, with a name other than the template's, or required and left empty.
  - Sharing templates, and the template settings for locks, notification and
    workflow, aren't offered yet.
- **Sending views.** Applications can open sender, edit, correct and account
  console views. A console link grants the sender's account rights even when
  it opens one envelope. Only envelope views allow framing. Set
  `console.frame_ancestors` to trusted HTTPS origins to enable it. A browser that
  keeps no cookies for a site in a frame, as some versions of Safari, shows how to
  open the view in a tab of its own instead.
- **Limits of the console.** Files that were uploaded and not used take at most four
  times `api.envelope_max_bytes` for each login or view, until they expire. The lists
  of an envelope have at most 10,000 options together. An account's reviews before
  sending run one after the other.
- **Integration keys.** Use `signxline integration-key disable --key ID` to
  stop access through a key and `signxline integration-key enable --key ID`
  to allow it again.
- **Account settings over the API,** for the account's admins. Without a change
  everything stays as it was. Settings that would have no effect are refused by name, so
  a client that sends a full settings object from DocuSign gets an error
  ([decisions](https://github.com/occupysaas/signxline/blob/main/docs/compat/decisions.md) D-0350 to D-0356):
  - The date format of signing dates, the default expiry and reminders of envelopes,
    the envelope ID stamp, and a format for access codes.
  - Switches for bulk sending, embedded signing and six types of fields. What is
    out already keeps working.
  - Rules for new passwords.
  - Custom fields of the account, which every new envelope gets. A required one stops
    sends that leave it empty, also those of programs that don't know it.
  - A record of each change in the database, in the table `account_change`.

  If a seed file has a `date_format`, each run of `signxline seed` puts that value back
  over the admin's.
- **Responsive signing.** These work as in DocuSign's API, unless
  [the matrix](https://github.com/occupysaas/signxline/blob/main/docs/compat/matrix.md) or the
  [decisions](https://github.com/occupysaas/signxline/blob/main/docs/compat/decisions.md) (D-0240 to D-0249) say otherwise:
  - Send a document as HTML with `documents[].htmlDefinition`, on envelope
    create and on a draft's `PUT …/documents`. It is laid out as a US Letter
    PDF at once; fields come from `data-ds-type` tags and from markers that a
    request tab names.
  - Signers read such a document as text that fits the screen (with
    `maxScreenWidth`, only up to that width), and can switch to the pages
    unless the sender turned the switch off. Envelopes made from a template keep this.
  - Read the HTML and settings back, and preview them, with the four
    `htmlDefinitions` and `responsive_html_preview` operations of envelopes.
  - Images, merged cells, hidden text and the field kinds `list`,
    `radioGroup` and `note` are refused by name in HTML sources for now.
- **Workflows over the API.** These work as in DocuSign's API, unless
  [the matrix](https://github.com/occupysaas/signxline/blob/main/docs/compat/matrix.md) or the
  [decisions](https://github.com/occupysaas/signxline/blob/main/docs/compat/decisions.md) (D-0250 to D-0259) say otherwise:
  - Pause before an order of signers, and go on when you say so.
  - Send at a planned time, or let an order wait for a time after the one
    before it. The workers look for what is due, so nothing goes out early and
    a send can be a little late.
  - Reminders, a warning before the deadline, and a deadline after which an
    envelope is voided.
  - One signer per envelope whose choice of person depends on a checkbox, an
    option or a list that an earlier signer filled in.
  - Signing in person: a host opens the envelope and hands the device to the
    guest.
  - Documents that only some recipients see. Whoever can't see all of them gets
    each of their documents by itself, without the combined file and the
    certificate.
  - Bulk sending: one draft to up to 1,000 sets of recipients, with 2,000 copies
    waiting per account at most. Drafts with an access code, embedded or
    in-person signers, a conditional signer or a planned time can't be sent in
    bulk yet.
- **A template format of our own,** `.sxl.json`: contracts as text with blanks, lists,
  tables and places to sign. A library turns a template into a PDF (tagged,
  PDF/A-2b) with a field in each place, ready to send as an ordinary envelope. The
  [guide](https://github.com/occupysaas/signxline/blob/main/docs/template-format/README.md) has an example to try. There is no page or
  API for it yet.
- **Upgrades without stopping the service.** Each new migration says which older
  servers still work after it. These may restart on the newer schema now. A server
  that is too old doesn't start, and `/readyz` answers `503` while it runs. Its
  answer has a new field, `schema`. The [README](https://github.com/occupysaas/signxline/blob/main/README.md#operations-notes) says how
  to upgrade.

### Changed

- A running server or worker that is too old for a migrated database gets no
  more jobs and shuts down with an error. Stop all of them before such a migration
  as before: until they have ended, they go on by the old rules.
- The worker converts and prepares Office and other documents of a draft soon after
  they arrive, also for drafts made over the API. Before, only the send did. The
  worker therefore needs to reach the converter. While it can't, it tries again. A
  document that can't be converted doesn't stop the draft from being changed, and a
  send tries once more by itself.
- Newly sent envelopes expire after 120 days by default. Set
  `api.default_expiry_days` to 1–3650 days to change the default or 0 to
  turn it off. Envelopes sent before the upgrade keep no deadline.
- A send checks up to four documents of its envelope at the same time, as far as
  `render.send_workers` allows, and no longer keeps the uploads in memory while it
  waits.
- The signing page asks for a field with its `tooltip`, if it has one, and no longer
  with the `tabLabel`, which is often a name for programs.
- If a signer's name or address doesn't fit its field, the refusal of the send names
  the field.
- Certificates of completion now list disclosure details in plain text,
  say which IP address opened and which signed, mark continued lines and
  leave space above signatures. They use US Letter when every document
  page is Letter and A4 otherwise.
- The release workflow moves floating image tags only after the GitHub release exists.
- Render worker abort logs distinguish reported allocation failures and stack
  overflows. If the runtime gives no recognized diagnostic, the cause is unknown.
- A webhook that asks for signatures is no longer sent unsigned if the account has
  no key. The attempt fails and is tried again for about a day, so a key that is
  added in time still gets the message delivered. A receiver that is set to a
  single attempt doesn't get it.
- A PDF whose forms rely on the colour space of what draws them is judged by that
  space. Before, it was refused if it was right in RGB, and accepted if it was wrong
  and viewers showed it differently.

### Fixed

- A template role's value for a list now selects that option of the template. It was
  ignored before.
- In an envelope from composite templates, signers get their recipient IDs before
  carbon copies. Applications that ask for the view of recipient 1 rely on it.
- Applications that sign people in with DocuSign's SDKs couldn't get a token, because
  signxline wanted the `redirect_uri` again when the code is exchanged. It is optional
  now, as DocuSign documents it (D-0317).
- The two downloads that signers are offered no longer have the same file name. A
  signer's own copy is saved as `my-copy.pdf`, and all documents with the certificate
  as `combined-with-certificate.pdf`. The API's file names stay as they were.
- On a touch screen, the first tap on a signature could do nothing, because the page
  moved the field into the middle before the tap had ended.
- A converted document counts with the size of its PDF against
  `api.envelope_max_bytes` when another document is added later.
- **Security:** the signing page showed text that a PDF puts very far outside the
  page, and other PDF viewers don't. A sender could have shown signers something
  that isn't visible in the signed file. Such text now stays outside. The fault
  is in version 0.1.0-rc.2, too.
- One account can no longer hold every send slot: its sends, tabs added after a
  send and completion trials use at most half of `render.send_workers`, rounded up.
  With the default of 2 that is one, so one account's sends run one at a time.
- Tabs added after a send answer `503` with `Retry-After: 5` when no render slot
  came free in time, as a send does, instead of `UNABLE_TO_LOAD_DOCUMENT`.
- A change to a list tab's items, also a swap of two items with the same value, now
  drops the value that the PDF's own field gave it, as any other change does.

### Known limits

- The console has no pages yet for templates, users and groups, brands
  ([#131](https://github.com/occupysaas/signxline/issues/131)), account settings or
  bulk sending. These work through the API.
- AWS KMS was tested against a server of our own that speaks its protocol, not
  against AWS.
- Formula fields aren't offered
  ([#127](https://github.com/occupysaas/signxline/issues/127)).
- With SQLite, many requests at the same time can wait long or fail
  ([#118](https://github.com/occupysaas/signxline/issues/118)). Use PostgreSQL
  for more than a few people.
- Sending or finishing very large envelopes can run out of time
  ([#83](https://github.com/occupysaas/signxline/issues/83)).
- PDF readers can call the signer unknown or not trusted, as signxline's own
  authority isn't in their lists. A certificate from an authority that they trust
  can change that.
- The wording of the disclosure and of the certificate hasn't had its review yet, and
  no lawyer has read the starter agreements.
- The signing page hasn't been tried by hand with VoiceOver and TalkBack
  ([#76](https://github.com/occupysaas/signxline/issues/76)).
- The [list of differences](https://github.com/occupysaas/signxline/blob/main/docs/compat/matrix.md)
  says what else differs from DocuSign.

## [0.1.0-rc.2]

The second preview. **Envelopes can now be signed from start to finish**: a
recipient opens the link in an email or in your app and signs in the browser.
Then the documents are sealed and can be downloaded. It is for trying out, not
for production.

### Added

- **Signing.** A signing page for computers and phones. Signers agree to sign
  electronically, fill in their fields and draw, type or upload a signature.
  What they enter is saved, so they can go on later. They can also decline.
  Access codes work.
- **Embedded signing.** Recipient views open the signing page from your own app
  and lead back to it with the result.
- **Email.** Invitations, and links to the finished documents that work for 90
  days, sent over SMTP to the sender and to recipients who sign by email. Your own
  app gives the documents to those who sign in it. The example for Docker writes
  the emails to files until you set up a mail server.
- **Completed envelopes.** Every document is sealed with a digital signature,
  and a certificate of completion records who signed and when. Download one
  document, all of them as one PDF, or a zip archive.
- **Seals.** signxline makes its own certificates, or uses yours. A timestamp
  authority can be added.
- **Fonts.** The image has Noto fonts, so that names in Chinese, Japanese, Korean,
  Arabic, Indic and other scripts can be written into the documents.

### Changed

- **A server needs new settings.** `signing.url` says where recipients sign, and
  outside `dev` mode there must be an `email` section. Without them the server
  doesn't start. If you use your own configuration with the image, also set
  `completion.font_dir` to `/usr/share/fonts/signxline`. The examples show all
  three.
- The database gets three migrations. Make a backup of the database, the
  documents and the master key first. The only way back to rc.1 is that backup.
- **Envelopes sent with rc.1 get no invitation by themselves.** Send it with
  `PUT .../envelopes/{envelopeId}?resend_envelope=true` and the body `{}`.
- Set `seal.public_url` before the first envelope is completed if others should be
  able to fetch signxline's certificate and its list of revoked ones. The address
  is written into the certificate and isn't changed later. The
  [README](https://github.com/occupysaas/signxline/blob/main/README.md#operations-notes)
  says more.

### Known limits

- PDF readers can call the signer unknown or not trusted, as signxline's own
  authority isn't in their lists. A certificate from an authority that they trust
  can change that.
- The wording of the disclosure and of the certificate hasn't had its review yet.
- Sending or finishing very large envelopes can run out of time
  ([#83](https://github.com/occupysaas/signxline/issues/83)).
- The signing page hasn't been tried by hand with VoiceOver and TalkBack
  ([#76](https://github.com/occupysaas/signxline/issues/76)).
- Templates, bulk send, signing groups, SMS and a web interface for senders don't
  exist yet. The
  [list of differences](https://github.com/occupysaas/signxline/blob/main/docs/compat/matrix.md)
  says what else differs from DocuSign.

## [0.1.0-rc.1]

signxline is a server that programs written for the DocuSign eSignature REST
API v2.1 can use with their SDK unchanged. This is a preview for trying out
that API. **Nobody can sign with it yet**, and it is not ready for production.

### What works

- **Sign-in for programs and people.** OAuth 2.0 with the authorization code
  grant (PKCE), refresh and the JWT grant, `/oauth/userinfo`, passwords and
  one-time codes (TOTP).
- **Envelopes.** Create, send, list and void envelopes with their documents,
  recipients, custom fields, folders and audit events. DocuSign's SDKs for Node,
  Python, Java and C# were tried with the main ones: get a token, create a
  draft, send it and read it back.
- **Fields.** 18 types of tab, placed by position or by the text they
  belong to (anchors), and the form fields of a PDF as tabs. Pages, pictures of
  pages and form data can be read.
- **Webhooks (Connect).** For an account or for one envelope, as JSON, signed
  with HMAC, in order, and tried again if the receiver fails.
- **Conversion.** HTML, Word, Excel, PowerPoint, text and pictures become PDFs,
  with a [Gotenberg](https://gotenberg.dev) server beside signxline.
- **Running it.** One program or a container image for Linux on amd64 and arm64,
  with SQLite or PostgreSQL, documents on disk or in S3, and encryption of the
  stored documents. PDFs are read in a process of their own with limits on
  memory and time.

### What doesn't work yet

- **Signing.** There is no signing page and no embedded signing. So an envelope
  that was sent stays open until it is voided.
- **Email.** signxline sends none, also not to the recipients of an envelope.
- **Completed envelopes.** There are no sealed documents, no certificate of
  completion, and no combined or zipped download.
- **Templates, bulk send, signing groups** and further parts of the API. A
  request that needs one is refused with an error that names the field, unless
  the [list of differences](https://github.com/occupysaas/signxline/blob/main/docs/compat/matrix.md)
  says that it is ignored.
- **A web interface.** Accounts, users and integration keys are made with
  commands of the server.
