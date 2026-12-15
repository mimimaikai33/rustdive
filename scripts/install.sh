#!/usr/bin/env bash
# Holt RustDive, prueft es und legt es ab.
#
# Warum ein Skript und kein Doppelklick:
#
# macOS entscheidet beim ersten Start, ob es ein Programm ausfuehren darf,
# und zwar anhand des Quarantaene-Attributs. Ein Browser setzt es, curl nicht.
# Ein per curl geholtes Bundle hat also gar kein Urteil zu bestehen — es
# startet ohne Dialog. Genau das ist der einzige Weg zu einem ersten Start,
# der nichts kostet, solange nicht notarisiert werden kann.
#
# Und weil etwas Ungeprueftes zu starten genau der Weg ist, den Schadsoftware
# nimmt, wird hier vorher geprueft, was pruefbar ist:
#
#   1. sha256 gegen die SHA256SUMS derselben Veroeffentlichung
#   2. codesign --verify --deep --strict (Signatur intakt, nichts nachtraeglich
#      veraendert)
#   3. TeamIdentifier 63X96LFZ6Z (es ist UNSERE Signatur und nicht irgendeine)
#
# Was hier NICHT steht, ist `spctl`. Das Werkzeug heisst "Gatekeeper-Assessment"
# und antwortet fuer ein nicht notarisiertes Bundle immer mit "rejected" —
# unabhaengig davon, ob die Signatur stimmt. Es als Tor einzusetzen hiesse,
# jede Installation scheitern zu lassen; es als Warnung zu behandeln erzieht
# dazu, Warnungen zu ignorieren. Beides ist schlechter als es weglassen.
#
# Ebenso fehlt `xattr -d com.apple.quarantine`. Wer das Quarantaene-Attribut
# entfernt, hat nicht geprueft, sondern nur die Pruefung abgeschaltet. Findet
# dieses Skript das Attribut auf seiner eigenen Datei, bricht es ab und sagt,
# was los ist.
#
# Aufruf:
#
#   curl -fsSLO https://github.com/bemlerlabs/rustdive/releases/download/v0.0.1/install.sh
#   less install.sh        # lesen, nicht ueberspringen
#   sh install.sh
#
# Umgebung:
#   RUSTDIVE_VERSION   Fassung; der Standard unten wird beim Veroeffentlichen
#                      von release.sh eingesetzt
#   RUSTDIVE_DIR       Ziel, Standard ~/Applications
#   RUSTDIVE_REPO      Repository, Standard bemlerlabs/rustdive
#   RUSTDIVE_FILE      statt Netz: ein lokales Zip installieren

set -euo pipefail

VERSION="${RUSTDIVE_VERSION:-0.0.1}"
REPO="${RUSTDIVE_REPO:-bemlerlabs/rustdive}"
DIR="${RUSTDIVE_DIR:-$HOME/Applications}"
TEAM="${RUSTDIVE_TEAM:-63X96LFZ6Z}"
LOCAL_ZIP="${RUSTDIVE_FILE:-}"

# Absolut machen, BEVOR das Skript in sein Arbeitsverzeichnis wechselt. Sonst
# zeigt ein relativer Pfad nach dem Wechsel woandershin und die Pruefung
# scheitert an einer Datei, die es sehr wohl gibt.
if [ -n "$LOCAL_ZIP" ]; then
  LOCAL_ZIP="$(cd "$(dirname "$LOCAL_ZIP")" 2>/dev/null && pwd)/$(basename "$LOCAL_ZIP")"
fi

say() { printf '%s\n' "$*"; }
die() { printf '\nFehler: %s\n' "$*" >&2; exit 1; }

# ---------------------------------------------------------------- Umgebung

[ "$(id -u)" = "0" ] && die "Nicht mit sudo. Das Ziel liegt im Benutzerordner."

[ "$(uname -s)" = "Darwin" ] || die "RustDive ist ein macOS-Programm."

ARCH="$(uname -m)"
if [ "$ARCH" != "arm64" ]; then
  die "Dieses Bundle ist fuer Apple Silicon gebaut, dieser Rechner meldet $ARCH.
Auf Intel-Macs laeuft es nur ueber Rosetta, und die Bedienungshilfen-Zugriffe
sind dort nicht gemessen. Bitte aus dem Quelltext bauen:
  git clone https://github.com/$REPO && cd rustdive && bash scripts/package.sh"
fi

OS_MAJOR="$(sw_vers -productVersion | cut -d. -f1)"
[ "$OS_MAJOR" -ge 13 ] || die "macOS 13 oder neuer noetig, gefunden $(sw_vers -productVersion)."

for t in curl ditto shasum codesign mktemp; do
  command -v "$t" > /dev/null || die "$t fehlt."
done

WORK="$(mktemp -d "${TMPDIR:-/tmp}/rustdive-install.XXXXXX")"
cleanup() { rm -rf "$WORK"; }
trap cleanup EXIT

say "RustDive $VERSION"
say "Ziel: $DIR"

# ---------------------------------------------------------------- Holen

cd "$WORK"

if [ -n "$LOCAL_ZIP" ]; then
  say "== Quelle: $LOCAL_ZIP =="
  [ -f "$LOCAL_ZIP" ] || die "$LOCAL_ZIP gibt es nicht."
  ZIPNAME="$(basename "$LOCAL_ZIP")"
  cp "$LOCAL_ZIP" "./$ZIPNAME"
  # Liegt neben der Datei eine Pruefsummenliste, wird sie benutzt. Dann prueft
  # auch der Weg ohne Netz, statt sich auf "ist ja lokal" zu verlassen.
  [ -f "$(dirname "$LOCAL_ZIP")/SHA256SUMS" ] \
    && cp "$(dirname "$LOCAL_ZIP")/SHA256SUMS" ./SHA256SUMS
else
  BASE="${RUSTDIVE_BASE:-https://github.com/$REPO/releases/download/v$VERSION}"
  say "== Quelle: $BASE =="
  LOCAL_BASE=0
  if [ -n "${RUSTDIVE_BASE:-}" ]; then
    LOCAL_BASE=1
    say "  HINWEIS: Die Quelle wurde gesetzt (RUSTDIVE_BASE), es ist nicht GitHub."
    say "  Die Pruefsummen- und Signaturpruefung laeuft trotzdem vollstaendig."
  fi

  # Nur https, hoechstens zwei Umleitungen, und nach jeder Umleitung wird das
  # Ziel geprueft. GitHub leitet auf einen Auslieferungs-Host um; alles andere
  # ist ein Grund abzubrechen. Die Ausnahme fuer localhost gibt es nur, wenn
  # die Quelle ausdruecklich gesetzt wurde — fuer Spiegel und fuer den Test.
  # Im Standardfall ausschliesslich https. Nur wenn die Quelle ausdruecklich
  # gesetzt wurde, darf auch http auf localhost — sonst waere der Netzweg hier
  # nicht pruefbar, und ein ungepruefter Weg ist der schlechtere.
  PROTO="=https"
  [ "$LOCAL_BASE" = "1" ] && PROTO="=https,http"

  fetch() {
    local url="$1" out="$2" effective host
    effective="$(curl -fsSL --proto "$PROTO" --max-redirs 2 \
      -w '%{url_effective}' -o "$out" "$url")" || die "Download fehlgeschlagen: $url"
    # Ohne Port: die Pruefung gilt dem Host, nicht dem Anschluss. Sonst
    # scheitert "127.0.0.1:8765" an einem Muster, das "127.0.0.1" heisst.
    host="$(printf '%s' "$effective" | sed -E 's#^https?://([^/:]+).*#\1#')"
    case "$host" in
      github.com|*.githubusercontent.com) ;;
      localhost|127.0.0.1)
        [ "$LOCAL_BASE" = "1" ] || die "Umleitung auf einen lokalen Host: $host"
        ;;
      *) die "Umleitung auf einen fremden Host: $host" ;;
    esac
  }

  fetch "$BASE/SHA256SUMS" ./SHA256SUMS

  # Der Dateiname kommt aus der Pruefsummenliste, nicht aus einer Vermutung
  # hier im Skript. Sonst laufen Veroeffentlichung und Installer auseinander,
  # und niemand merkt es, bis ein Nutzer es merkt.
  ZIPNAME="$(awk '{print $2}' ./SHA256SUMS | grep -E "^RustDive-${VERSION}.*\.zip$" | head -1)"
  [ -n "$ZIPNAME" ] || die "In SHA256SUMS steht kein Zip fuer $VERSION."

  # Unter dem Namen speichern, den die Pruefsummenliste nennt. Sonst
  # sucht shasum -c eine Datei, die hier anders heisst, und die
  # Pruefung scheitert an einer Umbenennung statt an einem Fehler.
  fetch "$BASE/$ZIPNAME" "./$ZIPNAME"
fi

# ---------------------------------------------------------------- Pruefen

if xattr -p com.apple.quarantine "./$ZIPNAME" > /dev/null 2>&1; then
  die "Das Zip traegt ein Quarantaene-Attribut.

Das heisst: es kam aus einem Browser oder einem anderen Programm, das
Downloads markiert, und nicht aus diesem Skript. Ich entferne die Markierung
nicht — das waere kein Pruefen, sondern das Abschalten der Pruefung.

Zwei Wege:
  a) nochmal mit curl holen (setzt keine Markierung)
  b) im Finder: Doppelklick auf die App, Dialog schliessen,
     Systemeinstellungen > Datenschutz & Sicherheit > \"Dennoch oeffnen\""
fi

if [ -f ./SHA256SUMS ]; then
  say "== Pruefsumme =="
  grep -F "  $ZIPNAME" ./SHA256SUMS > ./one.sum || die "Kein Eintrag fuer $ZIPNAME."
  shasum -a 256 -c ./one.sum > /dev/null || die "Pruefsumme stimmt nicht. Nicht installiert."
  say "  stimmt"
fi

say "== Entpacken =="
ditto -x -k "./$ZIPNAME" "$WORK/x" || die "Entpacken fehlgeschlagen."
APP="$(find "$WORK/x" -maxdepth 1 -name '*.app' | head -1)"
[ -n "$APP" ] || die "Im Zip liegt kein Programm."

say "== Signatur =="
codesign --verify --deep --strict "$APP" 2>/dev/null \
  || die "Die Signatur ist nicht intakt. Nicht installiert."
DETAIL="$(codesign -dv --verbose=4 "$APP" 2>&1)"
GOT_TEAM="$(printf '%s' "$DETAIL" | sed -n 's/^TeamIdentifier=//p')"
[ "$GOT_TEAM" = "$TEAM" ] \
  || die "Signiert von Team '${GOT_TEAM:-niemandem}', erwartet '$TEAM'."
printf '%s' "$DETAIL" | sed -n 's/^Authority=/  von: /p' | head -1
say "  Team: $GOT_TEAM"

# ---------------------------------------------------------------- Ablegen

mkdir -p "$DIR"

if pgrep -f "$DIR/RustDive.app/Contents/MacOS/RustDive" > /dev/null 2>&1; then
  die "RustDive laeuft gerade.

Beenden: in der Menueleiste beenden, oder
  pkill -f \"$DIR/RustDive.app/Contents/MacOS/RustDive\"
Dann dieses Skript nochmal."
fi

say "== Ablegen =="
STAGE="$DIR/.RustDive.app.new"
rm -rf "$STAGE"
ditto --norsrc --noextattr "$APP" "$STAGE"
# Am Zielort nochmal pruefen: ditto kann Attribute verlieren, und dann waere
# die Signatur nach dem Kopieren hin, obwohl sie vorher stimmte.
codesign --verify --strict "$STAGE" 2>/dev/null \
  || { rm -rf "$STAGE"; die "Signatur nach dem Kopieren nicht mehr intakt."; }

if [ -e "$DIR/RustDive.app" ]; then
  rm -rf "$DIR/.RustDive.app.old"
  mv "$DIR/RustDive.app" "$DIR/.RustDive.app.old"
fi
mv "$STAGE" "$DIR/RustDive.app"
rm -rf "$DIR/.RustDive.app.old"
say "  $DIR/RustDive.app"

say ""
say "Fertig."
say ""
say "Starten:   open -a \"$DIR/RustDive.app\""
say "Pruefen:   \"$DIR/RustDive.app/Contents/MacOS/rustdive-cli\" doctor"
say "Befehl:    ln -s \"$DIR/RustDive.app/Contents/MacOS/rustdive-cli\" /usr/local/bin/rustdive"
say ""
say "Beim ersten Start fragt macOS nach Bedienungshilfen und Bildschirmaufnahme."
say "Das laesst sich nicht vorwegnehmen: die Freigabe erteilt nur ein Mensch,"
say "im Dialog, und macOS merkt sich, wer sie erteilt hat — die Signatur."
say "Deshalb bleibt sie bei Updates erhalten, solange die Signatur dieselbe ist."
