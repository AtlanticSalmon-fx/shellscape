#!/usr/bin/env bash
# Open the app from a freshly built .dmg on a real macOS, drive the shell in
# it and check the bundle's signature. Run by release.yml.
#
#   scripts/macos-smoke.sh dist/Shellscape-aarch64.dmg smoke
#
# Works on a copy of the app and with its own config and state, so it never
# touches an installed Shellscape or its settings.
set -euo pipefail

dmg="${1:?usage: macos-smoke.sh <dmg> <out>}"
mkdir -p "${2:?usage: macos-smoke.sh <dmg> <out>}"
out=$(cd "$2" && pwd)
root=$(cd "$(dirname "$0")/.." && pwd)
log="$out/shellscape.log"

check() { # <what> <command...>
    local what="$1"
    shift
    if "$@"; then echo "  ok: $what"; else
        echo "FAILED: $what" >&2
        exit 1
    fi
}
logged() { grep -Eq -- "$1" "$log"; }
not_logged() { ! logged "$1"; }

mnt=$(mktemp -d)
hdiutil attach "$dmg" -nobrowse -readonly -mountpoint "$mnt" >/dev/null
trap 'hdiutil detach "$mnt" -force >/dev/null || true' EXIT
check "the window offers the Applications folder to drop it on" test "$(readlink "$mnt/Applications")" = /Applications
cp -R "$mnt/Shellscape.app" "$out/"
app="$out/Shellscape.app"

# A broken or missing seal is what macOS reports as "damaged".
check "the bundle is sealed" codesign --verify --deep --strict --verbose=2 "$app"
codesign -dv --entitlements - "$app" 2>&1 | sed 's/^/  /'

printf 'name,size,owner\nalpha,10,root\nbeta,20,admin\ngamma,30,guest\n' > "$out/files.csv"
mkdir -p "$out/plugins"
cp -R "$root/market/plugins/hello" "$out/plugins/"
printf '[shell]\nprogram = "/bin/zsh"\n' > "$out/config.toml"

export SMOKE_DIR="$out"
export SHELLSCAPE_CONFIG="$out/config.toml" SHELLSCAPE_LOG_DIR="$out" SHELLSCAPE_STATE_DIR="$out/state"
# `;` separates steps; `\n` is Enter.
export SHELLSCAPE_SCRIPT='wait:6000; dump; type:echo "你好 smoke" > $SMOKE_DIR/typed.txt\n; wait:1000; type:cd /usr/bin\n; wait:1000; type:cat $SMOKE_DIR/files.csv\n; wait:2000; palette; palette-query:统计上一条输出; palette-run; wait:3000; split-right; wait:3000; new-tab; wait:3000; dump; tab:1; wait:8000; quit'

# Finder starts apps in `/`.
(cd / && exec "$app/Contents/MacOS/shellscape") >/dev/null 2>&1 &
pid=$!
for _ in $(seq 90); do
    if ! kill -0 $pid 2>/dev/null || { [[ -f "$log" ]] && logged 'script: Action\(SelectTab'; }; then break; fi
    sleep 1
done
sleep 2
screencapture -x "$out/screen.png" || echo "  (no screenshot)"
code=timeout
for _ in $(seq 40); do
    if ! kill -0 $pid 2>/dev/null; then
        code=0
        wait $pid || code=$?
        break
    fi
    sleep 1
done
[[ $code == timeout ]] && kill -9 $pid
echo "----- log"
cat "$log"
echo "-----"
check "quits with exit code 0 (got $code)" test "$code" = 0
check "no crash report" test -z "$(find "$out" -maxdepth 1 -name 'crash-*.txt')"
check "a GPU adapter draws the window" logged 'GPU: '
check "no errors in the log" not_logged ' ERROR '
check "typed text (with Chinese) reaches the shell" test "$(cat "$out/typed.txt")" = "你好 smoke"
check "the shell reports its directory" logged 'cwd=Some\("/usr/bin"\)'
check "command output becomes a table" logged 'output is a Csv table \(3 rows\)'
check "a plugin runs" logged 'plugin .*: Notify'
check "a second tab opens" logged 'dump: tabs=2 '
check "the window splits" logged 'dump:   tab 1 pane 1 '
rm -rf "$app"

echo "== opened like from Finder, in a folder with a space and Chinese characters"
dir="$out/测试 目录"
mkdir -p "$dir"
cp -R "$mnt/Shellscape.app" "$dir/"
app="$dir/Shellscape.app"
plist() { /usr/libexec/PlistBuddy -c "Print $1" "$app/Contents/Info.plist"; }
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
check "it says it is version $version" test "$(plist CFBundleShortVersionString)" = "$version"
needs=$(vtool -show-build "$app/Contents/MacOS/shellscape" | awk '/minos|^ *version/ { print $2; exit }')
echo "  runs on macOS $needs and later, says $(plist LSMinimumSystemVersion)"
check "it runs on the oldest macOS it claims to" test "$(printf '%s\n' "$needs" "$(plist LSMinimumSystemVersion)" | sort -V | head -1)" = "$needs"
rm -f "$log"
# Its own state, or it restores the tabs of the run above.
env -u SHELLSCAPE_SCRIPT open -n --env SHELLSCAPE_CONFIG="$SHELLSCAPE_CONFIG" --env SHELLSCAPE_LOG_DIR="$out" \
    --env SHELLSCAPE_STATE_DIR="$out/state-finder" "$app"
pid=
for _ in $(seq 30); do
    sleep 1
    pid=$(pgrep -x shellscape || true)
    [[ -n $pid ]] && [[ -f "$log" ]] && logged 'shell SessionId\(.*started' && break
done
sleep 3
cat "$log"
check "it starts" test -n "$pid"
shell=$(pgrep -P "$pid" | head -1 || true)
check "a shell runs in it" test -n "$shell"
cwd=$(lsof -a -p "$shell" -d cwd -Fn | sed -n 's/^n//p')
check "the shell starts in the home directory (got $cwd)" test "$cwd" = "$HOME"
# Dragging a new version over a running one swaps the bundle under it.
rm -rf "$app"
cp -R "$mnt/Shellscape.app" "$dir/"
check "the replaced bundle is sealed" codesign --verify --deep --strict "$app"
check "the running copy survives being replaced" kill -0 "$pid"
kill "$pid"
for _ in $(seq 10); do kill -0 "$pid" 2>/dev/null || break; sleep 1; done
rm -rf "$dir"
