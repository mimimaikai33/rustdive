#!/usr/bin/env bash
# Fetches RustDive, checks it, and puts it in place.
#
# Why a script and not a double-click:
#
# macOS decides at first launch whether it may run a program, and it decides
# on the quarantine attribute. A browser sets it, curl does not. A bundle
# fetched by curl therefore has no verdict to pass at all - it starts
# without a dialog. That is exactly the only route to a first launch that
# costs nothing, as long as the app cannot be notarized.
#
# And because starting something unchecked is exactly the route malware
# takes, what can be checked is checked here first:
#
#   1. sha256 against the SHA256SUMS of the same release
#   2. codesign --verify --deep --strict (signature intact, nothing changed
#      afterwards)
#   3. TeamIdentifier 63X96LFZ6Z (it is OUR signature and not just any)
#
# What is NOT here is `spctl`. The tool is called "Gatekeeper assessment"
# and answers "rejected" for a non-notarized bundle in every case -
# regardless of whether the signature is good. Using it as a gate would mean
# letting every installation fail; treating it as a warning teaches people
# to ignore warnings. Both are worse than leaving it out.
#
# `xattr -d com.apple.quarantine` is missing for the same reason. Whoever
# removes the quarantine attribute has not verified anything, only switched
# the check off. If this script finds the attribute on its own file, it
# aborts and says what is going on.
#
# Usage:
#
#   curl -fsSLO https://github.com/mimimaikai33/rustdive/releases/latest/download/install.sh
#   less install.sh        # read it, do not skip it
#   sh install.sh
#
# Environment:
#   RUSTDIVE_VERSION   version; the default below is substituted when
#                      release.sh publishes
#   RUSTDIVE_DIR       target, default ~/Applications
#   RUSTDIVE_REPO      repository, default mimimaikai33/rustdive
#   RUSTDIVE_FILE      instead of the network: a local zip to install

set -euo pipefail

VERSION="${RUSTDIVE_VERSION:-0.0.1}"
REPO="${RUSTDIVE_REPO:-mimimaikai33/rustdive}"
DIR="${RUSTDIVE_DIR:-$HOME/Applications}"
TEAM="${RUSTDIVE_TEAM:-63X96LFZ6Z}"
LOCAL_ZIP="${RUSTDIVE_FILE:-}"

# Make it absolute BEFORE the script changes into its working directory.
# Otherwise a relative path points somewhere else after the change and the
# check fails on a file that very much exists.
if [ -n "$LOCAL_ZIP" ]; then
  LOCAL_ZIP="$(cd "$(dirname "$LOCAL_ZIP")" 2>/dev/null && pwd)/$(basename "$LOCAL_ZIP")"
fi

say() { printf '%s\n' "$*"; }
die() { printf '\nError: %s\n' "$*" >&2; exit 1; }

# ---------------------------------------------------------------- Environment

[ "$(id -u)" = "0" ] && die "Not with sudo. The target lives in your user folder."

[ "$(uname -s)" = "Darwin" ] || die "RustDive is a macOS program."

# The architecture is checked at the bundle and not at `uname`: a release can
# be universal, and then it runs on both. See the verify section.
ARCH="$(uname -m)"

OS_MAJOR="$(sw_vers -productVersion | cut -d. -f1)"
[ "$OS_MAJOR" -ge 13 ] || die "macOS 13 or newer required, found $(sw_vers -productVersion)."

for t in curl ditto shasum codesign mktemp lipo; do
  command -v "$t" > /dev/null || die "$t is missing."
done

WORK="$(mktemp -d "${TMPDIR:-/tmp}/rustdive-install.XXXXXX")"
cleanup() { rm -rf "$WORK"; }
trap cleanup EXIT

say "RustDive $VERSION"
say "Target: $DIR"

# ---------------------------------------------------------------- Fetch

cd "$WORK"

if [ -n "$LOCAL_ZIP" ]; then
  say "== Source: $LOCAL_ZIP =="
  [ -f "$LOCAL_ZIP" ] || die "$LOCAL_ZIP does not exist."
  ZIPNAME="$(basename "$LOCAL_ZIP")"
  cp "$LOCAL_ZIP" "./$ZIPNAME"
  # If a checksum list sits next to the file, it is used. That way the
  # offline route checks too, instead of trusting "it is local anyway".
  [ -f "$(dirname "$LOCAL_ZIP")/SHA256SUMS" ] \
    && cp "$(dirname "$LOCAL_ZIP")/SHA256SUMS" ./SHA256SUMS
else
  BASE="${RUSTDIVE_BASE:-https://github.com/$REPO/releases/download/v$VERSION}"
  say "== Source: $BASE =="
  LOCAL_BASE=0
  if [ -n "${RUSTDIVE_BASE:-}" ]; then
    LOCAL_BASE=1
    say "  NOTE: the source was set (RUSTDIVE_BASE); it is not GitHub."
    say "  The checksum and signature checks run in full regardless."
  fi

  # https only, at most two redirects, and the target is checked after every
  # redirect. GitHub redirects to a delivery host; anything else is a reason
  # to abort. The exception for localhost exists only when the source was
  # set explicitly - for mirrors and for the test. In the default case, https
  # only. Only an explicitly set source may also use http on localhost;
  # otherwise the network route here could not be tested, and an untested
  # route is the worse one.
  PROTO="=https"
  [ "$LOCAL_BASE" = "1" ] && PROTO="=https,http"

  fetch() {
    local url="$1" out="$2" effective host
    effective="$(curl -fsSL --proto "$PROTO" --max-redirs 2 \
      -w '%{url_effective}' -o "$out" "$url")" || die "Download failed: $url"
    # Without the port: the check is about the host, not the port. Otherwise
    # "127.0.0.1:8765" fails on a pattern that reads "127.0.0.1".
    host="$(printf '%s' "$effective" | sed -E 's#^https?://([^/:]+).*#\1#')"
    case "$host" in
      github.com|*.githubusercontent.com) ;;
      localhost|127.0.0.1)
        [ "$LOCAL_BASE" = "1" ] || die "Redirect to a local host: $host"
        ;;
      *) die "Redirect to a foreign host: $host" ;;
    esac
  }

  fetch "$BASE/SHA256SUMS" ./SHA256SUMS

  # The file name comes from the checksum list, not from a guess here in the
  # script. Otherwise release and installer drift apart, and nobody notices
  # until a user does.
  ZIPNAME="$(awk '{print $2}' ./SHA256SUMS | grep -E "^RustDive-${VERSION}.*\.zip$" | head -1)"
  [ -n "$ZIPNAME" ] || die "SHA256SUMS has no zip for $VERSION."

  # Save under the name the checksum list mentions. Otherwise shasum -c
  # looks for a file that is called something else here, and the check
  # fails on a rename instead of on a fault.
  fetch "$BASE/$ZIPNAME" "./$ZIPNAME"
fi

# ---------------------------------------------------------------- Verify

if xattr -p com.apple.quarantine "./$ZIPNAME" > /dev/null 2>&1; then
  die "The zip carries a quarantine attribute.

That means: it came from a browser or another program that marks downloads,
and not from this script. I do not remove the marking - that would not be
verifying, it would be switching the check off.

Two ways:
  a) fetch it again with curl (sets no marking)
  b) in the Finder: double-click the app, dismiss the dialog,
     System Settings > Privacy & Security > \"Open Anyway\""
fi

if [ -f ./SHA256SUMS ]; then
  say "== Checksum =="
  grep -F "  $ZIPNAME" ./SHA256SUMS > ./one.sum || die "No entry for $ZIPNAME."
  shasum -a 256 -c ./one.sum > /dev/null || die "Checksum does not match. Not installed."
  say "  matches"
fi

say "== Unpacking =="
ditto -x -k "./$ZIPNAME" "$WORK/x" || die "Unpacking failed."
APP="$(find "$WORK/x" -maxdepth 1 -name '*.app' | head -1)"
[ -n "$APP" ] || die "The zip contains no program."

# What the bundle can run on, not what this machine says it is. A universal
# bundle runs on both; an arm64-only one has nothing to offer an Intel Mac, and
# saying so is the whole point of this check.
say "== Architecture =="
ARCHS="$(lipo -archs "$APP/Contents/MacOS/RustDive" 2>/dev/null)" \
  || die "Cannot read the architectures of the bundle. Not installed."
case " $ARCHS " in
  *" $ARCH "*) say "  $ARCHS" ;;
  *) die "This bundle has no $ARCH slice (it has: $ARCHS).
There is no bundle for this machine. Build it from source:
  git clone https://github.com/$REPO && cd rustdive && bash scripts/package.sh" ;;
esac

say "== Signature =="
codesign --verify --deep --strict "$APP" 2>/dev/null \
  || die "The signature is not intact. Not installed."
DETAIL="$(codesign -dv --verbose=4 "$APP" 2>&1)"
GOT_TEAM="$(printf '%s' "$DETAIL" | sed -n 's/^TeamIdentifier=//p')"
[ "$GOT_TEAM" = "$TEAM" ] \
  || die "Signed by team '${GOT_TEAM:-nobody}', expected '$TEAM'."
printf '%s' "$DETAIL" | sed -n 's/^Authority=/  by: /p' | head -1
say "  Team: $GOT_TEAM"

# ---------------------------------------------------------------- Install

mkdir -p "$DIR"

if pgrep -f "$DIR/RustDive.app/Contents/MacOS/RustDive" > /dev/null 2>&1; then
  die "RustDive is running.

Quit it: quit from the menu bar, or
  pkill -f \"$DIR/RustDive.app/Contents/MacOS/RustDive\"
Then run this script again."
fi

say "== Installing =="
STAGE="$DIR/.RustDive.app.new"
rm -rf "$STAGE"
ditto --norsrc --noextattr "$APP" "$STAGE"
# Check again at the destination: ditto can lose attributes, and then the
# signature would be gone after copying, although it was good before.
codesign --verify --strict "$STAGE" 2>/dev/null \
  || { rm -rf "$STAGE"; die "Signature no longer intact after copying."; }

if [ -e "$DIR/RustDive.app" ]; then
  rm -rf "$DIR/.RustDive.app.old"
  mv "$DIR/RustDive.app" "$DIR/.RustDive.app.old"
fi
mv "$STAGE" "$DIR/RustDive.app"
rm -rf "$DIR/.RustDive.app.old"
say "  $DIR/RustDive.app"

# Print the path the way README shows it: with a tilde, and unquoted unless it
# really contains a space. A stranger copies what is on screen, and a tilde
# inside double quotes would not expand.
REST="${DIR#"$HOME"}"
case "$DIR" in
  "$HOME"/*) case "$REST" in *" "*) SHOWN="$DIR" ;; *) SHOWN="~$REST" ;; esac ;;
  *) SHOWN="$DIR" ;;
esac
q() { case "$1" in *" "*) printf '"%s"' "$1" ;; *) printf '%s' "$1" ;; esac; }
OPEN_CMD="open -a $(q "$SHOWN/RustDive.app")"
CHECK_CMD="$(q "$SHOWN/RustDive.app/Contents/MacOS/rustdive-cli") doctor"

say ""
say "Done."
say ""
say "First launch:  $OPEN_CMD"
say "Check:         $CHECK_CMD"
say ""
say "The command line sits in the bundle as rustdive-cli and does not have to"
say "be on your PATH. Start with open -a rather than from a shell: a"
say "rustdive-cli started from a terminal inherits the terminal's grants, and"
say "typing and speech only work through the service."
say ""
say "On first launch macOS asks for accessibility and screen recording."
say "That cannot be anticipated: only a human grants it, in the dialog,"
say "and macOS remembers who granted it - the signature."
say "That is why it survives updates, as long as the signature stays the same."
