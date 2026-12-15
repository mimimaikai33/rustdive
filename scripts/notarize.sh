#!/usr/bin/env bash
# Notarisiert Artefakte und stempelt das Ticket hinein.
#
# Drei Dinge, die dieses Skript nicht dem Zufall ueberlaesst:
#
#   1. notarytool nimmt kein .app an. Es nimmt .zip, .dmg und .pkg. Ein Bundle
#      wird deshalb fuer die Einreichung gepackt und danach verworfen. Das
#      Ticket haengt am Bundle, nicht am Zip.
#   2. Gestempelt wird erst nach der Annahme, und zwar am .app UND am .dmg.
#      Ohne Ticket oeffnet Gatekeeper das Bundle nur mit Netz; der Nutzer sieht
#      dann einen Dialog, der nach Schadsoftware klingt.
#   3. spctl ist die Gegenprobe aus Sicht des Systems. Eine Signatur, die
#      codesign fuer gueltig haelt, kann Gatekeeper trotzdem ablehnen.
#
# Es gibt keinen stillen Rueckfall auf "unnotarisiert ausliefern". Ein
# Artefakt ohne Ticket ist kein Release, sondern ein Testballon.
#
# Zugangsdaten liegen im Schluesselbund, niemals im Repo. Einmalig:
#
#   xcrun notarytool store-credentials rustdive-notary \
#     --apple-id "du@example.com" --team-id "ABCDE12345" \
#     --password "app-spezifisches-passwort"
#
# Aufruf:  ./scripts/notarize.sh dist/RustDive.app dist/RustDive-0.0.1.dmg

set -euo pipefail

cd "$(dirname "$0")/.."

PROFILE="${NOTARY_PROFILE:-rustdive-notary}"
CLEANUP=()

aufraeumen() {
  local p
  if [ "${#CLEANUP[@]}" -gt 0 ]; then
    for p in "${CLEANUP[@]}"; do
      [ -n "$p" ] && rm -rf "$p"
    done
  fi
}
trap aufraeumen EXIT

fehler() {
  printf 'Fehler: %s\n' "$*" >&2
  exit 1
}

if [ "$#" -eq 0 ]; then
  cat >&2 <<'EOF'
usage: scripts/notarize.sh <pfad> [<pfad> ...]

  Erlaubt sind .app, .dmg und .pkg. Ein .app wird intern gepackt, weil
  notarytool kein Bundle annimmt.

  Zugangsdaten einmalig in den Schluesselbund legen (nie ins Repo):
    xcrun notarytool store-credentials rustdive-notary \
      --apple-id "du@example.com" --team-id "ABCDE12345" \
      --password "app-spezifisches-passwort"
EOF
  exit 64
fi

# Vorpruefung. notarytool lehnt ohne diese vier Eigenschaften ab, und zwar
# erst nach dem Hochladen. Das ist die schlechteste Stelle zum Scheitern.
pruefe_signatur() {
  local pfad="$1" detail

  [ -e "$pfad" ] || fehler "nicht gefunden: $pfad"

  case "$pfad" in
    *.app | *.dmg | *.pkg) ;;
    *) fehler "unbekannter Typ: $pfad (nur .app, .dmg, .pkg)" ;;
  esac

  detail="$(codesign -dv --verbose=4 "$pfad" 2>&1 || true)"

  if printf '%s' "$detail" | grep -q 'Signature=adhoc'; then
    fehler "$pfad ist ad-hoc signiert. Ad-hoc haengt an keinem Aussteller und laesst sich deshalb nicht notarisieren."
  fi

  if ! printf '%s' "$detail" | grep -q '^Authority=Developer ID'; then
    fehler "$pfad haengt an keiner Developer-ID-Kette (gefunden: $(printf '%s' "$detail" | grep '^Authority=' | head -1 | sed 's/^Authority=//' || echo 'nichts'))"
  fi

  if ! printf '%s' "$detail" | grep -q 'flags=.*runtime'; then
    fehler "$pfad hat keine gehaertete Laufzeit. Signiere mit --options runtime, sonst lehnt notarytool ab."
  fi

  if ! printf '%s' "$detail" | grep -q '^Timestamp='; then
    fehler "$pfad hat keinen sicheren Zeitstempel. Signiere mit --timestamp, sonst verfaellt die Signatur und die Einreichung wird abgelehnt."
  fi
}

# Ein Feld aus der JSON-Ausgabe von notarytool. Die Ausgabe ist eingerueckt,
# Schluessel und Wert stehen aber in derselben Zeile.
feld() {
  local json="$1" name="$2"
  printf '%s' "$json" \
    | grep -m1 "\"$name\"" \
    | sed 's/.*:[[:space:]]*"\([^"]*\)".*/\1/'
}

einreichen() {
  local pfad="$1" ziel="$1" tmp="" aus rc id status

  if [ "${pfad##*.}" = "app" ]; then
    tmp="$(mktemp -d "${TMPDIR:-/tmp}/rustdive-notary.XXXXXX")"
    CLEANUP+=("$tmp")
    ziel="$tmp/$(basename "$pfad" .app).zip"
    ditto -c -k --keepParent "$pfad" "$ziel"
  fi

  echo "== einreichen: $pfad"

  set +e
  aus="$(xcrun notarytool submit "$ziel" --keychain-profile "$PROFILE" --wait --output-format json 2>&1)"
  rc=$?
  set -e

  # Der haeufigste Fehlschlag ist nicht die Notarisierung, sondern ein fehlendes
  # oder altes Profil. Dafuer gibt es eine eigene Meldung, sonst sucht der
  # naechste Mensch im falschen Log.
  if printf '%s' "$aus" | grep -qi 'No Keychain password item\|No credentials\|401'; then
    printf '%s\n' "$aus" >&2
    fehler "Profil '$PROFILE' fehlt oder passt nicht. Einmalig anlegen:
  xcrun notarytool store-credentials $PROFILE --apple-id \"...\" --team-id \"...\" --password \"...\"
Das Passwort ist ein app-spezifisches Passwort, nicht das Apple-ID-Passwort."
  fi

  id="$(feld "$aus" id)"
  status="$(feld "$aus" status)"

  if [ -z "$status" ]; then
    printf '%s\n' "$aus" >&2
    fehler "keine Antwort von notarytool (Rueckgabewert $rc)."
  fi

  if [ "$status" != "Accepted" ]; then
    printf '%s\n' "$aus" >&2
    [ -n "$id" ] && xcrun notarytool log "$id" --keychain-profile "$PROFILE" >&2 || true
    fehler "$pfad nicht angenommen (Status: $status)."
  fi

  if [ "$rc" -ne 0 ]; then
    fehler "notarytool meldet Accepted, endet aber mit Rueckgabewert $rc. Nicht weiter."
  fi

  echo "  angenommen ${id:+($id)}"
}

stempeln() {
  local pfad="$1" aus

  echo "== stempeln: $pfad"
  if ! aus="$(xcrun stapler staple "$pfad" 2>&1)"; then
    printf '%s\n' "$aus" | sed 's/^/  /' >&2
    fehler "$pfad konnte nicht gestempelt werden."
  fi
  printf '%s\n' "$aus" | sed 's/^/  /'

  if ! aus="$(xcrun stapler validate "$pfad" 2>&1)"; then
    printf '%s\n' "$aus" | sed 's/^/  /' >&2
    fehler "$pfad hat nach dem Stempeln kein gueltiges Ticket."
  fi
}

gatekeeper() {
  local pfad="$1" typ aus

  case "$pfad" in
    *.app) typ="exec" ;;
    *) typ="install" ;;
  esac

  echo "== Gegenprobe: Gatekeeper ($typ)"

  if aus="$(spctl -a -vvv -t "$typ" "$pfad" 2>&1)"; then
    printf '%s\n' "$aus" | sed 's/^/  /'
    return 0
  fi

  # Ein .dmg wird von aelteren Systemen nicht ueber '-t install' bewertet,
  # sondern ueber den Primaer-Signatur-Kontext. Beides ist dieselbe Frage.
  if [ "$typ" = "install" ]; then
    if aus="$(spctl -a -vvv -t open --context context:primary-signature "$pfad" 2>&1)"; then
      printf '%s\n' "$aus" | sed 's/^/  /'
      return 0
    fi
  fi

  printf '%s\n' "$aus" | sed 's/^/  /' >&2
  fehler "Gatekeeper lehnt $pfad ab."
}

for artefakt in "$@"; do
  pruefe_signatur "$artefakt"
  einreichen "$artefakt"
  stempeln "$artefakt"
  gatekeeper "$artefakt"
  echo
done

echo "Fertig. Alle Artefakte sind notarisiert, gestempelt und von Gatekeeper"
echo "akzeptiert. Das ersetzt keine Freigabe: Bedienungshilfen und"
echo "Bildschirmaufnahme erteilt weiterhin nur der Mensch, im Dialog."
