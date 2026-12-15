#!/usr/bin/env bash
# Schneidet ein Release aus einem Tag.
#
# Die Reihenfolge ist nicht beliebig. package.sh baut und signiert, notarize.sh
# stempelt, und erst danach entsteht das Zip neu. Das Zip aus package.sh wird
# vor der Notarisierung gelegt und traegt deshalb kein Ticket. Es wird hier
# ueberschrieben, nicht mitgeliefert.
#
# Gebaut wird nichts doppelt: dieser Aufruf baut nicht selbst, er ruft
# package.sh mit einem anderen Zielverzeichnis auf. Waehrend eines Release
# bleibt ~/Applications unberuehrt.
#
# Was dieses Skript NICHT tut: taggen, hochladen, veroeffentlichen. Ein Skript,
# das ein Release veroeffentlicht, veroeffentlicht ein Release, wenn man es
# versehentlich zweimal startet.
#
# Aufruf:  ./scripts/release.sh            (Version aus Cargo.toml, Tag optional)
#          TAG=v0.0.1 ./scripts/release.sh

set -euo pipefail

cd "$(dirname "$0")/.."

fehler() {
  printf 'Fehler: %s\n' "$*" >&2
  exit 1
}

# Wird an notarize.sh weitergereicht, das den Namen selbst auswertet.
export NOTARY_PROFILE="${NOTARY_PROFILE:-rustdive-notary}"
VERSION="${VERSION:-$(awk -F'"' '/^version/{print $2; exit}' Cargo.toml)}"
[ -n "$VERSION" ] || fehler "keine Version in Cargo.toml gefunden."

# Der Tag ist die Absicht, die Version die Wahrheit. Weichen sie ab, ist einer
# von beiden falsch und das Release waere unter falschem Namen unterwegs.
TAG="${TAG:-$(git describe --tags --exact-match 2>/dev/null || true)}"
if [ -n "$TAG" ]; then
  if [ "${TAG#v}" != "$VERSION" ]; then
    fehler "Tag $TAG und Cargo.toml ($VERSION) widersprechen sich."
  fi
  echo "Tag:     $TAG"
else
  echo "Hinweis: kein Tag gesetzt, es gilt allein Cargo.toml ($VERSION)."
fi

echo "Version: $VERSION"

for werkzeug in xcrun hdiutil ditto shasum codesign swiftc; do
  command -v "$werkzeug" > /dev/null || fehler "$werkzeug fehlt."
done

IDENTITY="${IDENTITY:-$(security find-identity -v -p codesigning 2>/dev/null \
  | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)}"
[ -n "$IDENTITY" ] || fehler "keine Developer-ID-Application-Identitaet im Schluesselbund."

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/rustdive-release.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT

echo
echo "== bauen, signieren, ablegen (Ziel: $STAGE)"
INSTALL_DIR="$STAGE" VERSION="$VERSION" ./scripts/package.sh

APP="$STAGE/RustDive.app"
[ -d "$APP" ] || fehler "package.sh hat kein Bundle abgelegt: $APP"

echo
echo "== Datentraegerimage"
mkdir -p "$STAGE/dmg"
ditto --norsrc --noextattr "$APP" "$STAGE/dmg/RustDive.app"
# Der Verweis ist die halbe Installation: ohne ihn muss der Nutzer das Bundle
# von Hand nach /Applications ziehen und dabei die Signatur nicht beschaedigen.
ln -s /Applications "$STAGE/dmg/Applications"

mkdir -p dist
DMG="dist/RustDive-$VERSION.dmg"
rm -f "$DMG"
hdiutil create -volname "RustDive" -srcfolder "$STAGE/dmg" -fs HFS+ \
  -format UDZO -ov "$DMG" > /dev/null
# Das Image selbst wird signiert. Ein unsigniertes .dmg laesst sich zwar
# einreichen, Gatekeeper bewertet dann aber nur das Bundle darin.
codesign --force --timestamp --sign "$IDENTITY" "$DMG"
echo "  $DMG"

echo
echo "== notarisieren und stempeln"
./scripts/notarize.sh "$APP" "$DMG"

echo
echo "== Zip neu legen (nach dem Stempeln)"
ZIP="dist/RustDive-$VERSION.zip"
rm -f "$ZIP"
ditto -c -k --keepParent "$APP" "$ZIP"
echo "  $ZIP"

echo
echo "== Pruefsummen"
( cd dist && shasum -a 256 "RustDive-$VERSION.dmg" "RustDive-$VERSION.zip" > SHA256SUMS )
cat dist/SHA256SUMS | sed 's/^/  /'

echo
echo "Fertig. Drei Dateien gehoeren an das Release:"
echo "  dist/RustDive-$VERSION.dmg"
echo "  dist/RustDive-$VERSION.zip"
echo "  dist/SHA256SUMS"
echo
echo "Vor dem Veroeffentlichen: das .dmg auf einem fremden Konto herunterladen"
echo "und oeffnen. Ein Artefakt, das nur lokal geprueft wurde, ist ungeprueft."
