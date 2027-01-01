# signxline — Plan 4.6 Design: Server Connection

- **Status:** Reviewed; the questions of §11 are open, and work goes on with the assumed answers
- **Date:** 2026-12-31
- **Covers:** Plan 4.6 ([#28](https://github.com/occupysaas/signxline/issues/28))
- **Parents:** [roadmap](2026-11-06-signxline-roadmap-design.md) (§7.4),
  [breakdown](2026-11-06-signxline-breakdown-estimates.md) (§5),
  [Plan 4.1 design](2026-12-03-signxline-plan-4.1-desktop-shell-design.md) (§2, §4.3),
  [Plan 4.2 design](2026-12-27-signxline-plan-4.2-offline-fill-sign-design.md),
  [brief](../../paths/plan-4.6-server-connection.md)

## 1. Purpose

A person connects the desktop app to a signxline server, sends the PDF that is open for
signature, follows its status and downloads the result.

### 1.1 Done when

- Someone can log in to a server from the app, send a document, follow its status and
  download the result (the brief's "done when"). One test does exactly this against the
  real server program (§9).
- Whoever never connects a server has the app of Plan 4.2: it makes no request except the
  check for updates.
- The login outlives a restart of the app where the system has a password store, and is
  never written to a file of the app.
- No token, code, verifier, raw server error or local path reaches the page. The log has none
  of these either, and also no name, address, subject or document content.

### 1.2 Out of scope

- Changes to the server (brief). What is missing there becomes an issue (§10).
- Several servers or several logins at once. One connection at a time.
- Sending from a template (4.3 and 4.4 own templates in the app), several documents in one
  envelope, attachments, bulk sending, scheduled sending, access codes and other identity
  checks, carbon copies and other recipient types than signers.
- Correcting, voiding, resending and reminding, and envelopes that were not sent from this app.
  The app links to the server's console.
- Text fields and check boxes for signers, a preview of an unfinished envelope, other files than
  the completed document with its certificate, and refreshing by itself. They can follow.
- Drafts kept in the app, and envelopes kept for use without a network.
- Signing an envelope that somebody sent to the user. That is done in the browser.

## 2. How it is built

4.1 §2 holds: files, keys, tokens and the network are in Rust. The page asks through named
commands and never sees a token, a code, a path or an address it could call. Its content
policy stays without network access.

| Part | Where | What it does |
|---|---|---|
| `connection.rs` | `src-tauri/src/server/` | Who is connected to what; login, refresh, logout |
| `login.rs` | same | PKCE, the browser, the loopback listener (§3) |
| `vault.rs` | same | The refresh token in the system's password store (§4) |
| `client.rs` | same | HTTP: limits, errors, the bearer token (§5) |
| `envelopes.rs` | same | Sending, status, download (§6, §7) |
| `src/server/` | the page | The connection settings, "Send for signature", the list |

HTTP uses `reqwest` 0.13, which the updater already brings, with the same TLS (rustls, and
the certificates that the system trusts) and the system's proxy.

## 3. Logging in

### 3.1 What the person needs

The address of the server and an integration key. An operator makes the key once for all
users of the app in an account:

```text
signxline integration-key create --account <ACCOUNT> --name "Desktop app" --scope signature \
  --redirect-uri http://127.0.0.1:47811/callback \
  --redirect-uri http://127.0.0.1:47812/callback \
  --redirect-uri http://127.0.0.1:47813/callback
```

A key without a secret is a public client, which the server lets in only with PKCE. The
key's ID isn't secret. The app's README and the server's guide say how to make one. The app
shows the three addresses with a button that copies them.

**Why fixed ports.** RFC 8252 §7.3 has the app listen on any free port, and the server
accept every port of a loopback address. This server compares redirect addresses byte for
byte (Plan 1.2, spec §7.3). So the app tries three fixed ports in turn. If all three are
taken, it says so. An issue asks for the rule of RFC 8252 on the server; the app could then
use any port, and older keys would go on working.

### 3.2 The address

- `https` only. `http` is allowed if the host is `localhost`, `127.0.0.1` or `[::1]`, for a
  development server. No user information, query or fragment, and no path but `/`.
- It is the server's OAuth host. The REST address comes from `base_uri` in the answer of
  `/oauth/userinfo`, and must pass the same rules. The server always writes `https` there,
  also in development. So if the typed address is `http` and the host of `base_uri` is
  loopback, the app keeps that host and takes the scheme and port of the typed address. That
  works for a development server with both hosts on one listener, which is how it runs. The
  server leaves a port out of `base_uri`, so over `https` the REST host must be on port 443.
- REST calls go to `<base_uri>/restapi/v2.1/accounts/{accountId}/…`.

### 3.3 The steps

1. The app makes a `state` and a code verifier, 32 random bytes each, base64url.
2. It listens on `127.0.0.1` at the first of the three ports that is free. Only then does it
   open the browser, at `/oauth/auth` with `response_type=code`, `scope=signature`,
   `client_id`, `redirect_uri`, `state`, `code_challenge` and `code_challenge_method=S256`.
   The app never shows a login page in its own window (RFC 8252 §8.12), and never asks for
   the password of the server.
3. The listener answers `GET /callback` and nothing else (`404`). It reads at most 8 KiB of
   a request and gives it 10 seconds, and serves at most 8 connections at a time, so a
   connection that says nothing doesn't keep the browser out. A request with another `Host`
   than `127.0.0.1:<port>`, a missing or wrong `state`, or a parameter sent twice gets an
   error page, and the app goes on waiting. The first request with the right `state` ends
   the wait, with a code or an error.
4. Its pages are fixed texts without anything from the request, with `Cache-Control:
   no-store`, `Referrer-Policy: no-referrer` and a content policy that allows nothing. The
   text for success says only that the browser has handed over to the app, because the
   exchange comes after it.
5. The app exchanges the code at `/oauth/token`, form-encoded, with
   `grant_type=authorization_code`, `code`, `client_id`, `code_verifier` and the same
   `redirect_uri`, reads `/oauth/userinfo` and, if the person is in several accounts, asks
   which one. An answer with no account ends the login with a message.
6. The wait ends after 10 minutes, as the server's own request does, or with "Cancel". The
   listener is closed in every case. A new login ends the one before it.

Another program on the computer could take the port first and be given the code. Without the
verifier, which never leaves the app but for the exchange, the code is of no use to it.

### 3.4 Only `signature`

The app asks for the scope `signature`. The refresh token then lasts 30 days from the login
(D-0123), and the person logs in again once a month. With `extended` every use would renew
the 30 days, but a key made without that scope refuses the whole login. Question 2 asks.

## 4. What is kept, and where

| What | Where |
|---|---|
| Login ID, server address, key ID, account ID and name, the person's name and email address | `connection.json` in the app's data folder |
| Refresh token, with the server address and key ID it belongs to | The system's password store |
| Envelopes sent from the app: server, account, user, envelope ID, time, state of the send (§6.3) | `sent.json`, the same folder |
| Access token (8 hours), REST address | Memory only |
| Code, `state`, verifier | Memory, until the login ends |

**The password store** is reached through the crate `keyring` 4 with its default stores: the
Keychain on macOS, the Credential Manager on Windows, and the Secret Service (GNOME Keyring,
KWallet) on Linux. The entry has the app's identifier as its service, and as its user the login
ID, which is random and new for each login. The app compares the address and key in the entry
with those in `connection.json` and doesn't use a token that belongs to others.

**Where there is no password store,** or it is locked or refuses, the app keeps the refresh
token in memory and says that it will ask for the login again after a restart. It never falls
back to a file. 4.2 §6.2 decided against the keychain for the seal key, which has a passphrase
and a file that is its own backup. A login has neither, and losing it costs one login.

This protects from another user of the computer and from a copy of the app's folder. It
does not protect from a program that runs as the same user. The README says so.

Calls to the store can wait for the person (macOS can ask for permission after an update of an
unsigned build), so they run on a blocking thread, and only the login or refresh waits for them.

Both files are created with mode `0600` on Linux and macOS, their temporary files too, and replaced
as a whole. One that can't be read is never taken for an empty one: without `sent.json` nothing can
be sent until the person agrees to start a new list, and the old file is kept beside it. Types with
a token have no `Debug`; those with names and addresses print only that they are there.

### 4.1 One instance at a time

Two instances of the app can run (4.2 §8), and both could use up the same refresh token or send
the same document. So only one of them uses the connection. The first command that needs it takes an
exclusive lock on `server.lock` in the data folder (`File::try_lock`) and keeps it until the app
ends. Another instance says that the app is open a second time and that this window can't use the
server; everything else works there. The system frees the lock when a process dies. Inside the one
instance, a mutex guards the connection, and one refresh and one send run at a time.

- A login writes in this order: the new entry in the store, `connection.json`, then it removes the
  old entry. If `connection.json` can't be written, the new entry is removed and the login has
  failed. An old entry that can't be removed is reported with its name.
- Every request belongs to the login it began with, and never goes on under another one. Logging
  in, choosing another account and disconnecting are refused while a send runs. Other answers that
  come after such a change are dropped. A login that was replaced or cancelled writes nothing.

### 4.2 Refresh

- The access token is renewed when it has less than 5 minutes left, and once after a `401`:
  `grant_type=refresh_token`, `refresh_token`, `client_id`. After a restart the app also reads
  `/oauth/userinfo` again for the REST address, and checks that the account is still there.
- The server gives a new refresh token each time, and revokes the whole login if an old one is
  used again. The new token goes into the store before the access token is used. If the store
  refuses it, the app keeps it in memory, removes the old entry, and says that the login won't
  outlive the app.
- **An answer that is lost,** or a crash before the new token is stored, may leave the app with a
  used token. The app then simply uses it at the next request. If the server hadn't taken it, that
  works. If it had, the login is revoked and the person logs in again, which would be needed anyway,
  because nobody has the new token. So nothing has to be recorded for this case.
- Only `invalid_grant` and `invalid_client` remove the token. The address and the key's ID stay, so
  that logging in again is one click. No other error removes anything.

### 4.3 Logging out

"Disconnect" removes the token in memory, `connection.json` and the entry in the password store.
If the store can't remove it, the app says so and names the entry. The list of sent envelopes
stays unless the person ticks that it should go too. Even then, records whose outcome isn't known
(§6.3) stay. The list shows only what belongs to the connected server and account. Then the app asks the server to revoke the refresh token at
`POST /oauth/revoke` (RFC 7009, added by #167, D-0461) without waiting for the answer; a server
without that address leaves the token to end by itself after 30 days at most. The browser may still be logged in to
the server; the app says that too.

## 5. Requests

- To the server's OAuth host and the REST host of `base_uri` only. Redirects are not
  followed. The bearer token goes to the REST host and to `/oauth/userinfo`.
- Limits: 10 s to connect; 60 s without a byte for any answer, and no limit for the whole of
  an upload or download, which depends on the line. An upload is given up when nothing could
  be written for 60 s. JSON answers are read up to 4 MiB, a download up to 256 MiB.
- `User-Agent: signxline-desktop/<version>`. Nothing else about the computer is sent.
- Nothing is asked for at the start of the app. The first request comes when the person logs
  in, sends or opens the list.
- **Errors** reach the page as one of: `offline` (no connection, or a timeout),
  `untrusted` (TLS), `loggedOut`, `notAllowed` (403), `tooLarge` (413), `busy` (429, 503),
  `refused` with the server's `errorCode` if it consists of at most 64 of `A-Z`, `0-9` and
  `_`, `unexpected`. The page has a text for each. The server's `message` is not shown or
  logged, because it may hold content. With `busy` the page says when to try again.
- The log gets the kind of the error and the operation, nothing else. The app's own copies of
  tokens are wiped with `zeroize`.

## 6. Sending

### 6.1 What is sent

The flattened copy that "Save signed copy" would build (4.2 §4.1, step 2), with the values and
the signature of the sender, if there are any, and without a seal: the server draws the signers'
values into it, which would break a seal, and seals the completed document itself. The page says
this in the dialog. The original stays as it is.

The same rules hold as for saving: a value that can't be drawn or doesn't fit stops it, and an empty
required field asks first. The page hands over its last changes before the copy is made. For this
the building of an unsealed copy is taken out of `save.rs` as a function that both use. Sending
never marks the document as saved.

A server takes 25 MiB for one document by default. The app doesn't know the limit and reports
`tooLarge`.

### 6.2 The steps

1. **Send for signature…** needs an open document and a connection. Without one, it leads to
   the connection settings and comes back.
2. **Signers.** One to 20, each with name and email address, in the order of the list.
   "All at once" (the default) gives all of them the routing order 1, "one after the other"
   1, 2, 3.
3. **Fields.** The person places fields for each signer on the pages, by pointer and by keyboard:

   | In the app | In the signer's `tabs` | Size in points |
   |---|---|---|
   | Signature | `signHereTabs` | 140 × 40 |
   | Initials | `initialHereTabs` | 56 × 40 |
   | Date of signing | `dateSignedTabs` | 120 × 17 |
   | Full name | `fullNameTabs` | 120 × 17 |

   Every signer needs at least one signature. The sizes are the server's defaults (D-0003);
   fields can be moved and removed, not resized. The code takes them from
   `default_size` in `signxline-core`, which the app already uses. A field shows whose it is by the name, not by
   colour alone.

   Position is the app's: displayed page, points, origin at the top left, which is what the server
   takes (D-0002). It is rounded to whole points, then checked to be on the page, and sent as
   `documentId` 1, `pageNumber` from 1, `xPosition` and `yPosition`, all as decimal strings.

   `PlacedItem.vue` knows only the sender's own items. Its moving by pointer and keyboard is taken
   out for both. Signers' fields are never among the document's own items, so they can't be drawn
   into the copy.
4. **Message.** Subject, filled in with the document's name without its ending (at most 100
   characters), and a text (at most 10,000).
5. **Check and send.** A summary: server, account, signers, number of fields. Then "Send".

**Unsaved work.** The page hands what was entered for sending to Rust after each change
(`set_send_entries`), as it does with the document's values. Rust keeps it, with a revision number,
as long as the document is open, so a page that is loaded again gets it back. It has its own
unsaved mark, apart from the document's. The mark goes when that revision was sent, or the person
discards it. Saving a copy leaves it, and sending leaves the document's. Closing, opening another
file (also from outside) and an update wait for the page's last changes and ask about either mark,
by the steps that exist for the document's. While a send runs, the entries can't be changed, the
document can't be closed or replaced, and `may_close` is `false`.

### 6.3 Never twice without a warning

1. `POST …/envelopes` with status `created`, the document, the signers and their tabs. This
   makes a draft, which mails nobody. If the answer is lost, trying again can leave a second
   draft and nothing worse.
2. The app writes a record to `sent.json`: server, account, user (#182), envelope ID, time, *unknown*. If that
   fails, it stops here and says so.
3. `PUT …/envelopes/{id}` with status `sent`. A good answer makes the record *sent*. If that can't be
   written, the person is told that the document was sent, and the record stays *unknown* until the
   list is read.

"Cancel" is offered during step 1 only. Whatever step 3 answers, if it isn't good, the app reads the
envelope, now or when the person asks:

| What it learns | What the app does |
|---|---|
| `sent`, `delivered`, `completed`, `declined`, `voided` | It was sent. The record becomes *sent* |
| In the recycle bin (`deletedDateTime`) as a draft, not found, not allowed | The outcome stays *unknown*. The page says why and offers the console |
| `created`, and every step 3 for it was refused with an answer from the server | Not sent. The record becomes *draft* |
| `created`, and the answer to any step 3 for it was lost | Stays *unknown*: the server may still be at it |
| No answer, `busy`, logged out | Stays *unknown*. "Check again" |

- An *unknown* or *draft* record offers "Send the draft", which repeats step 3 for the same ID. The
  server takes that only from a draft, so it can't send twice. The page says that this sends the
  document as it was then, and shows subject and signers as the server has them. A *draft* record is
  written as *unknown* before that step 3, and if it can't be, nothing is sent.
- Which open document and revision an envelope was made from is kept in memory only. The mark of the
  entries (§6.2) goes only if both are still the same, so never after a restart.
- A revision that was sent is refused if it comes again, for example from a second click that waited
  for the first. To send the same once more, the person chooses "Send again" after a question,
  which gives the entries a new revision.
- A new send while there is an *unknown* record for the connected account asks first, and says that
  the earlier document may have been sent. "Send anyway" leaves the record in the list. A record for
  another server or account doesn't matter, and stays.
- **The app never deletes or recycles a draft.** The server voids a sent envelope that is moved to
  the recycle bin, and a lost answer can't tell the two apart. Drafts can be deleted in the console.
- **A record without an envelope** (#182). If the server has the envelope no more, or in the recycle
  bin as a draft, the person can take the record off the list. The app asks the server once more
  before that. One in the recycle bin that isn't a draft was sent. A record without a user can go
  only if the server shows the envelope in the recycle bin: it hides what somebody else sent.
- **Two people with one account** (#182). Each sees only their own records. One from before the user
  was recorded is shown to everybody of the account: nobody knows whose it is, and a warning too
  many is better than one too few.

## 7. Status and download

- **The list** ("Sent documents") shows what was sent from this app on this computer, from
  `sent.json`, newest first, 25 at a time. The server's list can't show what one person sent: it has
  no filter for the sender, and orders by last change, oldest first. The app asks for the 25 with
  `envelope_ids`, matches them by ID and keeps its own order. Each has subject, status, and when it
  was sent and last changed. One that is missing from a good answer is shown as no longer available.
  Records that are *unknown* or *draft* stand above the others with their own actions, and reading the
  list also settles them as §6.3 says. At most 1,000 records are kept; then the oldest *sent* one
  goes, and never another. If there is none, a new send is refused until the list is tidied up.
- **One envelope** shows its signers with their status: `created` as waiting for their turn, `sent`,
  `delivered` as opened, `completed` as signed, `declined`. The server doesn't give the reason of
  a decline. A voided or declined envelope says so above the signers. Texts of others are
  shown as text only.
- **Freshness.** The app reads when a view is opened and with "Refresh". The view says when it was
  last read, and keeps showing that if a new reading fails.
- **Download.** `documents/combined?certificate=true`, offered if the envelope is `completed` and its
  list of documents has the entry `certificate`. The server adds that entry only when the sealed files
  exist, and would otherwise answer with an unsealed preview. Without it, the page says that there is
  no sealed file. The answer must be `200` with `application/pdf` and begin with `%PDF-`.
- The save dialog is the one of 4.2, called from Rust. The file is written to a temporary file beside
  its place and renamed. Just before that, the target is checked against the file that is open then and
  the files of the seal key, under the lock that opening a document takes. For this the check is taken
  out of `save.rs`, because there may be no document. An error or "Cancel" removes the temporary file.
  The app does not parse the file.
- **Open the console** opens `<server>/console/` in the browser, for everything else.

## 8. Commands and the page

New commands, each in `build.rs`, `generate_handler!`, the capability file and `api.ts`, as
4.2 §7.1 describes:

| Command | Does |
|---|---|
| `connection()` | None, or server, account, person, whether logged in, and whether the login is kept |
| `connect(server, key)` | §3.3, steps 1 to 5; answers with the accounts, or connected |
| `choose_account(id)` | Ends a login with several accounts |
| `cancel_connect()` | Ends the wait |
| `disconnect(forget_sent)` | §4.3 |
| `set_send_entries(document, revision, entries)` / `send_entries(document)` / `discard_send_entries(document)` | §6.2, unsaved work |
| `send_document(document, revision, anyway)` | §6.3; sends the entries that Rust holds, if they have that revision |
| `cancel_send()` | §6.3, during step 1 |
| `check_send(id)` / `send_draft(id)` | §6.3, for an *unknown* or *draft* record |
| `forget_send(id)` | §6.3, takes an *unknown* or *draft* record off the list that the server has no more (#182) |
| `new_sent_list()` | §4, after `sent.json` couldn't be read and the person agreed |
| `sent(start)` | 25 of the list |
| `envelope(id)` | One envelope with its signers. Only an ID in `sent.json` |
| `download(id)` / `cancel_download()` | §7 |
| `open_console()` | §7. The address comes from the connection, not from the page |

Every ID that comes from the page or the server must be a UUID before it goes into an address.
All texts are in `strings.ts`, and the new parts follow WCAG 2.2 AA as the others do. The
progress of a send and the result of a refresh are announced politely.

The README, `longDescription` in `tauri.conf.json` and the window's text say today that the
app works without a network and can't send. They change to: it works without a network, and
connects to a server only if you set one up.

## 9. Testing

- **Against a small HTTP server in the test** (like the updater's tests), as unit tests of the
  library, because only `cargo test --lib` runs on all three platforms:
  - login: the whole flow with a stand-in for the browser; wrong and missing `state`; wrong
    `Host`; repeated parameters; a silent connection beside a good one; an error instead of a
    code; a taken port, and all taken; cancel; a second login, and the first one's late answer.
    The ports are a parameter, so that tests can run side by side;
  - addresses: every rule of §3.2, and that a token never goes to another host or after a
    redirect;
  - a second instance (a second lock on the same folder) that must not make any request;
  - refresh: once for several requests at the same time; a store that refuses to write, and to delete;
    `invalid_grant`; a request that never left, and an answer lost after the server had taken the
    token; a server error that must not log out;
  - sending: every row of §6.3, a restart between its steps, a lost answer followed by a refusal,
    a crash after a draft was sent, the same revision twice at the same time,
    several *unknown* records, a `sent.json` that can't be read or written, and that nothing ever
    deletes a draft;
  - unsaved work: saving, sending, closing, a file from outside and an update, with each mark;
  - download: a completed envelope without `certificate`, too large, cut off, not a PDF, a target that is refused, a document that is opened
    meanwhile;
  - that the log has nothing of §1.1's list, and the page no token, code, verifier, raw error or path.
- **The password store** is behind a trait with an implementation in memory for the tests. The
  real one gets one ignored test, which writes, reads and removes an entry of its own. A step of its
  own in `desktop.yml` runs it on each platform by name: on Windows as it is, on macOS with the
  runner's keychain, or one made for the test if that is locked, and on Linux in a session bus with a
  GNOME Keyring that the step installs and unlocks. If a store is missing, the step fails. This is
  untried on GitHub's machines; if one of them can't do it, the pull request says so and the
  test is done by hand there.
- **With the real server:** a job of its own on Linux builds the `signxline` program and starts it
  in development mode with SQLite, the signing page and a mail catcher. It makes an account, a user
  and a key with the commands of §3.1. Then: login (the test posts the forms that a browser would),
  send as the app sends, take the signing address from the mail, sign, wait for the completed
  status and the entry `certificate`, download, and check that the file has a seal and the
  certificate's pages. The build of the server is cached; the aim is under 15 minutes.
- **The page:** Vitest with commands mocked, for each new part, by pointer and keyboard.
- No test depends on speed. Time limits are parameters, and the tests that need one to pass
  use a paused clock or a limit of their own.
- By hand, recorded in the pull request: one login, send and download on Linux with the
  packaged app. macOS and Windows by hand stay open in an issue if nobody has the machines.

## 10. Issues for the server

To be opened with the pull request. None of them blocks it.

1. Accept any port for a registered loopback redirect address (RFC 8252 §7.3).
2. An address to revoke a refresh token (RFC 7009).
3. A filter for the sender and an order for `GET …/envelopes`, as far as the published
   contract has them, and the reason of a decline in the recipients' answer.
4. A page in the console, or a setting, that shows people the server address and key for the
   desktop app, so that nobody has to pass them on by hand.

## 11. Questions for the maintainer

The plan assumes the first answer in each.

1. **The system's password store, and only memory without one** (§4)? *Assumed: yes.*
2. **A new login every 30 days** (§3.4)? *Assumed: yes.* If no: the app asks for `extended`
   too, and the key must be made with that scope.
3. **Fields are placed in the app** (§6.2)? *Assumed: yes.* The smaller way is to make a draft
   and open the console for the rest, but then the app doesn't send by itself.
4. **What is sent is the flattened copy, never the original file** (§6.1)? *Assumed: yes.*
5. **The list shows only what was sent from this app on this computer** (§7)? *Assumed: yes.*
   The console shows everything.
6. **New crates:** `keyring` 4 (MIT OR Apache-2.0) with its stores for the three systems, and
   `reqwest`, `sha2` and `base64` named directly, which are in the lock file already.
   *Assumed: yes*, if `make desktop-deny` passes with `deny.toml` unchanged.

## 12. Decisions

The app is a client of signxline's own server, and nothing here changes how that server
behaves towards DocuSign's clients. So there is no entry in `decisions.md`, and D-0460 to
D-0469 stay free. No DocuSign account, web app, signing page or email was observed.

## 13. Sources

- RFC 6749, RFC 7009, RFC 7636, RFC 8252, RFC 9700.
- D-0002, D-0003, D-0120 to D-0128 and D-0167 in `docs/compat/decisions.md`.
- The code of `crates/signxline-oauth`, `crates/signxline-api` (`list.rs`, `config.rs`),
  `apps/signxline/src/admin.rs` and `apps/desktop`, at `166d6f49`.
- `keyring` 4.2.0 and its stores: manifests and README.
