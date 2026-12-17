# signxline SDK smoke kit: shared start of every runner, sourced inside the
# runner container as `source /smoke/common.sh <name>`. Waits for the
# server's set-up, checks the isolation (as Spike D did), loads this run's
# IDs and checks TLS to both names with curl and the per-run CA.
set -uo pipefail
SMOKE_NAME="$1"
CA=/state/tls/ca.crt

step() { echo; echo "=== $* ==="; }
fail() { echo "SMOKE $SMOKE_NAME FAIL $*"; exit 1; }

step "waiting for the server's set-up"
for _ in $(seq 1 120); do
  [ -f /state/setup-done ] && break
  sleep 1
done
[ -f /state/setup-done ] || fail "the server's set-up did not finish"

step "isolation: both names resolve to the test network, and there is no route off it"
first_addr=""
for name in account-d.docusign.com demo.docusign.net; do
  addr="$(getent hosts "$name" | awk '{print $1; exit}')"
  [ -n "$addr" ] || fail "isolation: $name does not resolve"
  case "$addr" in
    10.*|192.168.*|172.1[6-9].*|172.2[0-9].*|172.3[01].*|fc*|fd*)
      echo "ok: $name -> $addr (a private address)" ;;
    *)
      echo "ISOLATION BROKEN: $name -> $addr is not a private address"
      echo "SMOKE $SMOKE_NAME FAIL isolation: $name resolves outside the test network"
      exit 4 ;;
  esac
  if [ -z "$first_addr" ]; then
    first_addr="$addr"
  elif [ "$addr" != "$first_addr" ]; then
    echo "SMOKE $SMOKE_NAME FAIL isolation: the two names resolve to different addresses"
    exit 4
  fi
done
if curl -sS -m 5 -o /dev/null https://example.com 2>/dev/null; then
  echo "ISOLATION BROKEN: reached example.com"
  echo "SMOKE $SMOKE_NAME FAIL isolation: a host off the test network was reachable"
  exit 4
fi
echo "ok: example.com unreachable from signxline-smoke-net"
# A literal address too, so a DNS failure alone cannot pass this check.
if curl -sS -m 5 -o /dev/null https://1.1.1.1 2>/dev/null; then
  echo "ISOLATION BROKEN: reached 1.1.1.1"
  echo "SMOKE $SMOKE_NAME FAIL isolation: an address off the test network was reachable"
  exit 4
fi
echo "ok: 1.1.1.1 unreachable from signxline-smoke-net"

# This run's IDs (no secrets in this file).
set -a
# shellcheck disable=SC1091
. /state/smoke.env
set +a

step "TLS pre-check: curl --cacert $CA (independent of the SDK)"
for name in account-d.docusign.com demo.docusign.net; do
  code="$(curl -sS --retry 30 --retry-connrefused --retry-delay 1 --cacert "$CA" \
    -o /dev/null -w '%{http_code}' "https://$name/healthz")" \
    || fail "TLS pre-check: no TLS connection to $name"
  echo "$name /healthz: HTTP $code"
  [ "$code" = 200 ] || fail "TLS pre-check: $name /healthz answered HTTP $code"
done
