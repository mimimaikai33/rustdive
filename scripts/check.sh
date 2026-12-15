#!/usr/bin/env bash
# Dieselben drei Pruefungen, die die CI macht — nur hier.
#
# Warum das Skript existiert: die GitHub-CI ist eingerichtet, bekommt auf
# diesem Konto aber keinen Runner. Ein Job ohne Runner meldet nach fuenf
# Sekunden "failure", ohne dass ein Schritt gelaufen ist, und sieht aus wie ein
# roter Test. Bis das geklaert ist, ist das hier die Wahrheit: wer pusht, laeuft
# diese drei Befehle, und "gruen" heisst, dass sie gruen sind.
#
# Aufruf:  bash scripts/check.sh

set -euo pipefail
cd "$(dirname "$0")/.."

schritt() { printf '\n== %s\n' "$1"; }

schritt "fmt"
cargo fmt --all --check
echo "  sauber"

schritt "clippy"
cargo clippy --all-targets -- -D warnings
echo "  sauber"

schritt "tests"
cargo test --workspace 2>&1 | grep -E "^test result" | awk -F'[ ;]' '{s+=$4} END {print "  "s" Tests gruen"}'

schritt "fertig"
