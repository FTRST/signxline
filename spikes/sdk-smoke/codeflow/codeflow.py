"""signxline SDK smoke kit: a scripted OAuth authorization code flow client.

Python standard library only. For user A (password only) and user B
(password and TOTP) it runs, against https://account-d.docusign.com with
only this run's CA trusted:

  GET /oauth/auth (PKCE S256), the login form, the TOTP form when asked,
  the consent form when shown, the code read from the redirect's Location
  (never followed) with its `state` checked, POST /oauth/token
  (authorization_code with code_verifier, the client authenticated with
  HTTP Basic, as a key with a client secret must), the refresh_token grant,
  then GET /oauth/userinfo with the new access token.

Prints `SMOKE codeflow-password PASS|FAIL <reason>` and
`SMOKE codeflow-totp PASS|FAIL <reason>`. It prints status codes and
results only: never a password, TOTP code, secret, cookie, code or token.

With the argument `handoff` it runs user A's flow only and writes the access
token to /handoff/access_token, for the C# runner, whose SDK cannot get one
itself (D-0007). It then prints one `HANDOFF` line and no `SMOKE` line.
"""

import base64
import hashlib
import hmac
import http.client
import json
import os
import secrets
import ssl
import struct
import sys
import time
import urllib.parse
from html.parser import HTMLParser

HOST = "account-d.docusign.com"
CA = "/state/tls/ca.crt"
SECRETS = "/state/secrets"
TOKEN_FILE = "/handoff/access_token"


class Failed(Exception):
    """A failed check. Its text is a fixed reason with status codes or OAuth
    error codes only."""


def expect(ok, reason):
    if not ok:
        raise Failed(reason)


def log(text):
    print(text, flush=True)


def b64url(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def read_secret(name):
    with open(os.path.join(SECRETS, name), encoding="utf-8") as f:
        return f.read().strip()


def env(name):
    value = os.environ.get(name)
    if not value:
        raise Failed(f"{name} is not set")
    return value


def error_of(body):
    """The OAuth `error` code of a JSON answer, else '-'."""
    try:
        value = json.loads(body).get("error")
        return value if isinstance(value, str) else "-"
    except Exception:
        return "-"


class Forms(HTMLParser):
    """The forms of a page: action, method, named inputs and buttons."""

    def __init__(self):
        super().__init__()
        self.forms = []
        self._form = None

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag == "form":
            self._form = {"action": a.get("action") or "", "method": (a.get("method") or "get").lower(),
                          "fields": {}, "buttons": []}
            self.forms.append(self._form)
        elif self._form is not None and tag == "input" and a.get("name"):
            self._form["fields"][a["name"]] = a.get("value") or ""
        elif self._form is not None and tag == "button" and a.get("name"):
            self._form["buttons"].append((a["name"], a.get("value") or ""))

    def handle_endtag(self, tag):
        if tag == "form":
            self._form = None


def forms_of(body):
    parser = Forms()
    parser.feed(body.decode("utf-8", "replace"))
    return parser.forms


class Browser:
    """HTTPS to the OAuth host with only this run's CA trusted, and a small
    cookie store (the server's cookies are host-only, Path=/). Redirects are
    never followed."""

    def __init__(self):
        # With a cafile, the default context trusts that CA only.
        self.context = ssl.create_default_context(cafile=CA)
        self.cookies = {}

    def request(self, method, path, form=None, headers=None, send_cookies=True):
        h = dict(headers or {})
        if send_cookies and self.cookies:
            h["Cookie"] = "; ".join(f"{k}={v}" for k, v in self.cookies.items())
        body = None
        if form is not None:
            body = urllib.parse.urlencode(form)
            h["Content-Type"] = "application/x-www-form-urlencoded"
        conn = http.client.HTTPSConnection(HOST, 443, context=self.context, timeout=30)
        try:
            conn.request(method, path, body=body, headers=h)
            res = conn.getresponse()
            data = res.read()
        finally:
            conn.close()
        for value in res.msg.get_all("Set-Cookie") or []:
            self._keep(value)
        return res.status, res.msg, data

    def _keep(self, set_cookie):
        first, *attrs = set_cookie.split(";")
        name, _, value = first.strip().partition("=")
        gone = any(a.strip().lower() == "max-age=0" for a in attrs)
        if gone or not value:
            self.cookies.pop(name, None)
        else:
            self.cookies[name] = value


def totp_now(uri):
    """The RFC 6238 code for now, from an otpauth:// URI: HMAC-SHA1, 30 s and
    6 digits unless the URI says otherwise."""
    p = urllib.parse.urlparse(uri)
    expect(p.scheme == "otpauth" and p.netloc == "totp", "the otpauth URI is not a TOTP URI")
    q = urllib.parse.parse_qs(p.query)
    secret = q.get("secret", [""])[0].upper()
    expect(secret != "", "the otpauth URI has no secret")
    digits = int(q.get("digits", ["6"])[0])
    period = int(q.get("period", ["30"])[0])
    algorithm = {"SHA1": hashlib.sha1, "SHA256": hashlib.sha256, "SHA512": hashlib.sha512}.get(
        q.get("algorithm", ["SHA1"])[0].upper())
    expect(algorithm is not None, "the otpauth URI names an unknown algorithm")
    key = base64.b32decode(secret + "=" * (-len(secret) % 8))
    counter = int(time.time()) // period
    mac = hmac.new(key, struct.pack(">Q", counter), algorithm).digest()
    offset = mac[-1] & 0x0F
    value = (struct.unpack(">I", mac[offset:offset + 4])[0] & 0x7FFFFFFF) % (10 ** digits)
    return str(value).zfill(digits)


def basic_auth(client_id, secret):
    """HTTP Basic with each half form-urlencoded first (RFC 6749 §2.3.1)."""
    raw = f"{urllib.parse.quote_plus(client_id)}:{urllib.parse.quote_plus(secret)}"
    return "Basic " + base64.b64encode(raw.encode("utf-8")).decode("ascii")


def token_request(browser, auth, form):
    status, _, body = browser.request("POST", "/oauth/token", form=form,
                                      headers={"Authorization": auth}, send_cookies=False)
    return status, body


def run_flow(label, run, email, password, otpauth):
    """Runs one user's flow and returns the access token of its refresh."""
    client_id = run["client_id"]
    redirect_uri = run["redirect_uri"]
    b = Browser()

    verifier = b64url(secrets.token_bytes(32))
    challenge = b64url(hashlib.sha256(verifier.encode("ascii")).digest())
    state = b64url(secrets.token_bytes(16))
    query = urllib.parse.urlencode({
        "response_type": "code",
        "client_id": client_id,
        "redirect_uri": redirect_uri,
        "scope": "signature",
        "state": state,
        "code_challenge": challenge,
        "code_challenge_method": "S256",
    })
    status, _, body = b.request("GET", "/oauth/auth?" + query)
    log(f"{label}: GET /oauth/auth -> HTTP {status}")
    expect(status == 200, f"GET /oauth/auth answered HTTP {status}")
    forms = forms_of(body)
    expect(len(forms) == 1 and forms[0]["action"] == "/oauth/login", "no login form")
    fields = dict(forms[0]["fields"])
    fields["email"] = email
    fields["password"] = password
    status, headers, body = b.request("POST", "/oauth/login", form=fields)
    log(f"{label}: POST /oauth/login -> HTTP {status}")

    seen_totp = False
    for _ in range(4):
        if status in (302, 303):
            break
        expect(status == 200, f"HTTP {status} during sign-in")
        forms = forms_of(body)
        expect(len(forms) == 1, "a sign-in page without exactly one form")
        form = forms[0]
        action = form["action"]
        fields = dict(form["fields"])
        if action == "/oauth/login/totp":
            expect(otpauth is not None, "a TOTP form for a user without TOTP")
            fields["code"] = totp_now(otpauth)
            seen_totp = True
        elif action == "/oauth/consent":
            fields["decision"] = "allow"
        elif action == "/oauth/login":
            raise Failed("the login form came back: the sign-in was refused")
        else:
            raise Failed("a form with an unexpected action")
        status, headers, body = b.request("POST", action, form=fields)
        log(f"{label}: POST {action} -> HTTP {status}")
    expect(status in (302, 303), f"no redirect to the client (last HTTP {status})")
    expect(seen_totp == (otpauth is not None),
           "the TOTP step was not asked for" if otpauth else "a TOTP step was asked for")

    location = headers.get("Location") or ""
    target = urllib.parse.urlsplit(location)
    expect(f"{target.scheme}://{target.netloc}{target.path}" == redirect_uri,
           "the redirect does not go to the registered redirect URI")
    params = urllib.parse.parse_qs(target.query)
    if "error" in params:
        # A fixed OAuth error code, never a submitted value.
        raise Failed(f"the redirect carries error={params['error'][0]}")
    expect(params.get("state") == [state], "the redirect's state does not match")
    expect(len(params.get("code", [])) == 1, "the redirect has no code")
    code = params["code"][0]
    log(f"{label}: redirect to the client with a code and the same state (not followed)")

    auth = basic_auth(client_id, run["client_secret"])
    status, body = token_request(b, auth, {
        "grant_type": "authorization_code",
        "code": code,
        "redirect_uri": redirect_uri,
        "code_verifier": verifier,
    })
    log(f"{label}: POST /oauth/token authorization_code -> HTTP {status}")
    expect(status == 200, f"code exchange HTTP {status} {error_of(body)}")
    first = json.loads(body)
    expect(first.get("token_type") == "Bearer", "code exchange: token_type is not Bearer")
    expect(bool(first.get("access_token")) and bool(first.get("refresh_token")),
           "code exchange: no access_token or refresh_token")
    expect(first.get("scope") == "signature", "code exchange: scope is not 'signature'")
    log(f"{label}: code exchange: expires_in {first.get('expires_in')}, scope {first.get('scope')}")

    status, body = token_request(b, auth, {
        "grant_type": "refresh_token",
        "refresh_token": first["refresh_token"],
    })
    log(f"{label}: POST /oauth/token refresh_token -> HTTP {status}")
    expect(status == 200, f"refresh HTTP {status} {error_of(body)}")
    second = json.loads(body)
    expect(bool(second.get("access_token")) and bool(second.get("refresh_token")),
           "refresh: no access_token or refresh_token")
    expect(second["refresh_token"] != first["refresh_token"], "refresh: the refresh token was not rotated")

    status, _, body = b.request("GET", "/oauth/userinfo",
                                headers={"Authorization": "Bearer " + second["access_token"]},
                                send_cookies=False)
    log(f"{label}: GET /oauth/userinfo -> HTTP {status}")
    expect(status == 200, f"userinfo HTTP {status}")
    info = json.loads(body)
    expect(info.get("sub") == run["user_id"], "userinfo: sub is not the signed-in user")
    accounts = [a.get("account_id") for a in info.get("accounts") or [] if isinstance(a, dict)]
    expect(run["account_id"] in accounts, "userinfo: the seeded account is not listed")
    log(f"{label}: userinfo names the user and {len(accounts)} account(s), the seeded one among them")
    return second["access_token"]


def run_of(user_var):
    return {
        "client_id": env("SMOKE_CLIENT_ID"),
        "redirect_uri": env("SMOKE_REDIRECT_URI"),
        "account_id": env("SMOKE_ACCOUNT_ID"),
        "user_id": env(user_var),
        "client_secret": read_secret("client.secret"),
    }


def handoff():
    try:
        token = run_flow("handoff", run_of("SMOKE_USER_A_ID"), env("SMOKE_USER_A_EMAIL"),
                         read_secret("user-a.password"), None)
        fd = os.open(TOKEN_FILE, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "w", encoding="ascii") as f:
            f.write(token)
    except Failed as e:
        log(f"HANDOFF FAIL {e}")
        return 1
    except Exception as e:
        # The type only: an exception's text could hold a value.
        log(f"HANDOFF FAIL unexpected {type(e).__name__}")
        return 1
    log("HANDOFF ok (an access token was written for the C# runner; not printed)")
    return 0


def main():
    if sys.argv[1:] == ["handoff"]:
        return handoff()
    if sys.argv[1:]:
        log("codeflow.py: unknown argument (known: handoff)")
        return 2
    results = []
    flows = [
        ("codeflow-password", "SMOKE_USER_A_ID", "SMOKE_USER_A_EMAIL", "user-a.password", None),
        ("codeflow-totp", "SMOKE_USER_B_ID", "SMOKE_USER_B_EMAIL", "user-b.password", "user-b.otpauth"),
    ]
    for label, user_var, email_var, password_file, otpauth_file in flows:
        try:
            run = run_of(user_var)
            otpauth = read_secret(otpauth_file) if otpauth_file else None
            run_flow(label, run, env(email_var), read_secret(password_file), otpauth)
            results.append((label, True, "PASS"))
        except Failed as e:
            results.append((label, False, f"FAIL {e}"))
        except Exception as e:
            # The type only: an exception's text could hold a value.
            results.append((label, False, f"FAIL unexpected {type(e).__name__}"))
    for label, _, text in results:
        log(f"SMOKE {label} {text}")
    return 0 if all(ok for _, ok, _ in results) else 1


if __name__ == "__main__":
    sys.exit(main())
