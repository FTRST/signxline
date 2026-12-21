#!/usr/bin/env bash
# signxline SDK smoke kit (Plan 1.2, Task 17; Plan 1.3, Task 14): host wrapper, plain Docker
# CLI only (no Compose). Builds the runner images, makes this run's internal
# network and state volume, starts signxline on that network, runs each
# runner, saves every log, removes the container, network and volume again
# (also on failure) and prints a summary of the SMOKE lines.
#
# Usage: bash spikes/sdk-smoke/run.sh [node|python|java|csharp|codeflow ...]
#   (no argument: all five). First: cargo build -p signxline.
# Environment: DOCKER (default docker), SMOKE_LOGS (default
#   ${TMPDIR:-/tmp}/signxline-sdk-smoke), SIGNXLINE_BIN (default
#   target/debug/signxline of this repository).
# Exit: 0 only for a full run in which node, python, java and both code
#   flows PASS, csharp is EXPECTED-REFUSAL invalid_grant (D-0007) and
#   csharp-envelopes PASS;
#   1 when a runner did not meet that; 2 when the kit could not run;
#   3 for a run of only some runners that all met it (not a full result).
set -uo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DOCKER="${DOCKER:-docker}"
logs="${SMOKE_LOGS:-${TMPDIR:-/tmp}/signxline-sdk-smoke}"
all=(node python java csharp codeflow)

NET=signxline-smoke-net
VOL=signxline-smoke-state
# Holds only the access token of the code flow for the C# runner.
HANDOFF=signxline-smoke-handoff
SERVER=signxline-smoke-server
PYTHON_IMAGE=docker.io/library/python:3.12
SERVER_IMAGE=docker.io/library/maven:3-eclipse-temurin-17

if [ "$#" -eq 0 ]; then
  runners=("${all[@]}")
else
  runners=("$@")
fi
for r in "${runners[@]}"; do
  case " ${all[*]} " in
    *" $r "*) ;;
    *) echo "run.sh: unknown runner '$r' (known: ${all[*]})" >&2; exit 2 ;;
  esac
done

bin="${SIGNXLINE_BIN:-$here/../../target/debug/signxline}"
if [ ! -f "$bin" ] || [ ! -x "$bin" ]; then
  echo "run.sh: $bin is missing; run 'cargo build -p signxline' first (or set SIGNXLINE_BIN)" >&2
  exit 2
fi
bin="$(cd "$(dirname "$bin")" && pwd)/$(basename "$bin")"

mkdir -p "$logs" || { echo "run.sh: cannot create $logs" >&2; exit 2; }
for name in build setup server cleanup csharp-token "${all[@]}"; do
  rm -f "$logs/$name.log"
done

# The image each runner uses: its own, or the python image for codeflow.
image_of() {
  case "$1" in
    codeflow) echo "$PYTHON_IMAGE" ;;
    *) echo "signxline-smoke-$1" ;;
  esac
}

# Removes every container, the network and the volumes of this kit. Safe to
# run when none of them exists. Its output goes to cleanup.log.
remove_all() {
  local r
  "$DOCKER" rm -f "$SERVER" signxline-smoke-setup signxline-smoke-csharp-token
  for r in "${all[@]}"; do
    "$DOCKER" rm -f "signxline-smoke-$r"
  done
  "$DOCKER" network rm "$NET"
  "$DOCKER" volume rm "$VOL"
  "$DOCKER" volume rm "$HANDOFF"
}

cleanup() {
  "$DOCKER" logs "$SERVER" > "$logs/server.log" 2>&1 || true
  remove_all >> "$logs/cleanup.log" 2>&1
  if "$DOCKER" volume inspect "$VOL" > /dev/null 2>&1 \
     || "$DOCKER" volume inspect "$HANDOFF" > /dev/null 2>&1 \
     || "$DOCKER" network inspect "$NET" > /dev/null 2>&1; then
    echo "run.sh: cleanup left $NET, $VOL or $HANDOFF behind; see $logs/cleanup.log and remove them by hand" >&2
  fi
}

# Runs one runner in its own throwaway container on the test network, with
# the state volume and the kit read-only. The C# runner also gets the token
# volume, read-only.
run_runner() {
  local r="$1" extra=()
  [ "$r" != csharp ] || extra=(-v "$HANDOFF:/handoff:ro")
  "$DOCKER" run --rm --init --name "signxline-smoke-$r" \
    --network "$NET" \
    -v "$VOL:/state:ro" \
    -v "$here:/smoke:ro" \
    ${extra[@]+"${extra[@]}"} \
    --entrypoint bash \
    "$(image_of "$r")" "/smoke/run-$r.sh"
}

# Gets the C# runner's access token with the plain-HTTP code flow (D-0007
# refuses the C# SDK's own JWT grant) into the token volume, which only this
# container may write. When it fails the whole run fails.
run_csharp_token() {
  "$DOCKER" run --rm --init --name signxline-smoke-csharp-token \
    --network "$NET" \
    -v "$VOL:/state:ro" \
    -v "$here:/smoke:ro" \
    -v "$HANDOFF:/handoff" \
    --entrypoint bash \
    "$PYTHON_IMAGE" /smoke/run-codeflow.sh handoff
}

# The runner images the named runners need (codeflow uses the python image).
build=()
for r in "${runners[@]}"; do
  [ "$r" = codeflow ] || build+=("$r")
done
if [ "${#build[@]}" -gt 0 ]; then
  echo "run.sh: building ${build[*]} (needs the internet; log: $logs/build.log)"
  for r in "${build[@]}"; do
    if ! "$DOCKER" build -t "signxline-smoke-$r" -f "$here/Dockerfile.$r" "$here" >> "$logs/build.log" 2>&1; then
      echo "run.sh: the $r image build failed; see $logs/build.log" >&2
      exit 2
    fi
  done
fi

# The setup and server images are pulled here too, so a run never reaches
# the internet after this point, whichever runners were named.
for img in "$PYTHON_IMAGE" "$SERVER_IMAGE"; do
  if ! "$DOCKER" image inspect "$img" >/dev/null 2>&1 \
     && ! "$DOCKER" pull "$img" >> "$logs/build.log" 2>&1; then
    echo "run.sh: could not pull $img; see $logs/build.log" >&2
    exit 2
  fi
done

# A fresh start: nothing left from an earlier run.
remove_all > "$logs/cleanup.log" 2>&1
trap cleanup EXIT
trap 'exit 130' INT TERM

if ! "$DOCKER" network create --internal "$NET" >> "$logs/cleanup.log" 2>&1 \
   || ! "$DOCKER" volume create "$VOL" >> "$logs/cleanup.log" 2>&1 \
   || ! "$DOCKER" volume create "$HANDOFF" >> "$logs/cleanup.log" 2>&1; then
  echo "run.sh: could not create $NET, $VOL or $HANDOFF; see $logs/cleanup.log" >&2
  exit 2
fi

echo "run.sh: setup: this run's JWT RSA key pair (log: $logs/setup.log)"
if ! "$DOCKER" run --rm --init --name signxline-smoke-setup --network none \
     -v "$VOL:/state" -v "$here:/smoke:ro" --entrypoint bash \
     "$PYTHON_IMAGE" /smoke/setup-keys.sh > "$logs/setup.log" 2>&1 < /dev/null; then
  echo "run.sh: setup failed; see $logs/setup.log" >&2
  exit 2
fi

echo "run.sh: starting signxline (log: $logs/server.log, written at the end)"
if ! "$DOCKER" run -d --init --name "$SERVER" \
     --network "$NET" \
     --network-alias account-d.docusign.com \
     --network-alias demo.docusign.net \
     -v "$VOL:/state" \
     -v "$here:/smoke:ro" \
     -v "$bin:/usr/local/bin/signxline:ro" \
     --entrypoint bash \
     "$SERVER_IMAGE" /smoke/server.sh >> "$logs/cleanup.log" 2>&1; then
  echo "run.sh: the server did not start; see $logs/cleanup.log" >&2
  exit 2
fi
ready=0
for _ in $(seq 1 120); do
  if "$DOCKER" exec "$SERVER" test -f /state/setup-done > /dev/null 2>&1; then
    ready=1
    break
  fi
  if [ "$("$DOCKER" inspect -f '{{.State.Running}}' "$SERVER" 2>/dev/null)" != true ]; then
    break
  fi
  sleep 1
done
if [ "$ready" -ne 1 ]; then
  echo "run.sh: the server's set-up did not finish; see $logs/server.log" >&2
  exit 2
fi

# Whether runner $1 met its expectation, from its log $2 and exit code $3.
runner_ok() {
  local r="$1" text
  text="$(tr -d '\r' < "$2" | grep '^SMOKE ' || true)"
  [ "$3" -eq 0 ] || return 1
  if grep -Eq '^SMOKE [^ ]+ (FAIL|UNEXPECTED-PASS)' <<< "$text"; then
    return 1
  fi
  case "$r" in
    node|python|java) grep -qx "SMOKE $r PASS" <<< "$text" ;;
    csharp)
      grep -qx "SMOKE csharp EXPECTED-REFUSAL invalid_grant" <<< "$text" \
        && grep -qx "SMOKE csharp-envelopes PASS" <<< "$text" ;;
    codeflow)
      grep -qx "SMOKE codeflow-password PASS" <<< "$text" \
        && grep -qx "SMOKE codeflow-totp PASS" <<< "$text" ;;
    *) return 1 ;;
  esac
}

summary=()
failed=0
for r in "${runners[@]}"; do
  if [ "$r" = csharp ]; then
    echo "run.sh: an access token for csharp from the code flow (log: $logs/csharp-token.log)"
    if ! run_csharp_token > "$logs/csharp-token.log" 2>&1 < /dev/null; then
      echo "run.sh: no token for csharp; see $logs/csharp-token.log" >&2
      failed=1
    fi
  fi
  echo "run.sh: runner $r (log: $logs/$r.log)"
  run_runner "$r" > "$logs/$r.log" 2>&1 < /dev/null
  rc=$?
  lines="$(tr -d '\r' < "$logs/$r.log" | grep '^SMOKE ' || true)"
  [ -n "$lines" ] || lines="SMOKE $r FAIL no result line (runner exit $rc)"
  summary+=("$lines")
  if ! runner_ok "$r" "$logs/$r.log" "$rc"; then
    failed=1
  fi
done

echo
echo "== SDK smoke summary (logs: $logs) =="
printf '%s\n' "${summary[@]}"
echo "(csharp EXPECTED-REFUSAL is what D-0007 expects; it is never a pass of the C# SDK.)"

if [ "$failed" -ne 0 ]; then
  echo "RESULT: FAIL"
  exit 1
fi
for r in "${all[@]}"; do
  case " ${runners[*]} " in
    *" $r "*) ;;
    *) echo "RESULT: PARTIAL (only ${runners[*]} ran; a full run is needed for a result)"; exit 3 ;;
  esac
done
echo "RESULT: PASS (node, python, java and both code flows PASS; csharp EXPECTED-REFUSAL invalid_grant, its envelope calls PASS)"
exit 0
