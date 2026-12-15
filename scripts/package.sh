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

# Die Identitaet. Ohne Signatur gibt es keine stabilen Berechtigungen, und ohne
# Berechtigungen ist das Bundle nutzlos. Deshalb wird hier NICHT auf Ad-hoc
# ausgewichen — der cdhash aendert sich bei jedem Build, und die Freigaben
# waeren nach jedem Bauen weg.
#
# Ein Entwicklerkonto ist dafuer aber nicht noetig. Ein selbstsigniertes
# Zertifikat ("rustdive-dev") bindet das Designated Requirement genauso an ein
# Zertifikat statt an einen Hash. Es beglaubigt nichts gegenueber Apple — was
# hier auch niemand braucht: TCC fragt nach der Identitaet, nicht nach dem
# Siegel. Bis zum 1.2.2027 steht echter Developer ID davor; danach, und auf
# jedem fremden Rechner von Anfang an, greift der lokale Weg.
#
# Ein veroeffentlichtes selbstsigniertes Zertifikat gibt es nicht: es entsteht
# hier auf diesem Rechner und bleibt in diesem Schluesselbund. Wer es
# mitliefert, liefert einen Schluessel mit, mit dem jeder ein Binary signieren
# kann, das auf fremden Macs bestehende Freigaben erbt.
IDENTITY_KIND="entwickler"
IDENTITY="${IDENTITY:-$(security find-identity -v -p codesigning 2>/dev/null \
  | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)}"

if [ -z "$IDENTITY" ]; then
  IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null \
    | sed -n 's/.*"\(rustdive-dev\)"/\1/p' | head -1)"
  IDENTITY_KIND="lokal"
fi

echo "RustDive $VERSION"
echo "Identitaet: ${IDENTITY:-noch keine}"

echo "== bauen =="
cargo build --release --bin rustdive --bin rustdive-app

# Erst hier, weil dev-sign.sh ein fertiges Binary zum Signieren erwartet und
# beim Anlegen des Zertifikats genau das tut. Der Umweg ueber ein fremdes
# Binary ist Absicht: die Zertifikatserzeugung soll an einer Stelle stehen,
# nicht zweimal verschieden.
if [ -z "$IDENTITY" ]; then
  echo "== zertifikat =="
  echo "  Kein Developer ID im Schluesselbund. Lege ein lokales an."
  bash scripts/dev-sign.sh target/release/rustdive-app
  IDENTITY_KIND="lokal"
  IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null \
    | sed -n 's/.*"\(rustdive-dev\)"/\1/p' | head -1)"
fi

if [ -z "$IDENTITY" ]; then
  echo "Fehler: keine Signatur-Identitaet, auch keine selbstsignierte." >&2
  echo "Ohne sie hat das Bundle keine Identitaet und damit keine Freigaben." >&2
  exit 1
fi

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
  # Ein Zeitstempel kommt von Apple und beglaubigt, WANN signiert wurde. Fuer
  # Developer ID ist er wichtig: nach Ablauf des Zertifikats bleibt die
  # Signatur damit gueltig. Fuer ein selbstsigniertes Zertifikat ist er
  # sinnlos — der Zeitstempel-Dienst stellt fuer eine unbekannte Kette keinen
  # aus, und die Anfrage kostet nur Zeit. Deshalb nur im Entwicklerfall.
  if [ "$IDENTITY_KIND" = "lokal" ]; then
    codesign --force --options runtime --timestamp=none --sign "$IDENTITY" "$path"
    return 0
  fi
  # Der Zeitstempel braucht Netz. Fehlt er, ist die Signatur weiter gueltig,
  # sie verfaellt nur spaeter — deshalb Rueckfall statt Abbruch. Jeder andere
  # Fehler bricht ab: ein stiller Fehlschlag beim Signieren faellt sonst erst
  # beim Nutzer auf, als fehlende Freigabe.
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
#
# Mit selbstsigniertem Zertifikat traegt das Archiv den Namen "lokal" und ist
# nicht zum Weitergeben gedacht: die Signatur ist auf DIESEM Rechner
# vertrauenswuerdig, auf einem fremden erbt sie nichts. Wer sie weitergibt,
# verteilt ein Bundle, das bei jedem Empfaenger nach fremder Signatur aussieht.
mkdir -p dist
if [ "$IDENTITY_KIND" = "lokal" ]; then
  ZIP="dist/RustDive-$VERSION-lokal.zip"
else
  ZIP="dist/RustDive-$VERSION.zip"
fi
rm -f "$ZIP"
ditto -c -k --keepParent "$APP" "$ZIP" 2>/dev/null
echo "  $ZIP"

echo
echo "Fertig."
if [ "$IDENTITY_KIND" = "lokal" ]; then
  echo "Signiert mit dem lokalen Zertifikat, nicht mit Developer ID."
  echo "  Auf diesem Rechner genuegt das: die Freigaben halten ueber Rebuilds."
  echo "  Zum Weitergeben ist dieses Bundle nicht gedacht."
  echo
fi
echo "Starten:   open -a \"$INSTALL_DIR/RustDive.app\""
echo "Pruefen:   \"$INSTALL_DIR/RustDive.app/Contents/MacOS/rustdive-cli\" doctor"
echo
echo "Beim ersten Start fragt macOS nach Bedienungshilfen. Das laesst sich"
echo "nicht vorwegnehmen — die Freigabe erteilt nur der Mensch, im Dialog."
