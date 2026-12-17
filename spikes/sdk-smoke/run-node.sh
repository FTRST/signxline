#!/usr/bin/env bash
# signxline SDK smoke kit, Node runner: trusts the per-run CA through
# NODE_EXTRA_CA_CERTS (as Spike D found), then runs node/smoke.js.
source /smoke/common.sh node

export NODE_EXTRA_CA_CERTS="$CA"
export NODE_PATH=/deps/node_modules
step "client: $(cat /deps/SDK_VERSION), node $(node --version)"
exec node /smoke/node/smoke.js
