#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
bundle="$1"
contents="$bundle/Contents"
entitlements="$root/desktop/build/entitlements"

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
  if [[ "$helper" == *" (Renderer).app" ]]; then
    sign --options runtime --entitlements "$entitlements/renderer.plist" "$helper"
  else
    sign --options runtime --entitlements "$entitlements/helper.plist" "$helper"
  fi
done

for helper in omgui-bridge omgui-netd omgui-sandbox-stub omgui-files; do
  sign --options runtime "$contents/MacOS/$helper"
done

sign --options runtime --entitlements "$entitlements/app.plist" "$bundle"
codesign --verify --deep --strict "$bundle"
