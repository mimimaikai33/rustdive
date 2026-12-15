#!/usr/bin/env bash
# Notarizes artifacts and staples the ticket into them.
#
# Three things this script does not leave to chance:
#
#   1. notarytool does not accept a .app. It accepts .zip, .dmg and .pkg. A
#      bundle is therefore packed for submission and discarded afterwards.
#      The ticket hangs on the bundle, not on the zip.
#   2. Stapling happens only after acceptance, and on the .app AND on the
#      .dmg. Without a ticket Gatekeeper only opens the bundle with the
#      network; the user then sees a dialog that sounds like malware.
#   3. spctl is the counter-check from the system's point of view. A
#      signature that codesign considers valid can still be rejected by
#      Gatekeeper.
#
# There is no silent fallback to "ship it un-notarized". An artifact without
# a ticket is not a release, it is a test balloon.
#
# Credentials live in the keychain, never in the repo. Once:
#
#   xcrun notarytool store-credentials rustdive-notary \
#     --apple-id "you@example.com" --team-id "ABCDE12345" \
#     --password "app-specific-password"
#
# Usage:  ./scripts/notarize.sh dist/RustDive.app dist/RustDive-0.0.1.dmg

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
  printf 'Error: %s\n' "$*" >&2
  exit 1
}

if [ "$#" -eq 0 ]; then
  cat >&2 <<'EOF'
usage: scripts/notarize.sh <path> [<path> ...]

  Allowed are .app, .dmg and .pkg. A .app is packed internally, because
  notarytool does not accept a bundle.

  Put the credentials in the keychain once (never into the repo):
    xcrun notarytool store-credentials rustdive-notary \
      --apple-id "you@example.com" --team-id "ABCDE12345" \
      --password "app-specific-password"
EOF
  exit 64
fi

# Pre-check. notarytool rejects without these four properties, and it does so
# only after the upload. That is the worst place to fail.
pruefe_signatur() {
  local pfad="$1" detail

  [ -e "$pfad" ] || fehler "not found: $pfad"

  case "$pfad" in
    *.app | *.dmg | *.pkg) ;;
    *) fehler "unknown type: $pfad (only .app, .dmg, .pkg)" ;;
  esac

  detail="$(codesign -dv --verbose=4 "$pfad" 2>&1 || true)"

  if printf '%s' "$detail" | grep -q 'Signature=adhoc'; then
    fehler "$pfad is ad-hoc signed. Ad-hoc hangs on no issuer and therefore cannot be notarized."
  fi

  if ! printf '%s' "$detail" | grep -q '^Authority=Developer ID'; then
    fehler "$pfad hangs on no Developer ID chain (found: $(printf '%s' "$detail" | grep '^Authority=' | head -1 | sed 's/^Authority=//' || echo 'nothing'))"
  fi

  if ! printf '%s' "$detail" | grep -q 'flags=.*runtime'; then
    fehler "$pfad has no hardened runtime. Sign with --options runtime, otherwise notarytool rejects it."
  fi

  if ! printf '%s' "$detail" | grep -q '^Timestamp='; then
    fehler "$pfad has no secure timestamp. Sign with --timestamp, otherwise the signature expires and the submission is rejected."
  fi
}

# One field from notarytool's JSON output. The output is indented, but key and
# value sit on the same line.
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

  echo "== submit: $pfad"

  set +e
  aus="$(xcrun notarytool submit "$ziel" --keychain-profile "$PROFILE" --wait --output-format json 2>&1)"
  rc=$?
  set -e

  # The most common failure is not the notarization but a missing or stale
  # profile. That gets its own message, otherwise the next human searches in
  # the wrong log.
  if printf '%s' "$aus" | grep -qi 'No Keychain password item\|No credentials\|401'; then
    printf '%s\n' "$aus" >&2
    fehler "profile '$PROFILE' is missing or does not fit. Create it once:
  xcrun notarytool store-credentials $PROFILE --apple-id \"...\" --team-id \"...\" --password \"...\"
The password is an app-specific password, not the Apple ID password."
  fi

  id="$(feld "$aus" id)"
  status="$(feld "$aus" status)"

  if [ -z "$status" ]; then
    printf '%s\n' "$aus" >&2
    fehler "no answer from notarytool (exit code $rc)."
  fi

  if [ "$status" != "Accepted" ]; then
    printf '%s\n' "$aus" >&2
    [ -n "$id" ] && xcrun notarytool log "$id" --keychain-profile "$PROFILE" >&2 || true
    fehler "$pfad not accepted (status: $status)."
  fi

  if [ "$rc" -ne 0 ]; then
    fehler "notarytool reports Accepted but exits with code $rc. Stopping here."
  fi

  echo "  accepted ${id:+($id)}"
}

stempeln() {
  local pfad="$1" aus

  echo "== staple: $pfad"
  if ! aus="$(xcrun stapler staple "$pfad" 2>&1)"; then
    printf '%s\n' "$aus" | sed 's/^/  /' >&2
    fehler "$pfad could not be stapled."
  fi
  printf '%s\n' "$aus" | sed 's/^/  /'

  if ! aus="$(xcrun stapler validate "$pfad" 2>&1)"; then
    printf '%s\n' "$aus" | sed 's/^/  /' >&2
    fehler "$pfad has no valid ticket after stapling."
  fi
}

gatekeeper() {
  local pfad="$1" typ aus

  case "$pfad" in
    *.app) typ="exec" ;;
    *) typ="install" ;;
  esac

  echo "== counter-check: Gatekeeper ($typ)"

  if aus="$(spctl -a -vvv -t "$typ" "$pfad" 2>&1)"; then
    printf '%s\n' "$aus" | sed 's/^/  /'
    return 0
  fi

  # A .dmg is not assessed by older systems via '-t install' but via the
  # primary signature context. Both are the same question.
  if [ "$typ" = "install" ]; then
    if aus="$(spctl -a -vvv -t open --context context:primary-signature "$pfad" 2>&1)"; then
      printf '%s\n' "$aus" | sed 's/^/  /'
      return 0
    fi
  fi

  printf '%s\n' "$aus" | sed 's/^/  /' >&2
  fehler "Gatekeeper rejects $pfad."
}

for artefakt in "$@"; do
  pruefe_signatur "$artefakt"
  einreichen "$artefakt"
  stempeln "$artefakt"
  gatekeeper "$artefakt"
  echo
done

echo "Done. All artifacts are notarized, stapled and accepted by Gatekeeper."
echo "That replaces no grant: accessibility and screen recording are still"
echo "granted only by a human, in the dialog."
