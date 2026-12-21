"""signxline SDK smoke kit, Python client: the JWT grant, userinfo and the
envelope calls of Plan 1.3 through the docusign-esign SDK (MIT), run as a test
client against signxline.

Prints one final line, `SMOKE python PASS` or `SMOKE python FAIL <reason>`.
It never prints a token or a key.
"""

import base64
import datetime
import json
import os
import re
import sys

from docusign_esign import (
    ApiClient,
    CustomFields,
    Document,
    Envelope,
    EnvelopeDefinition,
    EnvelopesApi,
    FoldersApi,
    FoldersRequest,
    Recipients,
    Signer,
    TextCustomField,
)

LANG = "python"
OAUTH_HOST = "account-d.docusign.com"
REST_BASE = "https://demo.docusign.net/restapi"
KEY_FILE = "/state/jwt/jwt.key"


def finish(result, code):
    print(f"SMOKE {LANG} {result}", flush=True)
    sys.exit(code)


def describe(e):
    """The HTTP status and the error code of a failed call (OAuth `error` or
    REST `errorCode`), or the exception's type; never the response body as a
    whole."""
    status = getattr(e, "status", None) or "-"
    what = None
    body = getattr(e, "body", None)
    if body:
        try:
            answer = json.loads(body)
            what = answer.get("error") or answer.get("errorCode")
        except Exception:
            what = None
    if not isinstance(what, str) or not re.fullmatch(r"[A-Za-z_]+", what):
        what = None
    return f"HTTP {status} {what or type(e).__name__}"


def env(name):
    value = os.environ.get(name)
    if not value:
        finish(f"FAIL {name} is not set", 1)
    return value


def smoke_pdf():
    """A one-page PDF with an empty page, with a correct cross-reference
    table."""
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << >> >>",
    ]
    size = len(objects) + 1
    pdf = b"%PDF-1.4\n"
    xref = b"xref\n0 %d\n0000000000 65535 f \n" % size
    for number, body in enumerate(objects, 1):
        xref += b"%010d 00000 n \n" % len(pdf)
        pdf += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    trailer = b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (size, len(pdf))
    return pdf + xref + trailer


class CheckFailed(Exception):
    """A failed check of an envelope call; its text is fixed."""


def check(ok, reason):
    if not ok:
        raise CheckFailed(reason)


def has(answer, envelope_id):
    return any(e.envelope_id == envelope_id for e in (answer.envelopes or []))


def envelope_calls(api, account_id):
    """The calls of the Plan 1.3 spec, section 10: a draft with a PDF, sent,
    read, listed, its recipients, documents and custom fields, then to the
    recycle bin and back."""
    envelopes = EnvelopesApi(api)
    folders = FoldersApi(api)
    hour_ago = datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(hours=1)
    from_date = hour_ago.strftime("%Y-%m-%dT%H:%M:%SZ")
    step = "create draft"
    try:
        draft = envelopes.create_envelope(account_id, envelope_definition=EnvelopeDefinition(
            email_subject="SDK smoke",
            status="created",
            documents=[Document(
                document_id="1",
                name="smoke.pdf",
                file_extension="pdf",
                document_base64=base64.b64encode(smoke_pdf()).decode("ascii"),
            )],
            recipients=Recipients(signers=[Signer(
                recipient_id="1", routing_order="1", name="Smoke Signer", email="signer@example.test",
            )]),
            custom_fields=CustomFields(text_custom_fields=[
                TextCustomField(name="smokeRun", value=LANG, show="true"),
            ]),
        ))
        envelope_id = draft.envelope_id
        check(envelope_id, "no envelopeId")
        check(draft.status == "created", "status is not created")
        print("create draft: ok", flush=True)

        step = "send"
        sent = envelopes.update(account_id, envelope_id, envelope=Envelope(status="sent"))
        check(sent.envelope_id == envelope_id, "the answer names another envelope")
        print("send: ok", flush=True)

        step = "get"
        read = envelopes.get_envelope(account_id, envelope_id)
        check(read.envelope_id == envelope_id, "the answer names another envelope")
        check(read.status == "sent", "status is not sent")
        print("get: ok, status sent", flush=True)

        step = "list status changes"
        check(has(envelopes.list_status_changes(account_id, from_date=from_date), envelope_id),
              "the envelope is not listed")
        print("list status changes from a date: ok", flush=True)

        step = "list recipients"
        signers = envelopes.list_recipients(account_id, envelope_id).signers or []
        check(len(signers) == 1 and signers[0].recipient_id == "1", "not the one signer")
        check(signers[0].email == "signer@example.test", "not the email sent")
        check(signers[0].status == "sent", "the signer is not sent")
        print("list recipients: ok", flush=True)

        step = "list documents"
        documents = envelopes.list_documents(account_id, envelope_id).envelope_documents or []
        check(len(documents) == 1 and documents[0].document_id == "1", "not the one document")
        check(documents[0].name == "smoke.pdf", "not the name sent")
        print("list documents: ok", flush=True)

        step = "list custom fields"
        fields = envelopes.list_custom_fields(account_id, envelope_id).text_custom_fields or []
        check(len(fields) == 1 and fields[0].name == "smokeRun" and fields[0].value == LANG,
              "not the one field")
        print("list custom fields: ok", flush=True)

        step = "move to the recycle bin"
        request = FoldersRequest(envelope_ids=[envelope_id])
        check(has(folders.move_envelopes(account_id, "recyclebin", folders_request=request), envelope_id),
              "the answer does not name the envelope")
        check(not has(envelopes.list_status_changes(account_id, from_date=from_date), envelope_id),
              "the envelope is still listed")
        check(has(envelopes.list_status_changes(account_id, folder_ids="recyclebin"), envelope_id),
              "the recycle bin does not list the envelope")
        print("move to the recycle bin: ok", flush=True)

        step = "move back"
        check(has(folders.move_envelopes(account_id, "sentitems", folders_request=request), envelope_id),
              "the answer does not name the envelope")
        check(has(envelopes.list_status_changes(account_id, from_date=from_date), envelope_id),
              "the envelope is not listed again")
        # The bin voids an envelope in process, and a restore leaves it voided (D-0004).
        check(envelopes.get_envelope(account_id, envelope_id).status == "voided", "status is not voided")
        print("move back: ok, voided by the recycle bin (D-0004)", flush=True)
    except CheckFailed as e:
        finish(f"FAIL {step}: {e}", 1)
    except Exception as e:
        finish(f"FAIL {step}: {describe(e)}", 1)


def main():
    client_id = env("SMOKE_CLIENT_ID")
    user_id = env("SMOKE_USER_A_ID")
    account_id = env("SMOKE_ACCOUNT_ID")
    with open(KEY_FILE, "rb") as f:
        key = f.read()

    api = ApiClient()
    api.set_oauth_host_name(OAUTH_HOST)

    try:
        token = api.request_jwt_user_token(
            client_id=client_id,
            user_id=user_id,
            oauth_host_name=OAUTH_HOST,
            private_key_bytes=key,
            expires_in=3600,
            scopes=["signature", "impersonation"],
        )
    except Exception as e:
        finish(f"FAIL jwt grant: {describe(e)}", 1)
    access = getattr(token, "access_token", None)
    if not access:
        finish("FAIL jwt grant: no access_token in the answer", 1)
    print("jwt grant: ok (an access token came back; not printed)", flush=True)

    try:
        info = api.get_user_info(access)
    except Exception as e:
        finish(f"FAIL userinfo: {describe(e)}", 1)
    sub = getattr(info, "sub", None)
    accounts = [getattr(a, "account_id", None) for a in (getattr(info, "accounts", None) or [])]
    if sub != user_id:
        finish("FAIL userinfo: sub is not user A", 1)
    if account_id not in accounts:
        finish("FAIL userinfo: the seeded account is not listed", 1)
    print(f"userinfo: sub is user A; {len(accounts)} account(s), the seeded one among them", flush=True)

    rest = ApiClient(host=REST_BASE)
    rest.set_default_header("Authorization", "Bearer " + access)
    envelope_calls(rest, account_id)
    finish("PASS", 0)


if __name__ == "__main__":
    try:
        main()
    except Exception as e:  # SystemExit is not an Exception: finish() passes through.
        finish(f"FAIL unexpected {type(e).__name__}", 1)
