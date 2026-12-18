"""signxline SDK smoke kit, Python client: the JWT grant and userinfo through
the docusign-esign SDK (MIT), run as a test client against signxline.

Prints one final line, `SMOKE python PASS` or `SMOKE python FAIL <reason>`.
It never prints a token or a key.
"""

import json
import os
import sys

from docusign_esign import ApiClient

LANG = "python"
OAUTH_HOST = "account-d.docusign.com"
KEY_FILE = "/state/jwt/jwt.key"


def finish(result, code):
    print(f"SMOKE {LANG} {result}", flush=True)
    sys.exit(code)


def describe(e):
    """The HTTP status and the OAuth `error` code of a failed call, or the
    exception's type; never the response body as a whole."""
    status = getattr(e, "status", None) or "-"
    what = None
    body = getattr(e, "body", None)
    if body:
        try:
            what = json.loads(body).get("error")
        except Exception:
            what = None
    return f"HTTP {status} {what or type(e).__name__}"


def env(name):
    value = os.environ.get(name)
    if not value:
        finish(f"FAIL {name} is not set", 1)
    return value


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
    finish("PASS", 0)


if __name__ == "__main__":
    try:
        main()
    except Exception as e:  # SystemExit is not an Exception: finish() passes through.
        finish(f"FAIL unexpected {type(e).__name__}", 1)
