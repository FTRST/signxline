#!/usr/bin/env bash
# signxline SDK smoke kit: one-shot set-up in the python image (no network).
# Makes this run's JWT RSA key pair in the state volume: the private key,
# PKCS#1 ("BEGIN RSA PRIVATE KEY", the form Spike D found all four SDKs
# read), for the runners, and its public half for the server. Prints no key.
set -euo pipefail
umask 077

mkdir -p /state/jwt
openssl genrsa -traditional -out /state/jwt/jwt.key 2048 2>/dev/null
openssl rsa -in /state/jwt/jwt.key -pubout -out /state/jwt/jwt.pub 2>/dev/null
echo "setup: JWT RSA key pair written to /state/jwt (2048 bits; keys not printed)"
