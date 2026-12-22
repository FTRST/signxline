# Legacy Connect messages: proposal

- **Status:** proposal. It needs Plan 1.7 merged, and the maintainer's
  agreement first (CONTRIBUTING, "Agree on the work first"): it is not a
  roadmap item, and design §11 leaves these formats out.
- **Sources:** `developers.docusign.com/platform/webhooks/connect/`, pages
  `legacy-message-formats`, `event-triggers` and `json-sim-event-model`, and
  the published eSignature spec (`api/README.md`), read 2026-12-22.

## Why it matters

**signxline's promise is that a DocuSign integration keeps working.** Webhooks
are where that breaks first for older integrations.

- DocuSign documents two styles. The current one, JSON SIM, sends one message
  per event. The older one, *aggregate*, sends the envelope's latest status.
  Plan 1.7 builds only the first.
- DocuSign still documents aggregate and says that moving to SIM "will require
  code changes". So a team using it can't switch to signxline by changing a
  URL, which is the point of signxline.
- The failure is early and total. A legacy `eventNotification` travels inside
  the call that creates the envelope, so refusing it means the envelope isn't
  sent at all, not just that a webhook is missing.
- Refusing is still right until this exists: accepting the request and never
  calling back would leave the integration waiting without an error.

**What we don't know:** how many integrations still use it. DocuSign publishes
no figure that we found. Evidence from real users would make this case
stronger, and is worth asking for in the issue.

## The fix

Support **JSON aggregate**: `deliveryMode` of `Aggregate`, or
`envelopeEvents`/`recipientEvents`, with `eventData.version` `restv2.1`.

- **Little new code.** Its data follows the same REST v2.1 model as the summary
  Plan 1.7 already builds. Signing, the address guard, retries, storage and
  workers are reused.
- **Event names** map one to one: `Sent`, `Delivered`, `Completed`, `Declined`,
  `Voided`, and `AuthenticationFailed` for recipients. `AutoResponded` needs
  email bounces and never fires.
- **What differs from SIM:**
  - The message shows the envelope as it is when *sent*, not when the event
    happened, so it is built at delivery and no snapshot is stored.
  - Waiting messages for one envelope collapse into the latest.
  - Retries follow the documented times: 5, 10, 20 and 40 minutes, 1 hour,
    2 hours, 1 day, then daily for 15 days.

**Not included: XML and SOAP.** They use a different object model (the SOAP
API's), a second serialiser and their own test data. They stay refused, with an
error that names the setting to change. They need their own proposal if users
ask.

## Done when

1. A create with a documented legacy `eventNotification` in JSON succeeds and
   its receiver gets signed messages.
2. Three quick changes to an envelope whose receiver is down arrive as one
   message with the latest status.
3. XML and SOAP requests are still refused, naming the field.
4. JSON SIM behaviour is unchanged: Plan 1.7's tests pass as they are.

## To settle first

- The exact outer shape of an aggregate JSON message. The pages above describe
  its data but show no full example; it needs a permitted public source.
- What an `eventNotification` that lists both styles should do.
