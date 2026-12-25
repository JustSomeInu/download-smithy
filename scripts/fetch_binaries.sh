#!/usr/bin/env bash
# Download static yt-dlp, ffmpeg, ffprobe and deno into src-tauri/binaries/, named
# with the Rust target triple as Tauri's bundle.externalBin expects:
#   yt-dlp-aarch64-apple-darwin, ffmpeg-x86_64-pc-windows-msvc.exe, ...
#
#   scripts/fetch_binaries.sh                      for this machine's target
#   TARGET_TRIPLE=x86_64-apple-darwin scripts/fetch_binaries.sh
set -euo pipefail
cd "$(dirname "$0")/.."

TRIPLE="${TARGET_TRIPLE:-$(rustc -vV | sed -n 's/^host: //p')}"
OUT="src-tauri/binaries"
DL="build/downloads"
YTDLP="https://github.com/yt-dlp/yt-dlp/releases/latest/download"
FFBUILDS="https://github.com/yt-dlp/FFmpeg-Builds/releases/latest/download"
# yt-dlp needs a JavaScript runtime for YouTube; with cookies it gets no
# formats at all without one. deno is the runtime it enables by default.
DENO="https://github.com/denoland/deno/releases/latest/download"
mkdir -p "$OUT" "$DL"
echo "› target $TRIPLE"

fetch() {  # fetch <url> <dest>
  echo "› downloading $1"
  curl -fL --retry 3 --retry-delay 2 --progress-bar -o "$2" "$1"
}

fresh_dir() { rm -rf "$1"; mkdir -p "$1"; }

unzip_to() {  # unzip_to <zip> <dir>
  fresh_dir "$2"
  if command -v unzip >/dev/null 2>&1; then
    unzip -o -q "$1" -d "$2"
  else
    7z x -y -o"$2" "$1" >/dev/null
  fi
}

fetch_deno() {  # fetch_deno <exe suffix>
  fetch "$DENO/deno-$TRIPLE.zip" "$DL/deno.zip"
  unzip_to "$DL/deno.zip" "$DL/deno"
  cp "$DL/deno/deno$1" "$OUT/deno-$TRIPLE$1"
}

case "$TRIPLE" in
  *-apple-darwin)
    case "$TRIPLE" in aarch64-*) arch=arm64 ;; *) arch=amd64 ;; esac
    fetch "$YTDLP/yt-dlp_macos" "$OUT/yt-dlp-$TRIPLE"
    base="https://ffmpeg.martin-riedl.de/redirect/latest/macos/$arch/release"
    for tool in ffmpeg ffprobe; do
      fetch "$base/$tool.zip" "$DL/$tool.zip"
      fresh_dir "$DL/$tool"
      unzip -o -q "$DL/$tool.zip" -d "$DL/$tool"
      cp "$DL/$tool/$tool" "$OUT/$tool-$TRIPLE"
    done
    fetch_deno ""
    xattr -c "$OUT"/*-"$TRIPLE" 2>/dev/null || true
    ;;
  x86_64-pc-windows-msvc)
    fetch "$YTDLP/yt-dlp.exe" "$OUT/yt-dlp-$TRIPLE.exe"
    fetch "$FFBUILDS/ffmpeg-master-latest-win64-gpl.zip" "$DL/ffmpeg-win.zip"
    unzip_to "$DL/ffmpeg-win.zip" "$DL/ffmpeg-win"
    for tool in ffmpeg ffprobe; do
      cp "$(find "$DL/ffmpeg-win" -type f -name "$tool.exe" | head -n1)" "$OUT/$tool-$TRIPLE.exe"
    done
    fetch_deno ".exe"
    ;;
  x86_64-unknown-linux-gnu)
    fetch "$YTDLP/yt-dlp_linux" "$OUT/yt-dlp-$TRIPLE"
    fetch "$FFBUILDS/ffmpeg-master-latest-linux64-gpl.tar.xz" "$DL/ffmpeg-linux.tar.xz"
    fresh_dir "$DL/ffmpeg-linux"
    tar -xJf "$DL/ffmpeg-linux.tar.xz" -C "$DL/ffmpeg-linux"
    for tool in ffmpeg ffprobe; do
      cp "$(find "$DL/ffmpeg-linux" -type f -name "$tool" | head -n1)" "$OUT/$tool-$TRIPLE"
    done
    fetch_deno ""
    ;;
  *)
    echo "error: no download recipe for $TRIPLE" >&2
    exit 1
    ;;
esac

chmod +x "$OUT"/*-"$TRIPLE"* 2>/dev/null || true
for tool in yt-dlp ffmpeg ffprobe deno; do
  ls "$OUT/$tool-$TRIPLE"* >/dev/null 2>&1 || { echo "error: $tool missing" >&2; exit 1; }
done
echo "› yt-dlp $("$OUT/yt-dlp-$TRIPLE"* --version)"
echo "› $("$OUT/ffmpeg-$TRIPLE"* -version | head -n1)"
echo "› $("$OUT/deno-$TRIPLE"* --version | head -n1)"
