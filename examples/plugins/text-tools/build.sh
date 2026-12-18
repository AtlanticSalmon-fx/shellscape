#!/bin/sh
# Build plugin.wasm next to plugin.toml.
set -e
cd "$(dirname "$0")"
rustup target add wasm32-unknown-unknown >/dev/null 2>&1 || true
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/shellscape_text_tools_plugin.wasm plugin.wasm
echo "built $(pwd)/plugin.wasm"
