#!/usr/bin/env bash
# The same three checks CI runs - only here.
#
# Why the script exists: GitHub CI is set up, but gets no runner on this
# account. A job without a runner reports "failure" after five seconds,
# without a single step having run, and looks like a red test. Until that is
# settled, this is the truth: whoever pushes runs these three commands,
# and "green" means they are green.
#
# Usage:  bash scripts/check.sh

set -euo pipefail
cd "$(dirname "$0")/.."

schritt() { printf '\n== %s\n' "$1"; }

schritt "fmt"
cargo fmt --all --check
echo "  clean"

schritt "clippy"
cargo clippy --all-targets -- -D warnings
echo "  clean"

schritt "tests"
cargo test --workspace 2>&1 | grep -E "^test result" | awk -F'[ ;]' '{s+=$4} END {print "  "s" tests green"}'

schritt "done"
