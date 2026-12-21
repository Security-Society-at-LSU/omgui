#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
bundle="$1"
manifest="$2"

version=$(node -p 'require(process.argv[1]).version' "$manifest")
if [[ $version =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)-nightly\.([0-9]+)$ ]] && (( BASH_REMATCH[3] > 0 )); then
  short="${BASH_REMATCH[1]}.${BASH_REMATCH[2]}.${BASH_REMATCH[3]}"
  build="${BASH_REMATCH[1]}.${BASH_REMATCH[2]}.$((BASH_REMATCH[3] - 1)).${BASH_REMATCH[4]}"
elif [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  short="$version"
  build="$version"
else
  echo "macos-bundle: no bundle version for $version" >&2
  exit 2
fi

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
  -c "Set :LSMinimumSystemVersion 27.2" \
  -c "Set :NSMicrophoneUsageDescription Oh My GUI uses the microphone only while you dictate with voice input." \
  -c "Delete :ElectronAsarIntegrity" \
  "$bundle/Contents/Info.plist"
plutil -lint "$bundle/Contents/Info.plist" > /dev/null
