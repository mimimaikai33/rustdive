#!/usr/bin/env bash
# Veroeffentlicht das Projekt auf einem GitHub-Konto — und zieht es um.
#
# Warum es dieses Skript gibt: der Repository-Name steht in sechs Dateien
# (README, CHANGELOG, CONTRIBUTING, install.sh, Issue-Vorlage, diesem Skript).
# Beim ersten Umzug habe ich sie von Hand gesucht. Beim zweiten haette ich eine
# vergessen, und ein toter Link auf einer Startseite ist schlimmer als gar
# keiner — er sieht aus wie ein Projekt, das nicht mehr gepflegt wird.
#
# Die eine Quelle ist packaging/repository.txt. Alles andere wird daraus
# abgeleitet.
#
# Aufruf:
#   bash scripts/publish.sh                    # nimmt packaging/repository.txt
#   bash scripts/publish.sh neuerName/rustdive # zieht um und veroeffentlicht
#
# Voraussetzung: `gh auth status` zeigt das Konto, das schreiben darf.

set -euo pipefail
cd "$(dirname "$0")/.."

QUELLE="packaging/repository.txt"
ALT="$(tr -d '[:space:]' < "$QUELLE")"
NEU="${1:-$ALT}"

# --dry-run: alles bis zum Push, damit man den Umzug vorher ansehen kann.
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
die() { printf '\nFehler: %s\n' "$*" >&2; exit 1; }

case "$NEU" in
  */*) ;;
  *) die "Erwartet wird owner/repo, bekommen: $NEU" ;;
esac

[ "$ALT" = "$NEU" ] || say "Umzug: $ALT -> $NEU"
[ "$TROCKEN" = "1" ] && say "(Trockenlauf: es wird nichts angelegt, gepusht oder hochgeladen)"

# ------------------------------------------------------------------ Konto
command -v gh > /dev/null || die "gh fehlt (brew install gh)."
gh auth status > /dev/null 2>&1 || die "gh ist nicht angemeldet. Erst: gh auth login"

KONTO="$(gh api user --jq .login)"
say "Angemeldet als: $KONTO"

OWNER="${NEU%%/*}"
NAME="${NEU##*/}"
if [ "$KONTO" != "$OWNER" ]; then
  if [ "$TROCKEN" = "1" ]; then
    say "  (Trockenlauf: angemeldet ist '$KONTO', Ziel ist '$OWNER' — im Ernstfall ein Fehler)"
  else
    die "Angemeldet ist '$KONTO', das Ziel verlangt '$OWNER'. Mit 'gh auth switch' wechseln."
  fi
fi

# ------------------------------------------------------------ Ersetzungen
# Alle Stellen, in denen der Name steht. sed mit | als Trenner, weil der Name
# einen Schraegstrich enthaelt.
ersetze() {
  local datei="$1"
  [ -f "$datei" ] || return 0
  if grep -q "$ALT" "$datei"; then
    sed -i '' "s|$ALT|$NEU|g" "$datei"
    say "  $datei"
  fi
}

if [ "$ALT" != "$NEU" ]; then
  say "== Namen ersetzen"
  for f in README.md CHANGELOG.md CONTRIBUTING.md scripts/install.sh \
           .github/ISSUE_TEMPLATE/config.yml scripts/publish.sh; do
    ersetze "$f"
  done
  printf '%s\n' "$NEU" > "$QUELLE"
fi

# --------------------------------------------------------------- Artefakte
if [ ! -f "dist/install.sh" ] || [ ! -f "dist/SHA256SUMS" ]; then
  say "== Bausteine fehlen, baue sie"
  bash scripts/release.sh
fi

# Der Installer traegt den Namen eingebaut. Nach einem Umzug ist das alte
# dist/install.sh falsch, auch wenn die Dateien sonst stimmen.
if ! grep -q "$NEU" dist/install.sh 2>/dev/null; then
  say "== Installer neu einsetzen"
  sed "s|^VERSION=\"\${RUSTDIVE_VERSION:-[^}]*}\"$|VERSION=\"\${RUSTDIVE_VERSION:-$VERSION}\"|" \
    scripts/install.sh > dist/install.sh
  chmod +x dist/install.sh
fi

for f in "dist/RustDive-$VERSION-unnotarized.zip" "dist/RustDive-$VERSION-unnotarized.dmg" \
         dist/SHA256SUMS dist/install.sh; do
  [ -f "$f" ] || die "Baustein fehlt: $f"
done

# ---------------------------------------------------------------- Pruefen
say "== Vor dem Push"
bash scripts/check.sh > /dev/null || die "Die Pruefungen sind rot. Nicht veroeffentlicht."
say "  fmt, clippy und Tests gruen"

if [ -n "$(git status --porcelain)" ]; then
  say ""
  say "  Achtung: der Arbeitsbaum ist nicht sauber. Das ist Absicht?"
  git status --short | sed 's/^/    /'
fi

# ------------------------------------------------------------ Veroeffentlichen
if [ "$TROCKEN" = "1" ]; then
  say ""
  say "Trockenlauf beendet. Ohne --dry-run waere jetzt passiert:"
  say "  gh repo create $NEU --public --push"
  say "  gh repo edit $NEU --add-topic ... (10 Themen)"
  say "  gh release create $TAG mit vier Dateien"
  exit 0
fi
if gh repo view "$NEU" > /dev/null 2>&1; then
  say "== Repo existiert, nur pushen"
  git remote get-url origin > /dev/null 2>&1 || git remote add origin "https://github.com/$NEU.git"
  git push -u origin main
else
  say "== Repo anlegen"
  gh repo create "$NEU" --public --source=. --remote=origin --push \
    --description "Computer-Use auf dem eigenen Rechner: lokal, in Rust, ohne Konto, ohne Cloud, ohne API-Schluessel. macOS 13+, Apple Silicon. Apache-2.0."
fi

say "== Themen"
gh repo edit "$NEU" \
  --add-topic rust --add-topic macos --add-topic computer-use \
  --add-topic accessibility --add-topic gui-automation --add-topic local-first \
  --add-topic privacy --add-topic automation --add-topic apple-silicon \
  --add-topic no-cloud > /dev/null

# ------------------------------------------------------------------ Release
if gh release view "$TAG" --repo "$NEU" > /dev/null 2>&1; then
  say "== Release $TAG existiert schon, lade die Dateien neu hoch"
  gh release upload "$TAG" --repo "$NEU" --clobber \
    "dist/RustDive-$VERSION-unnotarized.zip" \
    "dist/RustDive-$VERSION-unnotarized.dmg" \
    dist/install.sh dist/SHA256SUMS
else
  say "== Release $TAG"
  gh release create "$TAG" --repo "$NEU" --title "RustDive $VERSION" \
    --notes-file <(awk -v v="$TAG" '
        /^## \[0.0.1\]/ {f=1; next}
        /^\[0.0.1\]:/ {f=0}
        f' CHANGELOG.md) \
    "dist/RustDive-$VERSION-unnotarized.zip" \
    "dist/RustDive-$VERSION-unnotarized.dmg" \
    dist/install.sh dist/SHA256SUMS
fi

say ""
say "Fertig: https://github.com/$NEU/releases/tag/$TAG"
say ""
say "Der Installer ist gegen dieses Release noch NICHT gelaufen. Nachpruefen:"
say "  T=\$(mktemp -d) && cd \$T \\"
say "    && curl -fsSLO https://github.com/$NEU/releases/download/$TAG/install.sh \\"
say "    && RUSTDIVE_DIR=\$T/apps sh install.sh"
