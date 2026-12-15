#!/usr/bin/env bash
# Build target/release/Shellscape.app.
#
#   scripts/bundle-macos.sh            # build + bundle
#   scripts/bundle-macos.sh --install  # also copy to ~/Applications
#
# The bundle id is fixed (dev.shellscape.Shellscape) so macOS permission
# prompts and Dock/Spotlight entries always refer to the same app.
set -euo pipefail

cd "$(dirname "$0")/.."
CARGO="${CARGO:-cargo}"
command -v "$CARGO" >/dev/null || CARGO="$HOME/.cargo/bin/cargo"

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
"$CARGO" build --release -p shellscape-app

APP=target/release/Shellscape.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/shellscape "$APP/Contents/MacOS/shellscape"
sed "s/@VERSION@/$VERSION/g" packaging/macos/Info.plist > "$APP/Contents/Info.plist"
if [[ -f packaging/macos/Shellscape.icns ]]; then
    cp packaging/macos/Shellscape.icns "$APP/Contents/Resources/"
    /usr/libexec/PlistBuddy -c "Add :CFBundleIconFile string Shellscape" "$APP/Contents/Info.plist"
fi

# Ad-hoc signature: required on Apple silicon, and gives the bundle a
# consistent identity. (Distribution would use a Developer ID instead.)
codesign --force --sign - "$APP" >/dev/null

echo "built $APP ($VERSION)"

if [[ "${1:-}" == "--install" ]]; then
    mkdir -p "$HOME/Applications"
    rm -rf "$HOME/Applications/Shellscape.app"
    cp -R "$APP" "$HOME/Applications/"
    echo "installed to ~/Applications/Shellscape.app"
fi
