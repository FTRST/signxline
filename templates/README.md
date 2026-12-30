# Starter agreements

This template is not legal advice. Laws differ from place to place, so have a lawyer check it before you rely on it.

No lawyer has reviewed these texts yet. We wrote all eight for signxline.
Each file starts on US Letter paper. Read its notice before filling it in.
Follow the [format guide](../docs/template-format/README.md) to render a copy.
The [sample values](../crates/signxline-templates/tests/files/library/) are fictional.
Use the matching JSON file as a starting point and replace every value.
Use calendar dates in YYYY-MM-DD order. Include the currency with each amount.
Check the finished pages and assign each role to the right signer.

All sender blanks are required. The first two hold the parties' names.
A representative signs for each organization and gives a job title. The signing service
supplies the representative’s name and each signature date.
The parties choose the
governing law in `law` except in the statement of work and amendment,
which leave the existing agreement’s choice alone.

## [mutual-nda.sxl.json](mutual-nda.sxl.json)

Use this when two organizations exchange private information. Use the one-way
version if only one shares. Protection starts at the last signature. A leak
calls for immediate notice and cleanup. Both sides delete copies at the end.

Roles: Party A, Party B.

Blanks: `party_a`, `party_b`, `information`, `purpose`, `end`, `law`.

## [one-way-nda.sxl.json](one-way-nda.sxl.json)

Use this for a disclosure from one organization to another. It gives no
protection to information going the other way. Protection starts when both
sign. The recipient must act immediately on misuse and return
the originals and destroy copies by the end date.

Roles: Discloser, Recipient.

Blanks: `discloser`, `recipient`, `information`, `purpose`, `end`, `law`.

## [contractor-agreement.sxl.json](contractor-agreement.sxl.json)

Use this for one person doing a fixed-price job for an organization. It
does not cover employment. Choose who owns the work after full payment. The price includes
expenses. A missed deadline
calls for written notice and a chance to fix the problem.

Roles: Client, Contractor.

Blanks: `client`, `contractor`, `work`, `due`, `fee`, `pay`, `fix`, `ownership`, `law`.

## [statement-of-work.sxl.json](statement-of-work.sxl.json)

Use this for one job under an existing agreement between organizations.
It cannot stand alone or change that agreement. The client must report
problems by the review deadline or accept the work. The provider gets
one round of corrections. The existing agreement controls conflicts.

Roles: Client, Provider.

Blanks: `client`, `provider`, `agreement`, `work`, `due`, `test`, `review`, `fix`, `price`, `pay`.

## [offer-letter.sxl.json](offer-letter.sxl.json)

Use this for a direct offer from an employer to one adult. It does not
cover an offer that depends on a later check. The employer signs first.
The offer expires if the candidate misses the deadline.

Roles: Employer, Candidate.

Blanks: `employer`, `candidate`, `job`, `duties`, `place`, `hours`, `start`, `pay`, `benefits`, `ending`, `accept`, `law`.

## [media-release.sxl.json](media-release.sxl.json)

Use this for one adult and one organization. Never use it for a child or
for permission that cannot be withdrawn. Permission starts when both sign.
There is no payment. Commercial use is limited to project ads
and needs a separate check. Withdrawal takes effect
on receipt and does not recall copies already distributed.

Roles: Person, Organization.

Blanks: `person`, `organization`, `media`, `project`, `channels`, `end`, `contact`, `law`.

## [bill-of-sale.sxl.json](bill-of-sale.sxl.json)

Use this for two people trading a used item for one payment at pickup.
Do not use it for land or a vehicle that needs an official form. Ownership
passes at the exchange. Either person may cancel on the spot if the
exchange falls through.

Roles: Seller, Buyer.

Blanks: `seller`, `buyer`, `item`, `condition`, `price`, `method`, `meeting`, `law`.

## [contract-amendment.sxl.json](contract-amendment.sxl.json)

Use this to replace one passage in an agreement between two organizations.
Do not use it to add a party or replace the entire agreement. Both must
sign before the change can start. Other terms stay the same.

Roles: Party A, Party B.

Blanks: `party_a`, `party_b`, `agreement`, `section`, `replacement`, `start`.
