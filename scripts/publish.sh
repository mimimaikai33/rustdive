#!/usr/bin/env bash
# Publishes the project on a GitHub account - and moves it.
#
# Why this script exists: the repository name stands in six files (README,
# CHANGELOG, CONTRIBUTING, install.sh, the issue template, this script). On
# the first move I looked them up by hand. On the second I would have
# forgotten one, and a dead link on a landing page is worse than none at
# all - it looks like a project that is no longer maintained.
#
# The one source is packaging/repository.txt. Everything else is derived
# from it.
#
# Usage:
#   bash scripts/publish.sh                    # takes packaging/repository.txt
#   bash scripts/publish.sh newName/rustdive   # moves and publishes
#
# Prerequisite: `gh auth status` shows the account that may write.

set -euo pipefail
cd "$(dirname "$0")/.."

QUELLE="packaging/repository.txt"
ALT="$(tr -d '[:space:]' < "$QUELLE")"
NEU="${1:-$ALT}"

# --dry-run: everything up to the push, so the move can be looked at first.
TROCKEN=0
if [ "${1:-}" = "--dry-run" ]; then
  TROCKEN=1
  shift || true
  NEU="${1:-$ALT}"
fi
if [ "${1:-}" = "--dry-run" ]; then :; fi

VERSION="$(awk -F'"' '/^version/{print $2; exit}' Cargo.toml)"
TAG="v$VERSION"

say() { printf '%s\n' "$*"; }
die() { printf '\nError: %s\n' "$*" >&2; exit 1; }

case "$NEU" in
  */*) ;;
  *) die "Expected owner/repo, got: $NEU" ;;
esac

[ "$ALT" = "$NEU" ] || say "Move: $ALT -> $NEU"
[ "$TROCKEN" = "1" ] && say "(dry run: nothing is created, pushed or uploaded)"

# ------------------------------------------------------------------ Account
command -v gh > /dev/null || die "gh is missing (brew install gh)."
gh auth status > /dev/null 2>&1 || die "gh is not logged in. First: gh auth login"

KONTO="$(gh api user --jq .login)"
say "Logged in as: $KONTO"

OWNER="${NEU%%/*}"
NAME="${NEU##*/}"
if [ "$KONTO" != "$OWNER" ]; then
  if [ "$TROCKEN" = "1" ]; then
    say "  (dry run: logged in as '$KONTO', target is '$OWNER' - an error in earnest)"
  else
    die "Logged in as '$KONTO', the target demands '$OWNER'. Switch with 'gh auth switch'."
  fi
fi

# ------------------------------------------------------- Release immutability
# Releases are immutable (RELEASE.md, Rollback): a tag is published once and
# never overwritten. Refuse before anything is built, replaced or pushed.
TAG_EXISTS=0
if gh release view "$TAG" --repo "$NEU" > /dev/null 2>&1; then
  TAG_EXISTS=1
fi
if [ "$TAG_EXISTS" = "1" ] && [ "$TROCKEN" != "1" ]; then
  die "Release $TAG already exists at $NEU. Releases are immutable (RELEASE.md, Rollback): raise version in Cargo.toml and cut a new release."
fi

# ------------------------------------------------------------ Replacements
# Every place the name stands in. sed with | as the separator, because the
# name contains a slash.
ersetze() {
  local datei="$1"
  [ -f "$datei" ] || return 0
  if grep -q "$ALT" "$datei"; then
    sed -i '' "s|$ALT|$NEU|g" "$datei"
    say "  $datei"
  fi
}

if [ "$ALT" != "$NEU" ]; then
  say "== Replace names"
  for f in README.md CHANGELOG.md CONTRIBUTING.md scripts/install.sh \
           .github/ISSUE_TEMPLATE/config.yml scripts/publish.sh; do
    ersetze "$f"
  done
  printf '%s\n' "$NEU" > "$QUELLE"
fi

# --------------------------------------------------------------- Artifacts
if [ ! -f "dist/install.sh" ] || [ ! -f "dist/SHA256SUMS" ]; then
  say "== Artifacts missing, building them"
  bash scripts/release.sh
fi

# The installer has the name built in. After a move the old dist/install.sh
# is wrong, even when the files otherwise match.
if ! grep -q "$NEU" dist/install.sh 2>/dev/null; then
  say "== Re-substituting the installer"
  sed "s|^VERSION=\"\${RUSTDIVE_VERSION:-[^}]*}\"$|VERSION=\"\${RUSTDIVE_VERSION:-$VERSION}\"|" \
    scripts/install.sh > dist/install.sh
  chmod +x dist/install.sh
fi

# The artifact names are not guessed here: they come from SHA256SUMS, which is
# the same list the installer uses. A notarized run names the files differently
# from an unnotarized one, and a hardcoded "-unnotarized" would break the day
# notarization starts working — which is exactly the day nobody is watching.
ZIP_ASSET="$(awk '{print $2}' dist/SHA256SUMS | grep -E "^RustDive-$VERSION.*\.zip$" | head -1)"
DMG_ASSET="$(awk '{print $2}' dist/SHA256SUMS | grep -E "^RustDive-$VERSION.*\.dmg$" | head -1)"
[ -n "$ZIP_ASSET" ] || die "SHA256SUMS lists no zip for $VERSION"
[ -n "$DMG_ASSET" ] || die "SHA256SUMS lists no dmg for $VERSION"
say "  zip: $ZIP_ASSET"
say "  dmg: $DMG_ASSET"

for f in "dist/$ZIP_ASSET" "dist/$DMG_ASSET" dist/SHA256SUMS dist/install.sh; do
  [ -f "$f" ] || die "Artifact missing: $f"
done

# ------------------------------------------------------------------ Checks
say "== Before the push"
bash scripts/check.sh > /dev/null || die "The checks are red. Not published."
say "  fmt, clippy and tests green"

if [ -n "$(git status --porcelain)" ]; then
  say ""
  say "  Note: the working tree is not clean. Is that on purpose?"
  git status --short | sed 's/^/    /'
fi

# ---------------------------------------------------------------- Publish
if [ "$TROCKEN" = "1" ]; then
  say ""
  say "Dry run over. Without --dry-run this would have happened:"
  say "  gh repo create $NEU --public --push"
  say "  gh repo edit $NEU --add-topic ... (10 topics)"
  if [ "$TAG_EXISTS" = "1" ]; then
    say "  refused: release $TAG already exists — raise version in Cargo.toml and cut a new release"
  else
    say "  gh release create $TAG with four files (never overwrites an existing tag)"
  fi
  exit 0
fi
if gh repo view "$NEU" > /dev/null 2>&1; then
  say "== Repo exists, push only"
  git remote get-url origin > /dev/null 2>&1 || git remote add origin "https://github.com/$NEU.git"
  git push -u origin main
else
  say "== Create repo"
  gh repo create "$NEU" --public --source=. --remote=origin --push \
    --description "Computer use on your own machine: local, in Rust, no account, no cloud, no API keys. macOS 13+, Apple Silicon and Intel. Apache-2.0."
fi

say "== Topics"
gh repo edit "$NEU" \
  --add-topic rust --add-topic macos --add-topic computer-use \
  --add-topic accessibility --add-topic gui-automation --add-topic local-first \
  --add-topic privacy --add-topic automation --add-topic apple-silicon \
  --add-topic no-cloud > /dev/null

# ------------------------------------------------------------------ Release
say "== Release $TAG"
# The notes come from the section of THIS version, not from a fixed one. The
# awk was pinned to 0.0.1 and would have published the 0.0.1 text as the notes
# of 0.0.3 — a release page that describes another release.
gh release create "$TAG" --repo "$NEU" --title "RustDive $VERSION" \
  --notes-file <(awk -v v="$VERSION" '
      index($0, "## [" v "]") == 1 {f=1; next}
      /^## \[/ {f=0}
      f' CHANGELOG.md) \
  "dist/$ZIP_ASSET" \
  "dist/$DMG_ASSET" \
  dist/install.sh dist/SHA256SUMS

say ""
say "Done: https://github.com/$NEU/releases/tag/$TAG"
say ""
say "The installer has NOT been run against this release yet. Verify:"
say "  T=\$(mktemp -d) && cd \$T && \\"
say "    && curl -fsSLO https://github.com/$NEU/releases/download/$TAG/install.sh \\"
say "    && RUSTDIVE_DIR=\$T/apps sh install.sh"
