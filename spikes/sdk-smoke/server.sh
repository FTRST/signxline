#!/usr/bin/env bash
# signxline SDK smoke kit: the server container's entry point. Builds this
# run's state in the `state` volume (TLS certificates from `dev certs`, the
# master key, the configuration, the SQLite database, the seed, user B's
# TOTP, a client secret and the JWT public key), then runs `signxline serve`.
# Secrets go to files in /state/secrets only, never to the log. Everything
# here is removed with the volume (`docker volume rm`, run.sh's cleanup).
set -euo pipefail
umask 077

S=/state
CONFIG="$S/signxline.yaml"
OAUTH_HOST=account-d.docusign.com
REST_HOST=demo.docusign.net
REDIRECT_URI=http://localhost:3000/callback

step() { echo "== server set-up: $* =="; }
sx() { signxline --config "$CONFIG" "$@"; }
new_id() { cat /proc/sys/kernel/random/uuid; }
# 24 random bytes, base64url without padding: 32 characters.
new_password() { head -c 24 /dev/urandom | base64 | tr '+/' '-_' | tr -d '=\n'; }

cd "$S"
rm -f "$S/setup-done"
if [ ! -f "$S/jwt/jwt.pub" ]; then
  echo "server set-up: $S/jwt/jwt.pub is missing; the setup container must run first"
  exit 2
fi

step "binary: $(signxline version); $(ldd --version | head -1)"

step "TLS: a throwaway CA and a certificate for $OAUTH_HOST and $REST_HOST"
signxline dev certs --name "$OAUTH_HOST" --name "$REST_HOST" --out "$S/tls"

step "master key"
signxline keys generate-master > "$S/master.key"

step "configuration"
mkdir -p "$S/blobs"
cat > "$CONFIG" <<YAML
# signxline SDK smoke kit: per-run configuration (written by server.sh).
server:
  listen: 0.0.0.0:443
  metrics_listen: 127.0.0.1:9090
  mode: prod
  tls:
    cert_file: $S/tls/tls.crt
    key_file: $S/tls/tls.key
store:
  url: sqlite://signxline.db?mode=rwc
blobs:
  kind: disk
  path: $S/blobs
crypto:
  master_key_file: $S/master.key
log:
  format: pretty
  level: info
hosts:
  oauth: [$OAUTH_HOST]
  rest: [$REST_HOST]
YAML

step "migrate"
sx migrate

ACCOUNT_ID=$(new_id)
USER_A_ID=$(new_id)
USER_B_ID=$(new_id)
KEY_ID=$(new_id)
USER_A_EMAIL=user-a@example.test
USER_B_EMAIL=user-b@example.test
mkdir -p "$S/secrets"
new_password > "$S/secrets/user-a.password"
new_password > "$S/secrets/user-b.password"

step "seed: one account, users A and B, one integration key, both users' consent (D-0008)"
cat > "$S/seed.yaml" <<YAML
accounts:
  - id: $ACCOUNT_ID
    name: Smoke Co
users:
  - id: $USER_A_ID
    email: $USER_A_EMAIL
    name: Smoke User A
    password: "$(cat "$S/secrets/user-a.password")"
  - id: $USER_B_ID
    email: $USER_B_EMAIL
    name: Smoke User B
    password: "$(cat "$S/secrets/user-b.password")"
memberships:
  - user: $USER_A_ID
    account: $ACCOUNT_ID
    default: true
    role: admin
  - user: $USER_B_ID
    account: $ACCOUNT_ID
    default: true
    role: sender
integration_keys:
  - id: $KEY_ID
    account: $ACCOUNT_ID
    name: Smoke App
    redirect_uris:
      - $REDIRECT_URI
    scopes: [signature, impersonation]
consents:
  - user: $USER_A_ID
    key: $KEY_ID
    scopes: [signature, impersonation]
  - user: $USER_B_ID
    key: $KEY_ID
    scopes: [signature, impersonation]
YAML
sx seed "$S/seed.yaml"
rm -f "$S/seed.yaml"

step "TOTP for user B (the otpauth URI goes to a file, not the log)"
sx user totp enable --user "$USER_B_ID" > "$S/secrets/user-b.otpauth"
[ -s "$S/secrets/user-b.otpauth" ] || { echo "server set-up: no otpauth URI"; exit 2; }

step "client secret (to a file, not the log)"
sx integration-key secret add --key "$KEY_ID" > "$S/secrets/client-secret.out"
sed -n 's/^secret: //p' "$S/secrets/client-secret.out" > "$S/secrets/client.secret"
rm -f "$S/secrets/client-secret.out"
[ -s "$S/secrets/client.secret" ] || { echo "server set-up: no client secret"; exit 2; }

step "JWT RSA public key (prints its kid)"
sx integration-key rsa add --key "$KEY_ID" --pem "$S/jwt/jwt.pub"

# IDs and names only; the secrets stay in /state/secrets.
cat > "$S/smoke.env" <<ENV
SMOKE_ACCOUNT_ID=$ACCOUNT_ID
SMOKE_USER_A_ID=$USER_A_ID
SMOKE_USER_A_EMAIL=$USER_A_EMAIL
SMOKE_USER_B_ID=$USER_B_ID
SMOKE_USER_B_EMAIL=$USER_B_EMAIL
SMOKE_CLIENT_ID=$KEY_ID
SMOKE_REDIRECT_URI=$REDIRECT_URI
ENV

touch "$S/setup-done"
step "serve --role api on 0.0.0.0:443 (TLS)"
exec signxline --config "$CONFIG" serve --role api
