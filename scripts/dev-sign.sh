#!/usr/bin/env bash
# Signiert rustdive-Binaries mit einer STABILEN Identitaet.
#
# Warum das wichtig ist:
# macOS bindet TCC-Grants (Bedienungshilfen, Bildschirmaufnahme) an das
# "Designated Requirement" der Signatur. Bei Ad-hoc-Signatur (`codesign -s -`)
# ist das der cdhash des Binaries — er aendert sich bei JEDEM Build, und der
# Nutzer muss die Berechtigung jedes Mal neu erteilen. Mit einer echten
# Zertifikatsidentitaet haengt das DR am Zertifikat und ueberlebt Rebuilds.
#
# Reihenfolge der Praeferenz:
#   1. Developer ID Application (falls im Keychain vorhanden)
#   2. selbstsigniertes Zertifikat "rustdive-dev" (0 EUR, wird hier erzeugt)
#   3. Ad-hoc (TCC-Grant bricht bei jedem Rebuild)
#
# Notarisierung ist hier NICHT enthalten — die braucht ein Apple-Developer-
# Konto und Netzwerk. Fuer lokale Entwicklung ist sie irrelevant: lokal
# gebaute Binaries tragen kein Quarantine-Attribut.
#
# Aufruf:  ./scripts/dev-sign.sh target/release/rustdive

set -euo pipefail

BIN="${1:-}"
if [ -z "$BIN" ] || [ ! -e "$BIN" ]; then
  echo "usage: $0 <binary>" >&2
  exit 64
fi

ENTITLEMENTS="$(dirname "$0")/../fixtures/rustdive.entitlements"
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
  echo "==> Kein Developer ID gefunden. Erzeuge selbstsigniertes Zertifikat 'rustdive-dev' (0 EUR)."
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

  echo "    Hinweis: Beim ersten Signieren fragt macOS einmalig nach Zugriff auf"
  echo "    den Schluessel. 'Immer erlauben' waehlen — danach laeuft es still."
}

IDENTITY="$(pick_identity)"
if [ "$IDENTITY" = "-" ]; then
  create_self_signed
  IDENTITY="rustdive-dev"
fi

echo "==> Signiere $BIN"
echo "    Identitaet: $IDENTITY"
codesign "${SIGN_ARGS[@]}" --sign "$IDENTITY" "$BIN"

echo
echo "==> Designated Requirement (daran haengt der TCC-Grant):"
codesign -d --requirements - "$BIN" 2>&1 | sed 's/^/    /' | tail -3

echo
echo "==> Verifikation:"
codesign --verify --strict --verbose=2 "$BIN" 2>&1 | sed 's/^/    /'

cat <<'EOF'

Wenn das DR oben auf ein Zertifikat verweist (nicht auf "cdhash"), ueberleben
die TCC-Grants einen Rebuild. Genau dafuer ist dieses Skript da.
EOF
