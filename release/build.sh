#!/bin/bash
# Builds Waddle for Apple silicon, signs it, has Apple notarize it, and packs it in a .dmg.
#   release/build.sh            the whole thing
#   release/build.sh --local    skip notarization (a test build; other Macs will refuse to open it)
#
# Once per Mac, save the notarization login (it asks for an app-specific password):
#   xcrun notarytool store-credentials waddle --apple-id <apple id> --team-id <team id>
set -euo pipefail
cd "$(dirname "$0")/.."
profile="${NOTARY_PROFILE:-waddle}"
arch=aarch64-apple-darwin
out=release/out
app="src-tauri/target/$arch/release/bundle/macos/Waddle.app"
dmg="$out/Waddle-apple-silicon.dmg"

: "${APPLE_SIGNING_IDENTITY:=$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)}"
[ -n "$APPLE_SIGNING_IDENTITY" ] || { echo "No Developer ID Application certificate in the keychain"; exit 1; }
export APPLE_SIGNING_IDENTITY

notarize() {
  xcrun notarytool submit "$1" --keychain-profile "$profile" --wait | tee "$out/notary.log"
  grep -q "status: Accepted" "$out/notary.log" || { echo "Apple didn't accept it: xcrun notarytool log <id> --keychain-profile $profile"; exit 1; }
}

mkdir -p "$out"
python3 release/third-party.py "$out/THIRD-PARTY.txt"
# keep this Mac's folder names out of the binary
RUSTFLAGS="--remap-path-prefix=$HOME=/build" pnpm tauri build --target $arch --config release/tauri.json
codesign --verify --deep --strict "$app"

if [ "${1:-}" != --local ]; then
  ditto -c -k --keepParent "$app" "$out/Waddle.zip"
  notarize "$out/Waddle.zip"
  xcrun stapler staple "$app"
fi

stage=$(mktemp -d)
ditto "$app" "$stage/Waddle.app"
ln -s /Applications "$stage/Applications"
hdiutil create -quiet -ov -volname Waddle -srcfolder "$stage" -fs HFS+ -format UDZO "$dmg"
codesign --timestamp -s "$APPLE_SIGNING_IDENTITY" "$dmg"

if [ "${1:-}" != --local ]; then
  notarize "$dmg"
  xcrun stapler staple "$dmg"
  spctl --assess --type open --context context:primary-signature --verbose "$dmg"
fi
(cd "$out" && shasum -a 256 "$(basename "$dmg")" | tee "$(basename "$dmg").sha256")
