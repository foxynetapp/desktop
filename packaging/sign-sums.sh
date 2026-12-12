#!/usr/bin/env bash
# Signs a release's SHA256SUMS for the updater: writes SHA256SUMS.minisig in minisign's Ed25519 format (legacy, unhashed:
# `minisign -Vm SHA256SUMS -P <public key>` verifies it), with the release tag as the trusted comment, so a signed list
# can't be passed off as another release's. OpenSSL 3 only.
#   FOXY_UPDATE_KEY=<PEM Ed25519 private key> sign-sums.sh <SHA256SUMS> <tag>
# The key id is the first 8 bytes of SHA-256 of the public key; the app embeds the matching public key.
set -euo pipefail
sums=$1 tag=$2
: "${FOXY_UPDATE_KEY:?FOXY_UPDATE_KEY is not set}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
(umask 077; printf '%s\n' "$FOXY_UPDATE_KEY" > "$tmp/key.pem")
openssl pkey -in "$tmp/key.pem" -pubout -outform DER | tail -c 32 > "$tmp/pk"
openssl dgst -sha256 -binary "$tmp/pk" | head -c 8 > "$tmp/id"
openssl pkeyutl -sign -inkey "$tmp/key.pem" -rawin -in "$sums" -out "$tmp/sig"
trusted="foxy-desktop $tag"
{ cat "$tmp/sig"; printf '%s' "$trusted"; } > "$tmp/global"
openssl pkeyutl -sign -inkey "$tmp/key.pem" -rawin -in "$tmp/global" -out "$tmp/gsig"
{
    echo "untrusted comment: signature from the Foxy release key"
    { printf 'Ed'; cat "$tmp/id" "$tmp/sig"; } | base64 -w0; echo
    echo "trusted comment: $trusted"
    base64 -w0 < "$tmp/gsig"; echo
} > "$sums.minisig"
