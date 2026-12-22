#!/usr/bin/env bash
# signxline SDK smoke kit, code-flow runner: the scripted authorization code
# flow with PKCE, with and without TOTP (codeflow/codeflow.py, Python
# standard library only). It trusts the per-run CA only, in its own code.
# With the argument `handoff` it gets the C# runner's access token instead.
source /smoke/common.sh codeflow

step "client: $(python --version), standard library only"
exec python -I /smoke/codeflow/codeflow.py "$@"
