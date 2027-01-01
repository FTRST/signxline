# signxline — Plan 3.4 Design for SMS and phone

Date: 2026-12-30. Issue [#20](https://github.com/occupysaas/signxline/issues/20). The work
lands in one pull request, after Plan 3.3. Decisions D-0340 to D-0349.

## 1. Purpose

A sender can reach a person by text message, alone or beside email, and can ask a signer to
prove that they hold a phone, by a code sent as a text or read out in a call.

*Done when:* `code-examples-*` scenarios 20, 37 and 46 pass through a test provider, and a
server without a provider runs as it does today.

## 2. Sources

**(doc)** marks facts from the public developer pages: the three pages on SMS and WhatsApp
delivery, the how-to pages on SMS delivery and phone authentication, the page on recipient
authentication, the reference of `identityverifications`, the developer blog posts on SMS
delivery and on phone authentication, and the published API description. The MIT examples 20,
37 and 46 show the calls. The two support pages on phone authentication couldn't be read.
Everything else is **our choice**.

## 3. The provider

signxline sends no text and makes no call itself. The operator names a provider:

```yaml
sms:
  driver: twilio            # or http, or log
  account_sid: AC...
  auth_token_file: /run/secrets/twilio
  from: "+14155550100"      # or messaging_service: MG...
  calls: true               # codes may be read out in a call
```

| Driver | What it does |
|---|---|
| `twilio` | Twilio's public REST API for messages and calls |
| `http` | A `POST` of JSON to the operator's own `url`, with a bearer secret and an idempotency key. For any other provider, through a small adapter |
| `log` | Writes each message to a file, like the `log` driver of `email`. For trying out and for tests; the same warning at start |

- Without the section every request for texts or a phone check is refused by name:
  `deliveryMethod` other than email, an entry in `additionalNotifications`, `phoneNumber` with
  SMS, and the checks of §5. Forms that ask for nothing (`email`, empty lists, `false`) stay
  accepted. The list of identity checks is empty (doc) and the two settings of §6 say `false`.
  `accessCodeResult` (§5.3) is new for everybody; nothing else changes.
- No paid component is needed: `http` and `log` are free, and Twilio is the operator's choice.
- An attempt ends as *taken*, *refused for good* (no such number, opted out, other) with the
  provider's own code cut to 40 letters and digits, *busy* (try later; surely not sent) or *in
  doubt*. A text in doubt isn't tried again, since a second one can't be told from a
  first and costs money; it counts as sent, and the trail says that it is uncertain. The next
  reminder or `resend` makes up for it. `http` gets the outbox ID as key and can ignore repeats.
- Checked at start: a secret, a sender (`from` or `messaging_service`), `calls: true` only with
  `from`. A setting that can't work stops the server, as in `email`.
- The address of the driver is the operator's, so it may be private; no value of an envelope
  gets into it. Time limits as for Connect. Redirects aren't followed.
- Neither numbers nor codes nor texts are in the server's own logs or errors. The files of the
  `log` driver aren't logs but delivered messages: they hold everything, in a folder that only its
  owner can open, as for mails. Nothing deletes them.

**Numbers.** The `phonenumber` crate (Apache-2.0) checks a number and gives its international
form; its licence and those of its dependencies are confirmed in the build. `countryCode` takes digits only and `number` digits only (doc). We
also take spaces, dots, dashes, brackets and a leading `+` of the country code, since people
paste them. What the caller gave is stored and returned; the international form is what is
compared and dialled. A number that can't exist is `INVALID_REQUEST_PARAMETER` naming the field.

## 4. Delivery by text message

### 4.1 Requests

- `deliveryMethod: "SMS"` with `phoneNumber` on a signer, a carbon copy or a certified
  delivery (doc). `email` may be missing then (doc).
- `deliveryMethod: "email"` with **one** entry in `additionalNotifications` (doc):
  `secondaryDeliveryMethod: "SMS"` and `phoneNumber`. The person gets both.
- `WhatsApp`, `fax` and `offline` stay refused. The documentation names WhatsApp beside SMS;
  it needs approved message templates at the provider, so it gets a ticket of its own.
- Refused with it: a signing group, bulk copies (doc), signing in person, a conditional recipient.
- At most 10 recipients of an envelope get text messages (doc). Counted are recipients with a
  number for texts, embedded ones too, in the envelope as it is after the change and after its
  templates, under its lock. Two with the same number are two.
- In templates and `templateRoles` the same fields are taken. The blog names this as missing
  in DocuSign; we have no reason to leave it out. A role's own delivery replaces the template's
  as a whole, and so does its check; a role that says nothing keeps the template's. Two composite
  templates that give one recipient different numbers or checks conflict, as different names do.
  All rules are checked on the merged envelope.
- A recipient with a `clientUserId` gets no messages, by text as by mail. The fields are stored.
- One rule says whether a recipient can be reached: an email address, a number for SMS, a
  group, or a host. Creating, roles, workflow steps, sending and the console's review all ask it.
- Two recipients are the same person if name, email, delivery method and number are the same.
- An embedded view finds a recipient without email by its GUID, or by name with `email` left out.
  A field that prints the email address prints nothing for them.

**Changes** by `PUT` follow the rules for a person. *Contact* is email, delivery method and both
numbers in international form:

| Change | Links end | Sessions and codes end | Unfinished work goes | New invitation |
|---|---|---|---|---|
| Name | as today | as today | as today | as today |
| Primary contact (email if delivered by email, else the number) | yes | yes | yes | on the changed way and on the other one, since their links end |
| An additional number added or changed | old texts only | old texts only | no | only to that number |
| Additional number removed | old texts only | old texts only | no | none; texts that wait are dropped |
| Check added, removed or changed | no | yes | as for an access code today | none |
| The same number written another way | no | no | no | none |

### 4.2 Which messages

| Message | By text |
|---|---|
| Invitation | yes |
| Reminder | the first only (doc). Further ones go by email if the person has one |
| Warning before the deadline | yes (doc) |
| Completed | yes, with the link to the documents (doc) |
| Void, decline | yes. The pages don't name them, but someone without email would never hear |
| Messages to the sender | never |

*The first reminder* is the first reminder text that is handed over for this recipient's contact,
whatever its number in the plan. A skipped one doesn't use it up, one refused or in doubt does. A
new number starts anew; `resend` and a new plan don't. A person without email gets no further
reminders. The plan of reminders stays one for each recipient and moves on once.

At most 50 text messages leave for one envelope, codes of §5 not counted (doc for the 50).
What counts is each handing over to the provider. It is reserved in a counter on the envelope, in the
transaction that commits before the provider is called, and only *busy* gives it back. So
parallel workers can't pass it, and removing a recipient doesn't bring any back. After that
email goes on, waiting texts are dropped, and the trail says once that texts have stopped.

**The way is part of the target.** Plan 3.3 made a mail's target recipient and member. It
becomes recipient, member and *channel*, everywhere: who gets what (`core/mail.rs` compares
channel and address, not the email), uniqueness of a notice, the address check, who was invited,
dropping, outcome. A group has email only. Completed envelopes use the same expansion. A person
counts as invited if either way reached them.

The text is one of ours, in English: who sends, what is wanted, the link. Subject and message
of the sender aren't in it (doc). The name is the brand's or account's, shortened to 40
characters, and control characters and line breaks go. The link is
the same kind as a mail's, one for each message. A message whose recipient or number changed
is dropped up to the handing over; after that it may still arrive, and its link is dead.
This includes signing and download links and the sessions opened from them.
Restoring the number never restores them. Email access continues.

### 4.3 Outcome

A refusal for good is told to the sender by mail as a bounced invitation is today, and the
trail has it. `secondaryDeliveryStatus` says `optedout` if the provider said so, and
`limitreached` after the 50 (published values). The provider keeps the list of people who
opted out; we ask it each time. A later accepted text clears the reported opt-out.

Since #137 the provider can also say later that a text did not arrive, at an address of its own
for each text (D-0349). That is told and recorded in the same way.

An answer of the provider that comes later, such as "not delivered", isn't read: that needs an
address for the provider to call. Ticket.

## 5. Proof by phone

### 5.1 Requests

- `GET …/identity_verification` lists one check with `defaultName` *Phone Authentication*
  (doc), a fixed `workflowId`, and the input option `phone_number_list` of type
  `PhoneNumberList` (doc). The query `identity_verification_workflow_status` filters (doc).
  Admins and senders may read it (doc).
- A signer or certified delivery takes `identityVerification` with that `workflowId` and one to
  five numbers (doc for the form; the limit is ours). An unknown `workflowId` is an error (doc).
- The older form maps to the same (doc: older integrations keep working): `requireIdLookup:
  "true"` with `idCheckConfigurationName` `SMS Auth $` and `smsAuthentication`, or `Phone Auth $`
  and `phoneAuthentication`. A number there is one text: with `+` it is international, else it
  is read as North American. `recipMayProvideNumber: true` and `recordVoicePrint: true` are
  refused, since a number that the signer picks proves nothing, and both are to be dropped (doc).
- `ID Check $` and every other check stay refused.
- It can be combined with an access code (the code first) and with embedded signing. The blog
  says that frames didn't work with it at the time; ours have no such limit.
- Refused with it: a signing group, bulk copies, signing in person, a conditional recipient.
- A change of the numbers ends sessions, as a new access code does.

### 5.2 On the page

1. The page shows the numbers with all but the last two digits hidden, and asks which one and
   whether by text or call (doc: the signer chooses). *Call* is missing if the operator's
   provider can't. Nothing is sent before the signer asks for it.
   The older form with SMS offers texts only, the one with *Phone* both.
2. The page asks for the code: six digits, good for ten minutes (doc for the ten minutes).
3. The right code opens the envelope for this session. A new session asks again.

**A code belongs to one session**: that of the signing page or that of a download. It holds the
recipient's GUID and `auth_version`, the number it went to, the way, and its end. A session has at most one; asking again
replaces it. Another session's code isn't touched. The counters below belong to the recipient
and are shared by all sessions.

**Checking is one transaction** under the envelope lock, unlike the access code's, since
nothing here takes long: is the recipient locked, is there a live code, compare, then either count a failure or
clear the count, delete the code and mark the session. The fifth failure locks and deletes all
of the recipient's codes. While locked no answer says whether a code was right. After the lock the count
starts at none.

**One gate.** `Fresh::read_for_signer` decides today whether a session is let in. It asks for:
access code, then phone, then the hold of Plan 3.3, in the transaction that reads or writes.
No route decides by itself.

**Limits**, by the database's count and under the envelope lock, so that parallel requests and
servers share them:

- Five wrong codes in a row lock the recipient for 15 minutes, as access codes do (D-0152). A new code
  doesn't reset the count.
- A code can be asked for again after 30 seconds, at most five times in 15 minutes and 20
  times in a day for each recipient. Each costs the operator money, and strangers could
  otherwise use a leaked link to make a phone ring.

The code is random, stored encrypted with the server's key, compared in constant time, and
deleted once used, replaced or out of date. It never appears in the trail, a log or an error.

The request that asks for a code commits it with its job first and answers at once; the worker sends it.
So the page doesn't hang on a slow provider, and a second click can't send two. A code job
is dropped when its code is replaced or out of date by the time of handing over; one that is on its way may
arrive and is useless. One in doubt isn't sent again; the signer can ask for another. If the
provider refuses, the page says so at its next look and offers the other ways.

**Downloads.** The page for finished documents has a session of its own and asks there too:
access code, then phone, before it lists a file, and the transaction that serves a file checks it
again. The signer's own copy right after signing comes with the proof of that signing session, for
its 20 minutes. The sender's downloads ask for nothing.

### 5.3 Records

- The trail has: code sent (text or call, number masked), right, wrong, locked, provider refused.
- `recipientAuthenticationStatus` gets `identityVerificationResult` for the newer form and
  `smsAuthResult` or `phoneAuthResult` for the older ones (published fields), with `status`
  `Pass` or `Fail` and `eventTimestamp`. An access code gets `accessCodeResult`, which is
  missing today. Without any check, and before the first try, the field stays out.
- What was proved is kept with the recipient, apart from codes and sessions: the last result with
  its time, for answers; and at finishing or declining the proof of the acting session (way,
  masked number, time), for good. The certificate prints the second and never concludes a proof
  from a check that was asked for. For envelopes from before the update both are missing.
- The certificate also says that the invitation went by email, by text or by both.

## 6. Settings, console, data

- **Account settings:** `allowSMSDelivery` and `allowPhoneAuthentication`, on by default when the
  server has a provider. An admin can turn either off. What the admin chose is stored; what is shown is
  that and whether there is a provider. Trying to turn one on without a provider is refused.

| | New use, or sending a draft | Planned send | Envelopes that are out |
|---|---|---|---|
| Turned off by an admin | refused by name | back to a draft, with the mail for this | go on in full, also `resend` and codes |
| No provider any more | refused by name | the same | texts end as undeliverable and the sender is told; the page says the check isn't available now; sessions already in go on |
| Provider is back | works | works | codes work again; lost texts by `resend` |

- **Console:** shows the way of delivery, the number and the check, also in the review, whose
  list of messages says *by text*. Entering them there is a follow-up ticket. An edit of such an
  envelope keeps them, also when only a name or another recipient changes.
- **Data:** one migration, numbered at merge. `recipient` gets the delivery method, the number
  as given and in international form, the additional number, the check with its numbers as
  JSON, the counters and the two results of §5.3. `envelope` gets the count of texts.
  `email_outbox` gets the channel; its hash is of the number then. A table holds the codes.
  `signing_session` and `download_session` get when the phone was proved.
- **Upgrade:** it says `-- oldest-server: this`, since an older server would let someone in
  without the check. All servers and workers stop for it, as for Plan 3.3. Every existing
  recipient and mail becomes *email* without touching its hash; links, sessions and queued mails go on.
- **Locks:** none new. Codes and counters are read and written under the envelope lock.

## 7. Tests

By rule, on both databases, with the server's clock set by the test:

- **Order, not speed:** a provider made for the tests answers when the test says so, and time limits
  are an outcome it can give. Competing transactions meet at barriers.
- **Provider:** each driver against a local server: taken, refused, opted out, busy, cut off before
  and after the request, redirect; no number, code or text in the server's log at any level.
- **Upgrade:** a database of Plan 3.3 with live links, sessions, queued mails and reminders.
- **Changes:** every row of the table in §4.1.
- **Delivery:** the three published requests; every row of §4.2; no email; both ways; number
  changed while a message is on its way; the 10 and the 50 at their edges and with two workers;
  second reminder; templates; every refusal; a name with line breaks.
- **Proof:** right, wrong, late, replaced and used codes; five wrong ones from two sessions at
  once; each limit; access code before it; a session made before the numbers changed;
  downloads; every route of the page before the proof gives nothing away; both older forms.
- **Without a provider:** all fields refused by name; a server that loses its section while
  envelopes are out: texts wait and are told as undeliverable, the page says that the
  check isn't available, and nobody gets in without it.
- **Page:** the new steps in all sizes, light and dark, with axe; code field with
  `autocomplete="one-time-code"`; the lock and the wait are announced.
- **Clients:** scenarios 37 to 39, being examples 20, 37 and 46, in four languages; the harness
  reads the files of the `log` driver.

## 8. Decisions

| ID | About |
|---|---|
| D-0340 | Providers; nothing without one |
| D-0341 | Phone numbers: form and check |
| D-0342 | Delivery by text: fields, combinations, limits |
| D-0343 | Which messages go by text, and their words |
| D-0344 | Undeliverable and opted out |
| D-0349 | Texts that do not arrive (#137) |
| D-0345 | The check *Phone Authentication* and the older forms |
| D-0346 | Codes and their limits |
| D-0347 | Results in answers, trail and certificate |
| D-0348 | Settings and console |

## 9. Choices for the maintainer

Built as recommended here, and easy to change later:

1. The first providers are Twilio and a general HTTP one (§3).
2. No WhatsApp yet (§4.1).
3. Void and decline go by text as well (§4.2).
4. The limits on codes (§5.2).
5. Phone checks work with embedded signing (§5.1).

## 10. Follow-up tickets

WhatsApp; delivery reports of the provider; phone fields in the console's editor; texts in
other languages; phone checks for signing groups and in bulk.
