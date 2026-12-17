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
cargo build --release --bin rustdive --bin rustdive-app --bin rustdive-ui --bin rustdive-menubar --bin rustdive-icon --bin rustdive-speaking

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
    --bin rustdive --bin rustdive-app --bin rustdive-ui --bin rustdive-menubar --bin rustdive-icon --bin rustdive-speaking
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

# The speech helper is a Rust binary. It is built with the workspace and
# linked only against system frameworks, so it needs no Swift toolchain.
mkdir -p target/speech
SPEECH=0
if [ -f target/release/rustdive-speaking ]; then
  cp target/release/rustdive-speaking target/speech/rustdive-speech
  SPEECH=1
  SPEECH_BIN="target/speech/rustdive-speech"
  if [ "$UNIVERSAL" = "1" ]; then
    lipo -create -output target/speech/rustdive-speech \
      target/release/rustdive-speaking target/x86_64-apple-darwin/release/rustdive-speaking
  fi
else
  echo "  Note: rustdive-speaking was not built, speech stays out."
fi

WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/rustdive.XXXXXX")"
trap 'rm -rf "$WORKDIR"' EXIT
APP="$WORKDIR/RustDive.app"

# The icon. Drawn from source on every build by the Rust icon generator: no
# Swift, no iconutil, deterministic PNG output packed into an .icns container.
echo "== icon =="
if [ ! -x target/release/rustdive-icon ]; then
  echo "Error: target/release/rustdive-icon is missing." >&2
  exit 1
fi
target/release/rustdive-icon target/icon
ICON="target/icon/RustDive.icns"
if [ "$UNIVERSAL" = "1" ]; then
  lipo -create -output target/icon/rustdive-icon \
    target/release/rustdive-icon target/x86_64-apple-darwin/release/rustdive-icon
fi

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
install -m 644 crates/rustdive-ui/ui/hud.html "$APP/Contents/Resources/hud.html"
install -m 644 scripts/voice_worker.py "$APP/Contents/Resources/voice_worker.py"
# The name has to be the one the Info.plist carries under CFBundleIconFile,
# without the extension. The Dock, the Finder, the application menu and the
# About panel all resolve the icon through that key.
install -m 644 "$ICON" "$APP/Contents/Resources/RustDive.icns"

# The menu bar is Rust too. It mirrors the service and registers the global
# Carbon hotkeys; it holds no safety decision of its own.
if [ -f target/release/rustdive-menubar ]; then
  platzieren "$APP/Contents/MacOS/rustdive-bar" target/release/rustdive-menubar \
    target/x86_64-apple-darwin/release/rustdive-menubar
else
  echo "  Note: rustdive-menubar was not built, the menu bar stays out."
fi

sed "s/@@VERSION@@/$VERSION/g" packaging/Info.plist.in > "$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist" > /dev/null
printf 'APPL????' > "$APP/Contents/PkgInfo"
xattr -cr "$APP" 2>/dev/null || true

# Hardened runtime needs the audio-input and speech entitlements, or macOS
# denies the microphone silently and never shows the dialog.
ENTITLEMENTS="packaging/RustDive.entitlements"
sign_one() {
  local path="$1" out
  # A timestamp comes from Apple and vouches for WHEN something was signed.
  # For a Developer ID it matters: after the certificate expires the
  # signature stays valid because of it. For a self-signed certificate it is
  # pointless - the timestamp service issues none for an unknown chain, and
  # the request only costs time. Hence only in the developer case.
  if [ "$IDENTITY_KIND" = "local" ]; then
    codesign --force --options runtime --timestamp=none --entitlements "$ENTITLEMENTS" --sign "$IDENTITY" "$path"
    return 0
  fi
  # The timestamp needs the network. If it is missing the signature stays
  # valid, it only expires later - hence a fallback instead of an abort. Any
  # other error aborts: a silent signing failure otherwise only shows up at
  # the user, as a missing grant.
  if out=$(codesign --force --options runtime --timestamp --entitlements "$ENTITLEMENTS" --sign "$IDENTITY" "$path" 2>&1); then
    return 0
  fi
  if printf '%s' "$out" | grep -qi "timestamp"; then
    echo "  (no timestamp reachable, signing without)"
    codesign --force --options runtime --timestamp=none --entitlements "$ENTITLEMENTS" --sign "$IDENTITY" "$path"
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

# One installation, not two.
#
# The other conventional place for a user application is the system one, and a
# copy that stayed there would be launched by Spotlight, the Dock or a stale
# login item while this one is the version the person thinks they run. Two
# bundles are two identities, two permission grants and two services - the
# window refuses a second instance of itself, but nothing inside an app can see
# its twin. So the build removes it, and says which one it removed.
# Only when installing into one of the two conventional places. A staging
# directory (release.sh builds into a temporary one) is not an installation,
# and a release must never delete the copy the person is using.
if [ "$INSTALL_DIR" = "$HOME/Applications" ] || [ "$INSTALL_DIR" = "/Applications" ]; then
  if [ "$INSTALL_DIR" = "$HOME/Applications" ]; then OTHER="/Applications"; else OTHER="$HOME/Applications"; fi
  if [ -d "$OTHER/RustDive.app" ]; then
    rm -rf "$OTHER/RustDive.app"
    echo "  removed the other copy: $OTHER/RustDive.app"
  fi
fi

# Builds in a scratch directory are not installations; they are leftovers from
# a measurement. Named here so a `package.sh` run does not pile them up either.
for stray in "${TMPDIR:-/tmp}"/rustdive-dist/RustDive.app "${TMPDIR:-/tmp}"/rd-*/RustDive.app; do
  if [ -d "$stray" ] && [ "$(dirname "$(dirname "$(dirname "$stray")")")" != "$INSTALL_DIR" ]; then
    rm -rf "$(dirname "$stray")"
    echo "  removed a scratch build: $(dirname "$stray")"
  fi
done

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
