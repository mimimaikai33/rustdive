#!/usr/bin/env bash
# Builds RustDive.app and puts it in place.
#
# The bundle is not packaging for the UI, it is the precondition for two
# measurements that cannot be made without it:
#
#   1. Apple Speech requires NS*UsageDescription from the Info.plist. A
#      command line program is terminated on the first microphone access.
#   2. The accessibility permission hangs on the signature of a program.
#      From the terminal, RustDive inherits the terminal's grant, and that
#      is a different program - the latency of AX notifications cannot be
#      measured that way.
#
# Two peculiarities of this machine are measured and determine the sequence:
#
#   * The project directory sits under a file provider. It sets
#     `com.apple.FinderInfo` and `com.apple.fileprovider` on every directory,
#     even when you remove them. codesign aborts on it with "resource fork,
#     Finder information, or similar detritus not allowed". That is why the
#     build and the signing happen in a temporary directory.
#   * Signing goes from the inside out. The other way round codesign aborts,
#     because a signature requires an unchanged environment.

set -euo pipefail

cd "$(dirname "$0")/.."

VERSION="${VERSION:-$(awk -F'"' '/^version/{print $2; exit}' Cargo.toml)}"
INSTALL_DIR="${INSTALL_DIR:-$HOME/Applications}"

# The identity. Without a signature there are no stable permissions, and
# without permissions the bundle is useless. That is why this does NOT fall
# back to ad-hoc - the cdhash changes with every build, and the grants would
# be gone after every build.
#
# A developer account is not needed for that, though. A self-signed
# certificate ("rustdive-dev") ties the designated requirement to a
# certificate instead of a hash in exactly the same way. It vouches for
# nothing towards Apple - which nobody here needs: TCC asks for the identity,
# not for the seal. Until 2027-02-01 a real Developer ID stands in front of
# it; after that, and on any foreign machine from the start, the local route
# applies.
#
# A published self-signed certificate does not exist: it is created here on
# this machine and stays in this keychain. Whoever ships it ships a key with
# it, and anyone can use that key to sign a binary that inherits existing
# grants on foreign Macs.
IDENTITY_KIND="entwickler"
IDENTITY="${IDENTITY:-$(security find-identity -v -p codesigning 2>/dev/null \
  | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)}"

if [ -z "$IDENTITY" ]; then
  IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null \
    | sed -n 's/.*"\(rustdive-dev\)"/\1/p' | head -1)"
  IDENTITY_KIND="local"
fi

echo "RustDive $VERSION"
echo "Identity: ${IDENTITY:-none yet}"

echo "== build =="
cargo build --release --bin rustdive --bin rustdive-app --bin rustdive-ui

# A universal binary, if the machine can make one. The Intel standard library
# lives in the rustup toolchain, not in a Homebrew rustc, and cargo finds
# `rustc` through PATH: with /opt/homebrew/bin first the Intel build dies with
# E0463 "can't find crate for core", even when ~/.cargo/bin/cargo is the one
# being called. Putting the rustup shims in front of PATH for this one command
# fixes it at the root instead of guessing at RUSTC.
#
# A missing Intel target is not an error, it is a missing option: then the
# bundle stays arm64-only and says so. Nothing here forces rustup.
UNIVERSAL=0
RUSTUP_BIN="${CARGO_HOME:-$HOME/.cargo}/bin"
if ! command -v rustup > /dev/null; then
  echo "  universal skipped: no rustup, so no x86_64 standard library"
  echo "  the bundle stays arm64 only, which is a working bundle"
elif ! rustup target list --installed 2>/dev/null | grep -qx 'x86_64-apple-darwin'; then
  echo "  universal skipped: x86_64 target not installed"
  echo "  the bundle stays arm64 only, which is a working bundle"
else
  PATH="$RUSTUP_BIN:$PATH" cargo build --release --target x86_64-apple-darwin \
    --bin rustdive --bin rustdive-app --bin rustdive-ui
  UNIVERSAL=1
fi

# Only here, because dev-sign.sh expects a finished binary to sign and does
# exactly that while creating the certificate. The detour through a foreign
# binary is deliberate: certificate creation should live in one place, not
# twice and differently.
if [ -z "$IDENTITY" ]; then
  echo "== certificate =="
  echo "  No Developer ID in the keychain. Creating a local one."
  bash scripts/dev-sign.sh target/release/rustdive-app
  IDENTITY_KIND="local"
  IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null \
    | sed -n 's/.*"\(rustdive-dev\)"/\1/p' | head -1)"
fi

if [ -z "$IDENTITY" ]; then
  echo "Error: no signing identity, not even a self-signed one." >&2
  echo "Without it the bundle has no identity and therefore no grants." >&2
  exit 1
fi

# The speech helper is Swift and not Rust, and that is a deliberate choice:
# SFSpeechRecognizer delivers through a delegate and needs a running run loop.
# Rebuilding that in Rust would mean pumping a foreign framework's run loop in
# your own thread - more risk than gain for around a hundred lines. It is
# signed with the same certificate as the bundle and sits inside it, so that
# its usage descriptions and grants apply.
mkdir -p target/speech
if command -v swiftc > /dev/null; then
  swiftc -O -o target/speech/rustdive-speech-arm64 packaging/speech/rustdive-speech.swift
  SPEECH_BIN="target/speech/rustdive-speech-arm64"
  # The same source, compiled for Intel and merged. A helper that stayed arm64
  # would leave speech switched off on Intel without a word.
  if [ "$UNIVERSAL" = "1" ]; then
    swiftc -O -target x86_64-apple-macos13.0 \
      -o target/speech/rustdive-speech-x86_64 packaging/speech/rustdive-speech.swift
    lipo -create -output target/speech/rustdive-speech \
      target/speech/rustdive-speech-arm64 target/speech/rustdive-speech-x86_64
    SPEECH_BIN="target/speech/rustdive-speech"
  fi
  SPEECH=1
else
  echo "  Note: no swiftc found, speech stays out."
  SPEECH=0
fi

WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/rustdive.XXXXXX")"
trap 'rm -rf "$WORKDIR"' EXIT
APP="$WORKDIR/RustDive.app"

# The icon. Drawn from source on every build, so the repository carries the
# design and not a binary that can drift from it: scripts/make-icon.swift is
# the design, and the same source produces the same .icns.
#
# Unlike the speech helper and the menu bar above, this one does not degrade
# when its tool is missing. Those are programs — their absence is a smaller
# bundle and the build says so in a line. The icon is the bundle's identity:
# the Info.plist names a file, and if that file is not there nothing reports
# it, the Dock simply draws a generic page icon. A build that ships that is
# wrong without a symptom, so it stops here. The Command Line Tools are a
# precondition of this project anyway — the README says so, and release.sh
# refuses to run without swiftc.
if ! command -v swift > /dev/null || ! command -v iconutil > /dev/null; then
  echo "Error: no swift or no iconutil, so no icon." >&2
  echo "       The bundle would claim an icon that is not in it." >&2
  echo "       Install the Command Line Tools: xcode-select --install" >&2
  exit 1
fi
echo "== icon =="
swift scripts/make-icon.swift target/icon
ICON="target/icon/RustDive.icns"

echo "== assemble =="
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

# Place one binary in the bundle: the arm64 slice, merged with the Intel one
# when there is one. The arm64 slice is installed first so that a failing lipo
# cannot leave a hole in the bundle.
platzieren() {
  local ziel="$1" arm="$2" intel="$3"
  install -m 755 "$arm" "$ziel"
  if [ "$UNIVERSAL" = "1" ]; then
    lipo -create -output "$ziel" "$arm" "$intel"
    chmod 755 "$ziel"
  fi
}

# The main program is called RustDive inside the bundle. While building it is
# called rustdive-app, because macOS runs the file system case-insensitively
# and `RustDive` collided with `rustdive` in the target directory.
platzieren "$APP/Contents/MacOS/RustDive" target/release/rustdive-app \
  target/x86_64-apple-darwin/release/rustdive-app
# The command line comes along. It is the route from outside, and it sits in
# the bundle so that it runs with the same signature and the same grants.
#
# It is called `rustdive-cli` here and not `rustdive`, and that is not a
# blemish: macOS runs the file system case-insensitively. `rustdive` and
# `RustDive` are the same file in the same directory - on the first build
# attempt the command line overwrote the main program, and the bundle
# launched the wrong program. That is why the name inside the bundle is
# unambiguous; the command is still called `rustdive`.
platzieren "$APP/Contents/MacOS/rustdive-cli" target/release/rustdive \
  target/x86_64-apple-darwin/release/rustdive
if [ "${SPEECH:-0}" = "1" ]; then
  install -m 755 "$SPEECH_BIN" "$APP/Contents/MacOS/rustdive-speech"
fi

# The window. A second program in the bundle, because a WKWebView needs an
# application object and an event loop of its own, and the service must not own
# one: a service that shows a window is a service that can be closed by a click.
platzieren "$APP/Contents/MacOS/rustdive-ui" target/release/rustdive-ui \
  target/x86_64-apple-darwin/release/rustdive-ui
install -m 644 crates/rustdive-ui/ui/index.html "$APP/Contents/Resources/ui.html"
# The name has to be the one the Info.plist carries under CFBundleIconFile,
# without the extension. The Dock, the Finder, the application menu and the
# About panel all resolve the icon through that key.
install -m 644 "$ICON" "$APP/Contents/Resources/RustDive.icns"

# The menu bar. Swift, because the interaction is three seconds long and SwiftUI
# is already in this bundle for the speech helper. It speaks to the service over
# the socket, so it holds no safety decision of its own.
if command -v swiftc > /dev/null; then
  swiftc -O -parse-as-library -o target/rustdive-bar packaging/menubar/RustDiveBar.swift
  install -m 755 target/rustdive-bar "$APP/Contents/MacOS/rustdive-bar"
else
  echo "  Note: no swiftc, the menu bar stays out."
fi

sed "s/@@VERSION@@/$VERSION/g" packaging/Info.plist.in > "$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist" > /dev/null
printf 'APPL????' > "$APP/Contents/PkgInfo"
xattr -cr "$APP" 2>/dev/null || true

sign_one() {
  local path="$1" out
  # A timestamp comes from Apple and vouches for WHEN something was signed.
  # For a Developer ID it matters: after the certificate expires the
  # signature stays valid because of it. For a self-signed certificate it is
  # pointless - the timestamp service issues none for an unknown chain, and
  # the request only costs time. Hence only in the developer case.
  if [ "$IDENTITY_KIND" = "local" ]; then
    codesign --force --options runtime --timestamp=none --sign "$IDENTITY" "$path"
    return 0
  fi
  # The timestamp needs the network. If it is missing the signature stays
  # valid, it only expires later - hence a fallback instead of an abort. Any
  # other error aborts: a silent signing failure otherwise only shows up at
  # the user, as a missing grant.
  if out=$(codesign --force --options runtime --timestamp --sign "$IDENTITY" "$path" 2>&1); then
    return 0
  fi
  if printf '%s' "$out" | grep -qi "timestamp"; then
    echo "  (no timestamp reachable, signing without)"
    codesign --force --options runtime --timestamp=none --sign "$IDENTITY" "$path"
    return 0
  fi
  printf '%s\n' "$out" >&2
  return 1
}

echo "== sign, inside out =="
sign_one "$APP/Contents/MacOS/rustdive-ui"
[ -f "$APP/Contents/MacOS/rustdive-bar" ] && sign_one "$APP/Contents/MacOS/rustdive-bar"
sign_one "$APP/Contents/MacOS/rustdive-cli"
[ "${SPEECH:-0}" = "1" ] && sign_one "$APP/Contents/MacOS/rustdive-speech"
sign_one "$APP"

echo "== verify =="
codesign --verify --deep --strict "$APP" && echo "  signature valid"

# The icon is the one thing in this bundle that can be wrong without a
# symptom. A name in the Info.plist that matches a missing or half-filled file
# is not an error to any tool: the Dock draws a generic page icon and the About
# panel shows a blank square. So the .icns is unpacked again with Apple's own
# reader, and the ten representations a full set needs are compared by name —
# the names are what iconutil has to find, so a rep that did not survive the
# container shows up here and not on a user's screen.
icon_check() {
  local icns="$1" dir="$2" got want
  if [ ! -f "$icns" ]; then
    echo "Error: $icns is missing, the Dock would draw a generic icon." >&2
    return 1
  fi
  rm -rf "$dir"
  if ! iconutil -c iconset -o "$dir" "$icns" > /dev/null 2>&1; then
    echo "Error: $icns is not an .icns that iconutil can read." >&2
    return 1
  fi
  got="$(ls "$dir" | sort | tr '\n' ' ')"
  want="$(printf '%s\n' icon_16x16.png icon_16x16@2x.png \
    icon_32x32.png icon_32x32@2x.png icon_128x128.png icon_128x128@2x.png \
    icon_256x256.png icon_256x256@2x.png icon_512x512.png \
    icon_512x512@2x.png | sort | tr '\n' ' ')"
  if [ "$got" != "$want" ]; then
    echo "Error: $icns does not carry the ten representations." >&2
    echo "  found: $got" >&2
    echo "  want:  $want" >&2
    return 1
  fi
  echo "10 representations, 16-1024 px, $(stat -f%z "$icns") bytes"
}

ICON_REPORT="$(icon_check "$APP/Contents/Resources/RustDive.icns" \
  "$WORKDIR/icon-check.iconset")" || exit 1
echo "  Icon:        $ICON_REPORT"

DETAIL="$(codesign -dv --verbose=4 "$APP" 2>&1)"
echo "  Archs:       $(lipo -archs "$APP/Contents/MacOS/RustDive")"
echo "  Signature:   $(printf '%s' "$DETAIL" | sed -n 's/^Authority=//p' | head -1)"
echo "  Identifier:  $(printf '%s' "$DETAIL" | sed -n 's/^Identifier=//p')"
echo "  Team:        $(printf '%s' "$DETAIL" | sed -n 's/^TeamIdentifier=//p')"
echo "  Timestamp:   $(printf '%s' "$DETAIL" | sed -n 's/^Timestamp=//p')"
echo "  Runtime:     $(printf '%s' "$DETAIL" | grep -q 'flags=.*runtime' && echo hardened || echo 'not hardened')"

echo "== install =="
# A program belongs in ~/Applications: no admin rights, visible in the
# Finder, and the route everyone else on this machine takes too.
mkdir -p "$INSTALL_DIR"
rm -rf "$INSTALL_DIR/RustDive.app"
ditto --norsrc --noextattr "$APP" "$INSTALL_DIR/RustDive.app"
if codesign --verify --strict "$INSTALL_DIR/RustDive.app" 2>/dev/null; then
  echo "  $INSTALL_DIR/RustDive.app verified"
else
  echo "  Note: verification at the destination was disturbed, the signature is in the file."
fi

# And once as an archive, because an archive survives the copy with its
# signature intact and because that is the route a different machine takes.
#
# With a self-signed certificate the archive carries the name "local" and is
# not meant to be passed on: the signature is trusted on THIS machine, on a
# foreign one it inherits nothing. Whoever passes it on hands out a bundle
# that looks foreign-signed to every recipient.
mkdir -p dist
if [ "$IDENTITY_KIND" = "local" ]; then
  ZIP="dist/RustDive-$VERSION-lokal.zip"
else
  ZIP="dist/RustDive-$VERSION.zip"
fi
rm -f "$ZIP"
ditto -c -k --keepParent "$APP" "$ZIP" 2>/dev/null
echo "  $ZIP"

echo
echo "Done."
if [ "$IDENTITY_KIND" = "local" ]; then
  echo "Signed with the local certificate, not with a Developer ID."
  echo "  That is enough on this machine: the grants survive rebuilds."
  echo "  This bundle is not meant to be passed on."
  echo
fi
if [ "$UNIVERSAL" = "0" ]; then
  echo "Note: arm64 only. The bundle carries no Intel slice and will not"
  echo "start on an Intel Mac."
  echo
fi
echo "Start:     open -a \"$INSTALL_DIR/RustDive.app\""
echo "Check:     \"$INSTALL_DIR/RustDive.app/Contents/MacOS/rustdive-cli\" doctor"
echo
echo "On first launch macOS asks for accessibility. That cannot be"
echo "anticipated - only a human grants it, in the dialog."
