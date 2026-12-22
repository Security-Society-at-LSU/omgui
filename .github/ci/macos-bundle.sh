#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
bundle="$1"
manifest="$2"

minimum="$(node -p 'require(process.argv[1]).minimumSystemVersion' "$root/crates/omgui-updater/src/darwin-layout.json")"
read -r short build < <(node "$root/desktop/build/macos-version.mjs" "$(node -p 'require(process.argv[1]).version' "$manifest")")

iconset="$(mktemp -d)/omgui.iconset"
trap 'rm -rf "$(dirname "$iconset")"' EXIT
mkdir "$iconset"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$root/desktop/assets/web-512.png" --out "$iconset/icon_${size}x${size}.png" > /dev/null
  if (( size < 512 )); then
    sips -z $((size * 2)) $((size * 2)) "$root/desktop/assets/web-512.png" --out "$iconset/icon_${size}x${size}@2x.png" > /dev/null
  fi
done
iconutil -c icns "$iconset" -o "$bundle/Contents/Resources/omgui.icns"

/usr/libexec/PlistBuddy \
  -c "Set :CFBundleIdentifier io.github.security-society-at-lsu.omgui" \
  -c "Set :CFBundleName Oh My GUI" \
  -c "Set :CFBundleDisplayName Oh My GUI" \
  -c "Set :CFBundleExecutable omgui" \
  -c "Set :CFBundleIconFile omgui.icns" \
  -c "Set :CFBundleShortVersionString $short" \
  -c "Set :CFBundleVersion $build" \
  -c "Set :LSMinimumSystemVersion $minimum" \
  -c "Set :NSMicrophoneUsageDescription Oh My GUI uses the microphone only while you dictate with voice input." \
  -c "Delete :ElectronAsarIntegrity" \
  "$bundle/Contents/Info.plist"
plutil -lint "$bundle/Contents/Info.plist" > /dev/null
