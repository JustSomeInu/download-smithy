#!/usr/bin/env bash
# Build the macOS app and disk image with Tauri.
#
#   ./build_macos.sh                 download the latest yt-dlp/ffmpeg/deno sidecars, then build
#   SKIP_DOWNLOAD=1 ./build_macos.sh reuse what is already in src-tauri/binaries/
#
# Output: src-tauri/target/release/bundle/macos/Download Smithy.app and bundle/dmg/*.dmg
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"

command -v cargo >/dev/null || { echo "error: install Rust from https://rustup.rs" >&2; exit 1; }
cargo tauri --version >/dev/null 2>&1 || { echo "error: run: cargo install tauri-cli --version '^2' --locked" >&2; exit 1; }

if [[ "${SKIP_DOWNLOAD:-0}" != "1" ]]; then
  scripts/fetch_binaries.sh
fi

# CI=true makes the dmg step skip its Finder window-layout AppleScript.
CI=true cargo tauri build --bundles app,dmg

BUNDLE=src-tauri/target/release/bundle
echo "› built $BUNDLE/macos/Download Smithy.app ($(du -sh "$BUNDLE/macos/Download Smithy.app" | cut -f1))"
ls "$BUNDLE"/dmg/*.dmg
