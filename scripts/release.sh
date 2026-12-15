#!/usr/bin/env bash
# Cuts a release from a tag.
#
# The order is not arbitrary. package.sh builds and signs, notarize.sh
# staples, and only after that the zip is created again. The zip from
# package.sh is made before notarization and therefore carries no ticket. It
# is overwritten here, not shipped.
#
# Nothing is built twice: this call does not build itself, it calls
# package.sh with a different target directory. During a release
# ~/Applications stays untouched.
#
# What this script does NOT do: tag, upload, publish. A script that publishes
# a release publishes a release when someone starts it twice by accident.
#
# Usage:  ./scripts/release.sh            (version from Cargo.toml, tag optional)
#         TAG=vX.Y.Z ./scripts/release.sh

set -euo pipefail

cd "$(dirname "$0")/.."

# A version bump changes Cargo.toml and thereby Cargo.lock. Locally that is
# invisible — cargo updates the lock while building — but every careful build
# uses `--locked`, and on a runner it fails there instead of here. This
# precondition has been missing twice; the second time it cost a release.
if ! cargo metadata --format-version 1 --locked > /dev/null 2>&1; then
  echo "Error: Cargo.lock does not match Cargo.toml." >&2
  echo "       Run: cargo metadata --format-version 1 > /dev/null, then commit Cargo.lock." >&2
  exit 1
fi

fehler() {
  printf 'Error: %s\n' "$*" >&2
  exit 1
}

# Passed on to notarize.sh, which evaluates the name itself.
export NOTARY_PROFILE="${NOTARY_PROFILE:-rustdive-notary}"
VERSION="${VERSION:-$(awk -F'"' '/^version/{print $2; exit}' Cargo.toml)}"
[ -n "$VERSION" ] || fehler "no version found in Cargo.toml."

# The tag is the intent, the version is the truth. If they differ, one of the
# two is wrong and the release would be on its way under the wrong name.
TAG="${TAG:-$(git describe --tags --exact-match 2>/dev/null || true)}"
if [ -n "$TAG" ]; then
  if [ "${TAG#v}" != "$VERSION" ]; then
    fehler "tag $TAG and Cargo.toml ($VERSION) contradict each other."
  fi
  echo "Tag:     $TAG"
else
  echo "Note: no tag set, Cargo.toml alone counts ($VERSION)."
fi

echo "Version: $VERSION"

for werkzeug in xcrun hdiutil ditto shasum codesign swiftc; do
  command -v "$werkzeug" > /dev/null || fehler "$werkzeug is missing."
done

IDENTITY="${IDENTITY:-$(security find-identity -v -p codesigning 2>/dev/null \
  | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)}"
[ -n "$IDENTITY" ] || fehler "no Developer ID Application identity in the keychain."

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/rustdive-release.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT

echo
echo "== build, sign, install (target: $STAGE)"
INSTALL_DIR="$STAGE" VERSION="$VERSION" ./scripts/package.sh

APP="$STAGE/RustDive.app"
[ -d "$APP" ] || fehler "package.sh installed no bundle: $APP"

echo
echo "== disk image"
mkdir -p "$STAGE/dmg"
ditto --norsrc --noextattr "$APP" "$STAGE/dmg/RustDive.app"
# The link is half the installation: without it the user has to drag the
# bundle to /Applications by hand and not damage the signature doing so.
ln -s /Applications "$STAGE/dmg/Applications"

mkdir -p dist
DMG="dist/RustDive-$VERSION.dmg"
rm -f "$DMG"
hdiutil create -volname "RustDive" -srcfolder "$STAGE/dmg" -fs HFS+ \
  -format UDZO -ov "$DMG" > /dev/null
# The image itself is signed. An unsigned .dmg can be submitted, but
# Gatekeeper then only assesses the bundle inside it.
codesign --force --timestamp --sign "$IDENTITY" "$DMG"
echo "  $DMG"

echo
echo "== notarize and staple"
# Notarization needs an active Apple Developer membership. If it is missing
# this does NOT silently ship un-notarized: the artifacts then carry
# "-unnotarized" in their name. Whoever renames that later does so on
# purpose.
#
# It is signed even without notarization. And only the signature decides on
# the permissions: a certificate in the keychain keeps TCC grants across
# rebuilds, even when the Gatekeeper verdict is missing.
NOTARIZED=0
if xcrun notarytool history --keychain-profile "$NOTARY_PROFILE" > /dev/null 2>&1; then
  ./scripts/notarize.sh "$APP" "$DMG"
  NOTARIZED=1
else
  echo "  No profile '$NOTARY_PROFILE' in the keychain - it is NOT notarized."
  echo
  echo "  What that means: the app is signed and runs, but the first launch"
  echo "  after a browser download is blocked by Gatekeeper. Since macOS 15"
  echo "  a right-click no longer helps; the route is System Settings >"
  echo "  Privacy & Security > \"Open Anyway\"."
  echo
  echo "  Whoever installs through scripts/install.sh does not have the problem:"
  echo "  curl sets no quarantine attribute. That is the reason the installer"
  echo "  exists."
  echo
  echo "  Only someone with a membership can redeem this:"
  echo "      xcrun notarytool store-credentials $NOTARY_PROFILE \\"
  echo "        --apple-id YOUR@ID --team-id TEAMID --password APP-PASSWORD"
fi

echo
echo "== re-create the zip (after stapling)"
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
echo "== installer"
# The installer carries the version it installs. It is substituted here
# instead of maintained in the script, so that release and installer do not
# drift apart. If the pattern no longer matches, the run aborts - an
# installer with the wrong version in its name fetches a 404 and nobody
# knows why.
sed "s/^VERSION=\"\${RUSTDIVE_VERSION:-[^}]*}\"$/VERSION=\"\${RUSTDIVE_VERSION:-$VERSION}\"/" \
  scripts/install.sh > "dist/install.sh"
chmod +x "dist/install.sh"
if ! grep -q "RUSTDIVE_VERSION:-$VERSION}" "dist/install.sh"; then
  echo "Error: the version was not substituted into the installer." >&2
  exit 1
fi
echo "  dist/install.sh ($VERSION)"

echo
echo "== checksums"
( cd dist && shasum -a 256 "$(basename "$DMG")" "$(basename "$ZIP")" > SHA256SUMS )
cat dist/SHA256SUMS | sed 's/^/  /'

if [ "$NOTARIZED" = "0" ]; then
  echo
  echo "  NOTE: these artifacts are signed but not notarized."
  echo "  They carry '-unnotarized' in their name so nobody overlooks it."
fi

echo
echo "Done. Four files belong to the release:"
echo "  $DMG"
echo "  $ZIP"
echo "  dist/install.sh"
echo "  dist/SHA256SUMS"
echo
echo "Before publishing: download the .dmg on a different account"
echo "and open it. An artifact that was only checked locally is unchecked."
