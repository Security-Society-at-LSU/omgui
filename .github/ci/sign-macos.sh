#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
bundle="$1"
contents="$bundle/Contents"
entitlements="$root/desktop/build/entitlements"
layout="$root/crates/omgui-updater/src/darwin-layout.json"

policy() {
  node -e 'const policy = require(process.argv[1]).entitlements; if (!Object.hasOwn(policy, process.argv[2])) process.exit(3); console.log(policy[process.argv[2]])' "$layout" "$1" \
    || { echo "sign-macos: no entitlement policy for ${1:-the app bundle}" >&2; exit 2; }
}

sign() {
  codesign --force --sign - --timestamp=none "$@"
}

macho() {
  file -b "$1" | grep -q '^Mach-O'
}

executable() {
  file -b "$1" | grep -q '^Mach-O 64-bit executable'
}

sign "$contents/Resources/app/native/omgui_app.node"

for framework in "$contents/Frameworks/"*.framework; do
  name="$(basename "$framework" .framework)"
  while IFS= read -r -d '' file; do
    [[ "$file" == "$framework/Versions/A/$name" ]] && continue
    if executable "$file"; then
      sign --options runtime "$file"
    elif macho "$file"; then
      sign "$file"
    fi
  done < <(find "$framework/Versions/A" -type f -print0)
  sign "$framework"
done

for helper in "$contents/Frameworks/"*.app; do
  name="$(policy "Contents/Frameworks/$(basename "$helper")")"
  sign --options runtime --entitlements "$entitlements/$name.plist" "$helper"
done

for helper in omgui-bridge omgui-netd omgui-sandbox-stub omgui-files; do
  sign --options runtime "$contents/MacOS/$helper"
done

name="$(policy "")"
sign --options runtime --entitlements "$entitlements/$name.plist" "$bundle"
codesign --verify --deep --strict "$bundle"
