#!/usr/bin/env bash
# Print the CHANGELOG.md section for one version (without its heading).
#
#   scripts/changelog-section.sh 0.2.0
set -euo pipefail
cd "$(dirname "$0")/.."
version="${1:?usage: changelog-section.sh <version>}"
section=$(awk -v v="$version" '
    /^## \[/ { if (found) exit; if (index($0, "## [" v "]") == 1) { found = 1; next } }
    found { print }
' CHANGELOG.md)
if [[ -z "${section//[[:space:]]/}" ]]; then
    echo "CHANGELOG.md has no section for $version" >&2
    exit 1
fi
printf '%s\n' "$section"
