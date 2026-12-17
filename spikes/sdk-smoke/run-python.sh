#!/usr/bin/env bash
# signxline SDK smoke kit, Python runner: trusts the per-run CA by appending
# it to certifi's bundle inside this throwaway container (the SDK reads
# certifi, not REQUESTS_CA_BUNDLE or SSL_CERT_FILE; Spike D), then runs
# python/smoke.py.
source /smoke/common.sh python

bundle="$(python -I -c 'import certifi; print(certifi.where())')" || fail "certifi not found"
cat "$CA" >> "$bundle" || fail "could not append the CA to certifi's bundle"
echo "trust: appended $CA to $bundle (inside this container only)"
step "client: $(cat /deps/SDK_VERSION), $(python --version)"
exec python -I /smoke/python/smoke.py
