#!/usr/bin/env bash
# Builds a drag-to-Applications installer on macOS without a Finder session.
# Usage: desktop-rs/tools/macos-dmg.sh BINARY VERSION DMG_OUT
set -euo pipefail
if [[ $# -ne 3 || ${3:-} != *.dmg ]]; then
    echo "Usage: $0 BINARY VERSION DMG_OUT" >&2
    exit 2
fi
binary=$1 version=$2 output=$3
tools=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$(dirname "$output")"
work=$(mktemp -d "$(dirname "$output")/.pod-dmg.XXXXXX")
trap 'rm -rf "$work"' EXIT
stage="$work/stage"
dmg_out="$work/$(basename "$output")"
mkdir "$stage"
"$tools/macos-bundle.sh" "$binary" "$version" "$stage/Pod.app" --app-dir
ln -s /Applications "$stage/Applications"
hdiutil create -volname "Pod" -srcfolder "$stage" -ov -format UDZO "$dmg_out"

if [[ -n ${MACOS_SIGN_IDENTITY:-} ]]; then
    if [[ -n ${MACOS_SIGN_KEYCHAIN:-} ]]; then
        codesign --force --timestamp --keychain "$MACOS_SIGN_KEYCHAIN" --sign "$MACOS_SIGN_IDENTITY" "$dmg_out"
    else
        codesign --force --timestamp --sign "$MACOS_SIGN_IDENTITY" "$dmg_out"
    fi
    codesign --verify --verbose=2 "$dmg_out"
fi

if [[ -z ${ASC_KEY_ID:-} || -z ${ASC_ISSUER_ID:-} || -z ${ASC_PRIVATE_KEY_PATH:-} ]]; then
    echo "Warning: Apple notarization credentials are incomplete. The DMG will not be notarized." >&2
elif [[ -z ${MACOS_SIGN_IDENTITY:-} ]]; then
    echo "Warning: Developer ID signing is unavailable. The DMG will not be notarized." >&2
else
    xcrun notarytool submit "$dmg_out" --key "$ASC_PRIVATE_KEY_PATH" \
        --key-id "$ASC_KEY_ID" --issuer "$ASC_ISSUER_ID" --wait
    xcrun stapler staple "$dmg_out"
    xcrun stapler validate "$dmg_out"
    spctl --assess --type open --context context:primary-signature -v "$dmg_out"
fi
mv -f "$dmg_out" "$output"
echo "built $output"
