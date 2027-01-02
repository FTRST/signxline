# Delivery by WhatsApp

A sender can invite a person by WhatsApp, alone or beside email, as by text
(`deliveryMethod` or `secondaryDeliveryMethod` with the value `WhatsApp`, or under
People in the console). It is off until you set it up.

WhatsApp takes a message to somebody who hasn't written to you first only from a
template that it has approved. signxline sends six kinds of messages, so you need six
templates. All of them are needed: without one, its message could not go out.

## Templates

Submit these at your provider as templates for **utility** messages in English. You can
change the words, but keep the values: `{{1}}` is the name of the sender's brand or
account, `{{2}}` the part of the link after the host. Put the host of your
`signing.url` in place of `sign.example.com`.

| Name | Text |
|---|---|
| `invitation` | Hello, {{1}} sent you documents to review. Open them here: https://sign.example.com/{{2}} Please keep this link private. |
| `reminder` | Hello, this is a reminder from {{1}} to review your documents. Open them here: https://sign.example.com/{{2}} Please keep this link private. |
| `warning` | Hello, the deadline for your documents from {{1}} is near. Review them here: https://sign.example.com/{{2}} Please keep this link private. |
| `completed` | Hello, your documents from {{1}} are complete. Download them here: https://sign.example.com/{{2}} Please keep this link private. |
| `voided` | Hello, the request from {{1}} to review documents was cancelled. You don't need to do anything. |
| `declined` | Hello, someone declined the request from {{1}} to review documents. You don't need to do anything. |

A template may not start or end with a value, and a value in an address has to follow a
slash. **If you change `signing.url`, submit new templates first**: the old ones
would still link to the old host.

## Twilio

```yaml
sms:
  driver: twilio
  account_sid: AC...
  auth_token_file: /run/secrets/twilio
  from: "+14155550100"            # for texts
  whatsapp:
    from: "+14155550100"          # your WhatsApp sender
    templates:                    # the content SID of each template
      invitation: HX...
      reminder: HX...
      warning: HX...
      completed: HX...
      voided: HX...
      declined: HX...
```

Twilio reports to `/signing/texts/…` what didn't arrive, as for texts.

## Your own adapter

`whatsapp: true` with `driver: http` posts this JSON, with the bearer secret and the
idempotency key of the texts:

```json
{
  "id": "…", "kind": "whatsapp", "to": "+14155550101",
  "template": "invitation", "name": "North Wind",
  "link": "https://sign.example.com/…",
  "body": "North Wind sent you documents to review. Open them here: …",
  "report": "https://sign.example.com/signing/texts/…"
}
```

`voided` and `declined` have no `link`. `body` has the words of the text, for a
provider that needs no template.

## What to know

- Texts and WhatsApp messages count together: ten recipients with a number and 50
  messages for one envelope. Only the first reminder goes by WhatsApp.
- Nothing goes by text instead if WhatsApp fails. The sender gets a mail and can
  choose another way.
- Admins can switch it off with the setting `allowWhatsAppDelivery`.
- Codes of the phone check go by text or call, never by WhatsApp.
- WhatsApp doesn't accept the same wording everywhere, and its rules change. Send
  yourself an envelope before you rely on it.
