# Delivery by WhatsApp (#136)

Follow-up to Plan 3.4 ([design](2026-12-30-signxline-plan-3.4-sms-phone-design.md), §4.1). Decision D-0380.

## Purpose

A sender can reach a signer, carbon copy or certified delivery by WhatsApp, alone or beside
email, where the operator has set it up. Without that, requests stay refused by name as today.

**Sources.** The public developer pages on SMS and WhatsApp delivery (how-to, concept, limits)
and the MIT API description. They treat both the same: the same fields with the value `WhatsApp`,
at most ten recipients and 50 messages an envelope, one reminder, no groups, no bulk, none of the
sender's own words. They name one additional way beside email, and none beside SMS. Twilio's public
pages on WhatsApp templates, template variables, error codes and status callbacks. The rest is ours.

## What differs from a text

WhatsApp takes a message to somebody who hasn't written first only from a template that was
approved before. So the provider gets the template's name and its values, not a text.

- There are six messages: `invitation`, `reminder`, `warning`, `completed`, `voided`, `declined`.
- Value 1 is the name of the brand or account, as in a text. Value 2 is the link without its
  scheme and host: Twilio wants a value in an address to follow a slash. `voided` and `declined`
  have no link and get value 1 alone.
- The operator submits the templates. `docs/whatsapp.md` has a wording for each that keeps the
  published rules (no value at the start or end, enough words around them).

## Configuration

```yaml
sms:
  driver: twilio
  # … as for texts
  whatsapp:
    from: "+14155550100"
    templates:
      invitation: HX…
      reminder: HX…
      warning: HX…
      completed: HX…
      voided: HX…
      declined: HX…
```

All six are needed: a missing one would be found only when its message is due. A wrong one stops
the start. `http` and `log` take `whatsapp: true`; the adapter gets `kind: "whatsapp"` with
`template`, `name`, `link` and, for providers that take one, the whole text as `body`.

## In the envelope

- The stored address of a WhatsApp number is `whatsapp:+…`, of a text `+…`. So the same number by
  the other way is another contact wherever contacts are compared: links and sessions, who was
  invited, reminders, opt-outs. Changing the way sends a new invitation and ends the old links.
- `deliveryMethod` and `secondaryDeliveryMethod` answer what was asked for.
- The outbox notes for each message which way it went, so that the history is right also after a
  later change. The history, the certificate and the console say WhatsApp.
- Texts and WhatsApp messages share the limits of ten and 50.
- Nothing falls back from WhatsApp to a text by itself. If a message is refused or reported as not
  delivered, the sender gets the mail that they get for a text.
- `allowWhatsAppDelivery` is on by default where the provider offers it, and false and fixed elsewhere.
- Codes of the phone check stay texts and calls.

## Upgrade

One migration with a column for the outbox. Older servers must stop: they would send a text to
a number that was given for WhatsApp.

## Tests

Drivers: the form sent to Twilio for each message, the JSON for adapters, refused configurations,
error codes. API: both forms accepted and answered, refused without set-up or when switched off,
at most ten together with texts. Signing, on both databases: each message by its template with a
link that opens, a change from text to WhatsApp, a refusal, the history. Console: shown, kept and edited.
CI has no WhatsApp account, so a real delivery is a check by hand.
