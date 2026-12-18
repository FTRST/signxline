#!/usr/bin/env bash
# signxline SDK smoke kit, Java runner: trusts the per-run CA through a
# PKCS12 truststore passed with -Djavax.net.ssl.trustStore (as Spike D
# found), then runs java/Smoke.java, compiled into the image.
source /smoke/common.sh java

TS=/tmp/smoke-truststore.p12
# The store holds only the public CA certificate; its password guards nothing.
TS_PASS=smoke-truststore
keytool -importcert -noprompt -alias signxline-smoke-ca -file "$CA" \
  -keystore "$TS" -storetype PKCS12 -storepass "$TS_PASS" >/dev/null \
  || fail "could not build the truststore"
step "client: $(cat /deps/SDK_VERSION), $(java -version 2>&1 | head -n 1)"
exec java -Djavax.net.ssl.trustStore="$TS" -Djavax.net.ssl.trustStorePassword="$TS_PASS" \
  -Djavax.net.ssl.trustStoreType=PKCS12 -cp '/app/classes:/app/lib/*' Smoke
