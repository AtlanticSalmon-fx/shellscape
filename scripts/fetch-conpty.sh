#!/usr/bin/env bash
# Download Microsoft's current ConPTY (the one Windows Terminal ships) into
# packaging/windows/bundle, from where it goes into the Windows installers.
#
# The ConPTY built into Windows 10 and older Windows 11 passes our command
# marks (OSC 133) on before the text they belong to, which puts command
# blocks on the wrong lines. A conpty.dll next to the program is used
# instead of the system's.
#
#   scripts/fetch-conpty.sh [directory]
set -euo pipefail
version=1.24.261001001
sha256=4d6aaddc1d2385c9f5897df28f33879f699f8f2783315d5204cf3d8c3616ac5f

root=$(cd "$(dirname "$0")/.." && pwd)
out="${1:-$root/packaging/windows/bundle}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
name=microsoft.windows.console.conpty
curl -fsSL --retry 3 -o "$tmp/conpty.zip" \
    "https://api.nuget.org/v3-flatcontainer/$name/$version/$name.$version.nupkg"
echo "$sha256  $tmp/conpty.zip" | sha256sum -c -
mkdir -p "$out"
files=(runtimes/win-x64/native/conpty.dll build/native/runtimes/x64/OpenConsole.exe)
if command -v unzip >/dev/null; then
    unzip -q "$tmp/conpty.zip" "${files[@]}" -d "$tmp"
else
    # Git Bash has no unzip, but Windows' own tar reads zip files.
    (cd "$tmp" && "$SYSTEMROOT/System32/tar.exe" -xf conpty.zip "${files[@]}")
fi
cp "${files[@]/#/$tmp/}" "$out/"
cp "$root/packaging/windows/conpty-LICENSE.txt" "$out/"
ls -l "$out"
