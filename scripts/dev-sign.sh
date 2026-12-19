#!/usr/bin/env bash
# Signs rustdive binaries with a STABLE identity.
#
# Why that matters:
# macOS binds TCC grants (accessibility, screen recording) to the "designated
# requirement" of the signature. With an ad-hoc signature (`codesign -s -`)
# that is the cdhash of the binary - it changes with EVERY build, and the
# user has to grant the permission again every time. With a real certificate
# identity the DR hangs on the certificate and survives rebuilds.
#
# Order of preference:
#   1. Developer ID Application (if present in the keychain)
#   2. self-signed certificate "rustdive-dev" (0 EUR, created here)
#   3. Ad-hoc (the TCC grant breaks on every rebuild)
#
# Notarization is NOT part of this - it needs an Apple Developer account and
# the network. For local development it is irrelevant: locally built binaries
# carry no quarantine attribute.
#
# Usage:  ./scripts/dev-sign.sh target/release/rustdive

set -euo pipefail

BIN="${1:-}"
if [ -z "$BIN" ] || [ ! -e "$BIN" ]; then
  echo "usage: $0 <binary>" >&2
  exit 64
fi

ENTITLEMENTS="$(dirname "$0")/../packaging/RustDive.entitlements"
SIGN_ARGS=(--force --options runtime --timestamp=none)
if [ -f "$ENTITLEMENTS" ]; then
  SIGN_ARGS+=(--entitlements "$ENTITLEMENTS")
fi

pick_identity() {
  local dev_id
  dev_id="$(security find-identity -v -p codesigning 2>/dev/null \
            | grep -m1 'Developer ID Application' \
            | sed -E 's/.*"(.*)"/\1/')"
  if [ -n "${dev_id:-}" ]; then
    echo "$dev_id"
    return
  fi
  if security find-identity -v -p codesigning 2>/dev/null | grep -q '"rustdive-dev"'; then
    echo "rustdive-dev"
    return
  fi
  echo "-"
}

create_self_signed() {
  echo "==> No Developer ID found. Creating a self-signed certificate 'rustdive-dev' (0 EUR)."
  local tmp
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' RETURN

  openssl req -x509 -newkey rsa:2048 -sha256 -days 3650 -nodes \
    -keyout "$tmp/key.pem" -out "$tmp/cert.pem" \
    -subj "/CN=rustdive-dev" \
    -addext "keyUsage=critical,digitalSignature" \
    -addext "extendedKeyUsage=critical,codeSigning" \
    -addext "basicConstraints=critical,CA:false" >/dev/null 2>&1

  openssl pkcs12 -export -inkey "$tmp/key.pem" -in "$tmp/cert.pem" \
    -out "$tmp/id.p12" -passout pass: >/dev/null 2>&1

  security import "$tmp/id.p12" \
    -k "$HOME/Library/Keychains/login.keychain-db" \
    -P "" -T /usr/bin/codesign -A >/dev/null

  echo "    Note: on the first signing macOS asks once for access to the key."
  echo "    Choose 'Always Allow' - after that it runs silently."
}

IDENTITY="$(pick_identity)"
if [ "$IDENTITY" = "-" ]; then
  create_self_signed
  IDENTITY="rustdive-dev"
fi

echo "==> Signing $BIN"
echo "    Identity: $IDENTITY"
codesign "${SIGN_ARGS[@]}" --sign "$IDENTITY" "$BIN"

echo
echo "==> Designated Requirement (the TCC grant hangs on this):"
codesign -d --requirements - "$BIN" 2>&1 | sed 's/^/    /' | tail -3

echo
echo "==> Verification:"
codesign --verify --strict --verbose=2 "$BIN" 2>&1 | sed 's/^/    /'

cat <<'EOF'

If the DR above points at a certificate (not at a "cdhash"), the TCC grants
survive a rebuild. That is exactly what this script is for.
EOF
