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
# Notarisierung braucht eine aktive Apple-Developer-Mitgliedschaft. Fehlt sie,
# wird NICHT stillschweigend unnotarisiert ausgeliefert: die Artefakte bekommen
# dann "-unnotarized" im Namen. Wer das spaeter wegbenennt, tut es bewusst.
#
# Signiert ist auch ohne Notarisierung. Und nur die Signatur entscheidet ueber
# die Berechtigungen: ein Zertifikat im Schluesselbund haelt TCC-Grants ueber
# Rebuilds hinweg, auch wenn das Gatekeeper-Urteil fehlt.
NOTARIZED=0
if xcrun notarytool history --keychain-profile "$NOTARY_PROFILE" > /dev/null 2>&1; then
  ./scripts/notarize.sh "$APP" "$DMG"
  NOTARIZED=1
else
  echo "  Kein Profil '$NOTARY_PROFILE' im Schluesselbund — es wird NICHT notarisiert."
  echo
  echo "  Was das bedeutet: die App ist signiert und laeuft, aber der erste Start"
  echo "  nach einem Browser-Download wird von Gatekeeper blockiert. Seit macOS 15"
  echo "  hilft kein Rechtsklick mehr; der Weg ist Systemeinstellungen >"
  echo "  Datenschutz & Sicherheit > \"Dennoch oeffnen\"."
  echo
  echo "  Wer per scripts/install.sh holt, hat das Problem nicht: curl setzt kein"
  echo "  Quarantaene-Attribut. Das ist der Grund, aus dem der Installer existiert."
  echo
  echo "  Einloesen kann das nur, wer eine Mitgliedschaft hat:"
  echo "      xcrun notarytool store-credentials $NOTARY_PROFILE \\"
  echo "        --apple-id DEINE@ID --team-id TEAMID --password APP-PASSWORT"
fi

echo
echo "== Zip neu legen (nach dem Stempeln)"
SUFFIX=""
[ "$NOTARIZED" = "0" ] && SUFFIX="-unnotarized"
if [ "$NOTARIZED" = "0" ]; then
  mv "$DMG" "${DMG%.dmg}-unnotarized.dmg"
  DMG="${DMG%.dmg}-unnotarized.dmg"
fi
ZIP="dist/RustDive-$VERSION$SUFFIX.zip"
rm -f "$ZIP"
ditto -c -k --keepParent "$APP" "$ZIP"
echo "  $ZIP"

echo
echo "== Installer"
# Der Installer traegt die Fassung, die er installiert. Sie wird hier
# eingesetzt statt im Skript gepflegt, damit Veroeffentlichung und Installer
# nicht auseinanderlaufen. Passt das Muster nicht mehr, bricht der Lauf ab —
# ein Installer mit der falschen Fassung im Namen holt ein 404 und niemand
# weiss warum.
sed "s/^VERSION=\"\${RUSTDIVE_VERSION:-[^}]*}\"$/VERSION=\"\${RUSTDIVE_VERSION:-$VERSION}\"/" \
  scripts/install.sh > "dist/install.sh"
chmod +x "dist/install.sh"
if ! grep -q "RUSTDIVE_VERSION:-$VERSION}" "dist/install.sh"; then
  echo "Fehler: die Fassung wurde nicht in den Installer eingesetzt." >&2
  exit 1
fi
echo "  dist/install.sh ($VERSION)"

echo
echo "== Pruefsummen"
( cd dist && shasum -a 256 "$(basename "$DMG")" "$(basename "$ZIP")" > SHA256SUMS )
cat dist/SHA256SUMS | sed 's/^/  /'

if [ "$NOTARIZED" = "0" ]; then
  echo
  echo "  HINWEIS: Diese Artefakte sind signiert, aber nicht notarisiert."
  echo "  Sie tragen '-unnotarized' im Namen, damit das niemand uebersieht."
fi

echo
echo "Fertig. Vier Dateien gehoeren an das Release:"
echo "  $DMG"
echo "  $ZIP"
echo "  dist/install.sh"
echo "  dist/SHA256SUMS"
echo
echo "Vor dem Veroeffentlichen: das .dmg auf einem fremden Konto herunterladen"
echo "und oeffnen. Ein Artefakt, das nur lokal geprueft wurde, ist ungeprueft."
