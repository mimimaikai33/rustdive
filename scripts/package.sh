#!/usr/bin/env bash
# Baut RustDive.app und legt es ab.
#
# Das Bundle ist keine Verpackung fuer die Oberflaeche, sondern die
# Voraussetzung fuer zwei Messungen, die ohne es nicht zu machen sind:
#
#   1. Apple Speech verlangt NS*UsageDescription aus der Info.plist. Ein
#      Kommandozeilenprogramm wird beim ersten Mikrofonzugriff beendet.
#   2. Die Bedienungshilfen-Freigabe haengt an der Signatur eines Programms.
#      Aus dem Terminal heraus erbt RustDive das Recht des Terminals, und das
#      ist ein anderes Programm — die Latenz der AX-Benachrichtigungen laesst
#      sich so nicht messen.
#
# Zwei Eigenheiten dieses Rechners sind gemessen und bestimmen den Ablauf:
#
#   * Das Projektverzeichnis liegt unter einem File-Provider. Der setzt auf
#     jedes Verzeichnis `com.apple.FinderInfo` und `com.apple.fileprovider`,
#     auch wenn man sie entfernt. codesign bricht daran mit "resource fork,
#     Finder information, or similar detritus not allowed" ab. Deshalb wird in
#     einem temporaeren Verzeichnis gebaut und signiert.
#   * Signiert wird von innen nach aussen. Andersherum bricht codesign ab, weil
#     eine Signatur eine unveraenderte Umgebung voraussetzt.

set -euo pipefail

cd "$(dirname "$0")/.."

VERSION="${VERSION:-$(awk -F'"' '/^version/{print $2; exit}' Cargo.toml)}"
INSTALL_DIR="${INSTALL_DIR:-$HOME/Applications}"

# Die Identitaet. Ohne Entwicklerkonto gibt es keine Signatur und ohne Signatur
# keine stabilen Berechtigungen — deshalb wird hier nicht auf eine
# Ad-hoc-Signatur ausgewichen, sondern abgebrochen.
IDENTITY="${IDENTITY:-$(security find-identity -v -p codesigning 2>/dev/null \
  | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)}"

if [ -z "$IDENTITY" ]; then
  echo "Fehler: keine Developer-ID-Application-Identitaet im Schluesselbund." >&2
  echo "Ohne sie hat das Bundle keine Identitaet und damit keine Freigaben." >&2
  exit 1
fi

echo "RustDive $VERSION"
echo "Identitaet: $IDENTITY"

echo "== bauen =="
cargo build --release --bin rustdive --bin rustdive-app

# Der Sprachhelfer ist Swift und nicht Rust, und das ist eine bewusste Wahl:
# SFSpeechRecognizer liefert ueber einen Delegate und braucht einen laufenden
# Run-Loop. Das in Rust nachzubauen hiesse, den Run-Loop eines fremden
# Frameworks im eigenen Thread zu pumpen — mehr Risiko als Nutzen fuer rund
# hundert Zeilen. Er wird mit demselben Zertifikat signiert wie das Bundle und
# liegt darin, damit ihm dessen Nutzungsbeschreibungen und Freigaben gelten.
mkdir -p target/speech
if command -v swiftc > /dev/null; then
  swiftc -O -o target/speech/rustdive-speech packaging/speech/rustdive-speech.swift
  SPEECH=1
else
  echo "  Hinweis: kein swiftc gefunden, Sprache bleibt draussen."
  SPEECH=0
fi

WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/rustdive.XXXXXX")"
trap 'rm -rf "$WORKDIR"' EXIT
APP="$WORKDIR/RustDive.app"

echo "== zusammenlegen =="
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

# Das Hauptprogramm heisst im Bundle RustDive. Beim Bauen heisst es
# rustdive-app, weil macOS das Dateisystem ohne Gross-/Kleinschreibung fuehrt
# und `RustDive` mit `rustdive` im Zielverzeichnis kollidierte.
install -m 755 target/release/rustdive-app "$APP/Contents/MacOS/RustDive"
# Die Kommandozeile faehrt mit. Sie ist der Weg von aussen, und sie liegt im
# Bundle, damit sie mit derselben Signatur und denselben Freigaben laeuft.
#
# Sie heisst hier `rustdive-cli` und nicht `rustdive`, und das ist kein
# Schoenheitsfehler: macOS fuehrt das Dateisystem ohne Gross-/Kleinschreibung.
# `rustdive` und `RustDive` sind im selben Verzeichnis dieselbe Datei — beim
# ersten Bauversuch hat die Kommandozeile das Hauptprogramm ueberschrieben,
# und das Bundle startete das falsche Programm. Der Name im Bundle ist
# deshalb eindeutig; der Befehl heisst weiter `rustdive`.
install -m 755 target/release/rustdive "$APP/Contents/MacOS/rustdive-cli"
if [ "${SPEECH:-0}" = "1" ]; then
  install -m 755 target/speech/rustdive-speech "$APP/Contents/MacOS/rustdive-speech"
fi

sed "s/@@VERSION@@/$VERSION/g" packaging/Info.plist.in > "$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist" > /dev/null
printf 'APPL????' > "$APP/Contents/PkgInfo"
xattr -cr "$APP" 2>/dev/null || true

sign_one() {
  local path="$1" out
  # Der Zeitstempel kommt von Apple und braucht Netz. Fehlt er, ist die
  # Signatur weiter gueltig, sie verfaellt nur spaeter — deshalb Rueckfall
  # statt Abbruch. Jeder andere Fehler bricht ab: ein stiller Fehlschlag beim
  # Signieren faellt sonst erst beim Nutzer auf, als fehlende Freigabe.
  if out=$(codesign --force --options runtime --timestamp --sign "$IDENTITY" "$path" 2>&1); then
    return 0
  fi
  if printf '%s' "$out" | grep -qi "timestamp"; then
    echo "  (kein Zeitstempel erreichbar, signiere ohne)"
    codesign --force --options runtime --timestamp=none --sign "$IDENTITY" "$path"
    return 0
  fi
  printf '%s\n' "$out" >&2
  return 1
}

echo "== signieren, innen nach aussen =="
sign_one "$APP/Contents/MacOS/rustdive-cli"
[ "${SPEECH:-0}" = "1" ] && sign_one "$APP/Contents/MacOS/rustdive-speech"
sign_one "$APP"

echo "== pruefen =="
codesign --verify --deep --strict "$APP" && echo "  Signatur gueltig"
DETAIL="$(codesign -dv --verbose=4 "$APP" 2>&1)"
echo "  Signatur:    $(printf '%s' "$DETAIL" | sed -n 's/^Authority=//p' | head -1)"
echo "  Kennung:     $(printf '%s' "$DETAIL" | sed -n 's/^Identifier=//p')"
echo "  Team:        $(printf '%s' "$DETAIL" | sed -n 's/^TeamIdentifier=//p')"
echo "  Zeitstempel: $(printf '%s' "$DETAIL" | sed -n 's/^Timestamp=//p')"
echo "  Laufzeit:    $(printf '%s' "$DETAIL" | grep -q 'flags=.*runtime' && echo gehaertet || echo 'nicht gehaertet')"

echo "== ablegen =="
# Ein Programm gehoert nach ~/Applications: ohne Administratorrecht, sichtbar
# im Finder, und der Weg, den jeder andere auf diesem Rechner auch geht.
mkdir -p "$INSTALL_DIR"
rm -rf "$INSTALL_DIR/RustDive.app"
ditto --norsrc --noextattr "$APP" "$INSTALL_DIR/RustDive.app"
if codesign --verify --strict "$INSTALL_DIR/RustDive.app" 2>/dev/null; then
  echo "  $INSTALL_DIR/RustDive.app geprueft"
else
  echo "  Hinweis: Pruefung am Zielort gestoert, Signatur steckt in der Datei."
fi

# Und einmal als Archiv, weil ein Archiv die Signatur unbeschadet uebersteht
# und weil das der Weg ist, den ein anderer Rechner nimmt.
mkdir -p dist
rm -f "dist/RustDive-$VERSION.zip"
ditto -c -k --keepParent "$APP" "dist/RustDive-$VERSION.zip" 2>/dev/null
echo "  dist/RustDive-$VERSION.zip"

echo
echo "Fertig."
echo "Starten:   open -a \"$INSTALL_DIR/RustDive.app\""
echo "Pruefen:   \"$INSTALL_DIR/RustDive.app/Contents/MacOS/rustdive-cli\" doctor"
echo
echo "Beim ersten Start fragt macOS nach Bedienungshilfen. Das laesst sich"
echo "nicht vorwegnehmen — die Freigabe erteilt nur der Mensch, im Dialog."
