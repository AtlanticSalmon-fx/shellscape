#!/usr/bin/env bash
# Install the freshly built .deb and run the .AppImage on a real Linux, drive
# the shell in them and uninstall again. Run by release.yml.
#
#   scripts/linux-smoke.sh dist smoke
#
# Installs packages with apt, so only use it on a throwaway machine or
# container (Debian/Ubuntu). Logs and screenshots are left in the second
# directory. FUSE is used for the AppImage when the machine has it.
set -euo pipefail

dist=$(cd "${1:?usage: linux-smoke.sh <dist> <out>}" && pwd)
mkdir -p "${2:?usage: linux-smoke.sh <dist> <out>}"
out=$(cd "$2" && pwd)
root=$(cd "$(dirname "$0")/.." && pwd)
deb="$dist/Shellscape-x86_64.deb"
export DEBIAN_FRONTEND=noninteractive
sudo=
[[ $(id -u) == 0 ]] || sudo=sudo

check() { # <what> <command...>
    local what="$1"
    shift
    if "$@"; then echo "  ok: $what"; else
        echo "FAILED: $what" >&2
        exit 1
    fi
}
not() { ! "$@"; }

$sudo apt-get update -qq
$sudo apt-get install -y -qq --no-install-recommends \
    xvfb xauth zsh python3 imagemagick mesa-vulkan-drivers desktop-file-utils fonts-dejavu-core >/dev/null

display=:87
Xvfb $display -screen 0 1280x800x24 >/dev/null 2>&1 &
xvfb=$!
trap 'kill $xvfb 2>/dev/null || true' EXIT
sleep 2

# Without a .zshrc zsh asks its first-run questions. Ubuntu's global zshrc runs
# compinit, which stops at "insecure directories [y/n]?" on GitHub's machines
# and swallows the first key.
touch "$HOME/.zshrc"
echo 'skip_global_compinit=1' >> "$HOME/.zshenv"

# What a user might run in the terminal, and what it finds there.
cat > "$out/probe.sh" <<'EOF'
env | sort > "$SMOKE_DIR/env.txt"
pwd > "$SMOKE_DIR/pwd.txt"
python3 -c 'print("python works")' > "$SMOKE_DIR/python.txt" 2>&1
echo "你好 smoke" > "$SMOKE_DIR/typed.txt"
EOF

try_app() { # <name> <program> [arguments...]
    local name="$1" dir="$out/$1" log code=0
    shift
    mkdir -p "$dir/plugins"
    log="$dir/shellscape.log"
    cp -R "$root/market/plugins/hello" "$dir/plugins/"
    printf 'name,size,owner\nalpha,10,root\nbeta,20,admin\ngamma,30,guest\n' > "$dir/files.csv"
    printf '[shell]\nprogram = "/bin/zsh"\n' > "$dir/config.toml"
    # `;` separates steps; `\n` is Enter. Started in `/`, like from a menu.
    (
        cd /
        export DISPLAY=$display SMOKE_DIR="$dir" SMOKE_PROBE="$out/probe.sh"
        export SHELLSCAPE_CONFIG="$dir/config.toml" SHELLSCAPE_LOG_DIR="$dir" SHELLSCAPE_STATE_DIR="$dir/state"
        export SHELLSCAPE_SCRIPT='wait:5000; dump; type:. $SMOKE_PROBE\n; wait:2000; type:cd /usr/bin\n; wait:1000; type:cat $SMOKE_DIR/files.csv\n; wait:2000; palette; palette-query:统计上一条输出; palette-run; wait:3000; split-right; wait:2000; new-tab; wait:2000; dump; tab:1; wait:4000; quit'
        exec timeout 90 "$@"
    ) >"$dir/stdout.txt" 2>&1 &
    local pid=$!
    for _ in $(seq 60); do
        if ! kill -0 $pid 2>/dev/null || grep -qs 'script: Action(SelectTab' "$log"; then break; fi
        sleep 1
    done
    sleep 1
    DISPLAY=$display import -window root "$dir/screen.png" || echo "  (no screenshot)"
    wait $pid || code=$?
    echo "----- $name log"
    cat "$log" 2>/dev/null || true
    grep -v ' INFO ' "$dir/stdout.txt" || true
    echo "-----"
    check "quits with exit code 0 (got $code)" test "$code" = 0
    check "no crash report" test -z "$(find "$dir" -maxdepth 1 -name 'crash-*.txt')"
    check "a GPU adapter draws the window" grep -q 'GPU: ' "$log"
    check "no errors in the log" not grep -q ' ERROR ' "$log"
    check "typed text reaches the shell" test "$(cat "$dir/typed.txt")" = "你好 smoke"
    check "the first shell starts in the home directory (got $(cat "$dir/pwd.txt"))" \
        test "$(cat "$dir/pwd.txt")" = "$HOME"
    check "python3 works in the shell" grep -qx 'python works' "$dir/python.txt"
    # A terminal must not hand its own packaging on to the user's programs.
    if grep -E '^(LD_LIBRARY_PATH|PYTHON(HOME|PATH|DONTWRITEBYTECODE)|PERLLIB|QT_PLUGIN_PATH|GST_[A-Z_0-9]*|GSETTINGS_SCHEMA_DIR|APPDIR|APPIMAGE|ARGV0|OWD)=|\.mount_|appimage_extracted' "$dir/env.txt"; then
        check "nothing of the package leaks into the shell's environment" false
    fi
    echo "  ok: nothing of the package leaks into the shell's environment"
    check "the shell reports its directory" grep -Eq 'cwd=Some\("/usr/bin"\)' "$log"
    check "command output becomes a table" grep -q 'output is a Csv table (3 rows)' "$log"
    check "a plugin runs" grep -q 'plugin .*: Notify' "$log"
    check "a second tab opens" grep -q 'dump: tabs=2 ' "$log"
    check "the window splits" grep -q 'dump:   tab 1 pane 1 ' "$log"
}

echo "== .deb"
for field in Maintainer Section; do
    check "the package names its $field" test -n "$(dpkg-deb -f "$deb" $field)"
done
check "the package asks for the C library it needs" grep -q 'libc6 (>=' <<<"$(dpkg-deb -f "$deb" Depends)"
$sudo apt-get install -y "$deb" >"$out/apt.txt" 2>&1 || { cat "$out/apt.txt"; exit 1; }
check "apt installs it without warnings" not grep -i 'warning: parsing' "$out/apt.txt"
check "all libraries are found" not grep 'not found' <<<"$(ldd /usr/bin/shellscape)"
desktop=/usr/share/applications/shellscape.desktop
check "the menu entry is valid" desktop-file-validate $desktop
check "the menu entry is a terminal" grep -q 'TerminalEmulator' $desktop
check "the license comes along" test -s /usr/share/doc/shellscape/copyright
try_app deb /usr/bin/shellscape
$sudo apt-get install -y --reinstall "$deb" >/dev/null 2>&1
check "installs over itself" test -x /usr/bin/shellscape
files=$(dpkg -L shellscape | while read -r f; do [[ -d $f ]] || echo "$f"; done)
$sudo apt-get remove -y shellscape >/dev/null 2>&1
while read -r f; do check "uninstalling removes $f" test ! -e "$f"; done <<<"$files"

echo "== .AppImage, in a directory with a space and Chinese characters"
mkdir -p "$out/测试 目录"
image="$out/测试 目录/Shellscape.AppImage"
cp "$dist/Shellscape-x86_64.AppImage" "$image"
chmod +x "$image"
if [[ -e /dev/fuse ]] && ldconfig -p | grep -q 'libfuse\.so\.2'; then
    try_app appimage "$image"
else
    try_app appimage "$image" --appimage-extract-and-run
fi
rm -rf "$out/测试 目录"
