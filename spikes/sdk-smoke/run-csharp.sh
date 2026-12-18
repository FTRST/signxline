#!/usr/bin/env bash
# signxline SDK smoke kit, C# runner: trusts the per-run CA through the
# container's system store, which .NET on Linux reads through OpenSSL (as
# Spike D found), then runs the console program built from csharp/.
source /smoke/common.sh csharp

cp "$CA" /usr/local/share/ca-certificates/signxline-smoke-ca.crt \
  && update-ca-certificates >/dev/null \
  || fail "could not add the CA to the system store"
code="$(curl -sS -o /dev/null -w '%{http_code}' https://account-d.docusign.com/healthz)" \
  || fail "the system store does not trust the CA"
echo "system store: account-d.docusign.com /healthz HTTP $code"

export DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1
step "client: $(cat /deps/SDK_VERSION), dotnet $(dotnet --version)"
exec dotnet /app/SdkSmoke.dll
