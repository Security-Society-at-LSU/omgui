#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

profile="${OMGUI_RELEASE_PROFILE:-release}"
case "$profile" in
  release | ci) ;;
  *) echo "staging: OMGUI_RELEASE_PROFILE must be release or ci (got $profile)" >&2; exit 2 ;;
esac

macos=""
case "$(uname -s):$(uname -m)" in
  Linux:x86_64) platform=linux-x64; suffix="" ;;
  MINGW*:x86_64 | MSYS*:x86_64 | CYGWIN*:x86_64) platform=windows-x64; suffix=.exe ;;
  Darwin:arm64) platform=darwin-arm64; suffix=""; macos=1 ;;
  *) echo "staging: unsupported platform $(uname -sm)" >&2; exit 2 ;;
esac

runtime=$(node -p "require('node:path').join(require('node:path').dirname(require.resolve('electron', { paths: ['./desktop'] })), 'dist')")
if [[ $suffix ]]; then
  runtime=$(cygpath -u "$runtime")
fi
if [[ $macos ]]; then
  runtime="$runtime/Electron.app"
  runtime_exe="$runtime/Contents/MacOS/Electron"
else
  runtime_exe="$runtime/electron$suffix"
fi
if [[ ! -f "$runtime_exe" ]]; then
  echo "staging: Electron runtime missing; run npm ci --prefix desktop" >&2
  exit 2
fi

mkdir -p "${CARGO_TARGET_DIR:-target}"
export CARGO_TARGET_DIR
CARGO_TARGET_DIR="$(cd "${CARGO_TARGET_DIR:-target}" && pwd)"
out="$CARGO_TARGET_DIR/release"
mkdir -p "$out"
archive="omgui-$platform.tar.gz"
staging="$(mktemp -d "$out/.omgui-stage.XXXXXXXX")"
trap 'rm -rf "$staging"' EXIT
payload="$staging/app"
verify="$staging/verify"
mkdir "$payload" "$verify"

if [[ $suffix ]]; then
  guest_target=x86_64-unknown-linux-musl
  rustup target add "$guest_target"
  CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
    cargo build --locked --profile "$profile" --target "$guest_target" -p omgui-sandbox-stub
  cp "$CARGO_TARGET_DIR/$guest_target/$profile/omgui-sandbox-stub" "$payload/omgui-sandbox-stub-linux"
fi

npm --prefix desktop run build:native -- --profile "$profile" -p omgui-sandbox-stub
npm --prefix desktop run build

if [[ $macos ]]; then
  bundle_name="Oh My GUI.app"
  bundle="$payload/$bundle_name"
  cp -R "$runtime" "$bundle"
  bin="$bundle/Contents/MacOS"
  mv "$bin/Electron" "$bin/omgui"
  rm -f "$bundle/Contents/Resources/default_app.asar" "$bundle/Contents/Resources/electron.icns"
  cp "$(dirname "$runtime")/LICENSE" "$(dirname "$runtime")/LICENSES.chromium.html" "$bundle/Contents/Resources/"
  app="$bundle/Contents/Resources/app"
  helpers=(omgui-sandbox-stub omgui-bridge omgui-files)
  MACOSX_DEPLOYMENT_TARGET="$(node -p 'require(process.argv[1]).minimumSystemVersion' "$root/crates/omgui-updater/src/darwin-layout.json")"
  CGO_CFLAGS="-O2 -g -mmacosx-version-min=$MACOSX_DEPLOYMENT_TARGET"
  CGO_LDFLAGS="$CGO_CFLAGS"
  export MACOSX_DEPLOYMENT_TARGET CGO_CFLAGS CGO_LDFLAGS
else
  bin="$payload"
  cp -R "$runtime/." "$payload/"
  mv "$payload/electron$suffix" "$payload/omgui$suffix"
  rm -f "$payload/resources/default_app.asar"
  app="$payload/resources/app"
  helpers=(omgui-sandbox-stub omgui-bridge)
fi
for helper in "${helpers[@]}"; do
  cp "$CARGO_TARGET_DIR/$profile/$helper$suffix" "$bin/"
done
go build -C netd -tags= -o "$bin/omgui-netd$suffix" ./cmd/omgui-netd

rustc --version
go version "$bin/omgui-netd$suffix"
node --version

mkdir -p "$app/native"
cp -R desktop/dist "$app/"
cp desktop/native/omgui_app.node "$app/native/"
cp desktop/assets/LICENSE-omp desktop/ui/LICENSE-lucide desktop/features/session-controls/renderer/LICENSE-LobeHub "$app/"

cargo metadata --locked --no-deps --format-version 1 | node -e '
  const fs = require("node:fs");
  const { version } = JSON.parse(fs.readFileSync(0, "utf8")).packages.find(p => p.name === "omgui-app-node");
  if (process.env.RELEASE_VERSION && process.env.RELEASE_VERSION !== version) {
    throw new Error(`Native version ${version} does not match release ${process.env.RELEASE_VERSION}`);
  }
  fs.writeFileSync(process.argv[1], JSON.stringify({
    name: "omgui", productName: "Oh My GUI", version, main: "dist/main.cjs"
  }, null, 2) + "\n");
' "$app/package.json"

if [[ $suffix ]]; then
  node desktop/build/windows-version.mjs set "$(cygpath -w "$payload/omgui$suffix")" --manifest "$(cygpath -w "$app/package.json")"
elif [[ $macos ]]; then
  bash .github/ci/macos-bundle.sh "$bundle" "$app/package.json"
else
  chmod 755 "$payload"/{omgui,omgui-bridge,omgui-netd,omgui-sandbox-stub,chrome-sandbox,chrome_crashpad_handler}
fi
payload_exe="$bin/omgui$suffix"
if [[ $suffix ]]; then
  payload_exe="$(cygpath -w "$payload_exe")"
fi
node desktop/build/production-fuses.mjs stamp "$payload_exe"
if [[ $macos ]]; then
  bash .github/ci/sign-macos.sh "$bundle"
  (cd "$payload" && COPYFILE_DISABLE=1 tar --no-mac-metadata --no-xattrs --no-acls --no-fflags -czf "$staging/$archive" -- "$bundle_name")
else
  (cd "$payload" && tar -czf "$staging/$archive" -- *)
fi
tar -xzf "$staging/$archive" -C "$verify"
if [[ $macos ]]; then
  node desktop/build/macos-layout.mjs verify "$verify"
  staged_exe="$verify/$bundle_name/Contents/MacOS/omgui"
else
  for file in "omgui$suffix" "omgui-bridge$suffix" "omgui-netd$suffix" "omgui-sandbox-stub$suffix" \
      icudtl.dat resources.pak locales/en-US.pak resources/app/package.json resources/app/native/omgui_app.node \
      resources/app/dist/{main.cjs,preload.cjs,assets/omp.ico,renderer/index.html,renderer/index.js} \
      resources/app/dist/web/{index.html,index.js,index.css,manifest.webmanifest,icon-192.png,icon-512.png}; do
    [[ -s "$verify/$file" ]]
  done
  if [[ $suffix ]]; then
    node .github/ci/verify-guest-stub.mjs "$verify/omgui-sandbox-stub-linux"
  else
    for file in omgui omgui-bridge omgui-netd omgui-sandbox-stub chrome-sandbox chrome_crashpad_handler; do
      [[ -x "$verify/$file" && ! -u "$verify/$file" ]]
    done
  fi
  staged_exe="$verify/omgui$suffix"
fi
if [[ $suffix ]]; then
  staged_exe="$(cygpath -w "$staged_exe")"
fi
node desktop/build/production-fuses.mjs verify "$staged_exe"
if [[ $suffix ]]; then
  node desktop/build/windows-version.mjs verify "$staged_exe" --manifest "$(cygpath -w "$verify/resources/app/package.json")"
fi
if [[ "$(uname -s)" == Linux* && -z "${DISPLAY:-}" ]]; then
  xvfb-run -a node desktop/build/packaged-security.mjs "$staged_exe"
else
  node desktop/build/packaged-security.mjs "$staged_exe"
fi
if [[ $profile == ci && ! $macos ]]; then
  if [[ ! $suffix && -z "${DISPLAY:-}" ]]; then
    xvfb-run -a node desktop/build/packaged-security.mjs --source
  else
    node desktop/build/packaged-security.mjs --source
  fi
fi
if [[ $macos ]]; then
  (cd "$staging" && shasum -a 256 "$archive" > "$archive.sha256")
else
  (cd "$staging" && sha256sum "$archive" > "$archive.sha256")
fi
mv "$staging/$archive" "$staging/$archive.sha256" "$out/"
echo "Staged Electron ($profile): $out/$archive"
