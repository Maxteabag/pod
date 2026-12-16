#!/usr/bin/env bash
# Wraps and signs a macOS clarp-slint binary for distribution:
#   desktop-rs/tools/macos-bundle.sh BINARY VERSION ZIP
#   desktop-rs/tools/macos-bundle.sh BINARY VERSION APP_PATH --app-dir
# Runs on macOS only (plutil, codesign, ditto); CI calls it.
set -euo pipefail
if [[ $# -ne 3 && ( $# -ne 4 || ${4:-} != --app-dir ) ]]; then
    echo "Usage: $0 BINARY VERSION ZIP | BINARY VERSION APP_PATH --app-dir" >&2
    exit 2
fi
binary=$1 version=$2 output=$3
app_name=Clarp.app
if [[ $# -eq 4 ]]; then
    app_name=$(basename "$output")
    if [[ $app_name != *.app || -e $output || -L $output ]]; then
        echo "Expected a new .app output path: $output" >&2
        exit 2
    fi
fi
root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d "${RUNNER_TEMP:-/var/tmp}/clarp-bundle.XXXXXX")
trap 'rm -rf "$work"' EXIT
app="$work/$app_name"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/clarp-slint"
chmod 755 "$app/Contents/MacOS/clarp-slint"

# The macOS app icon.
cp "$root/desktop-rs/macos/icon.icns" "$app/Contents/Resources/Clarp.icns"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleExecutable</key><string>clarp-slint</string>
    <key>CFBundleIdentifier</key><string>com.maxteabag.Clarp</string>
    <key>CFBundleName</key><string>Pod</string>
    <key>CFBundleDisplayName</key><string>Pod</string>
    <key>CFBundleIconFile</key><string>Clarp</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleShortVersionString</key><string>0.1.0</string>
    <key>CFBundleVersion</key><string>${version}</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSAppTransportSecurity</key>
    <dict>
        <key>NSAllowsLocalNetworking</key><true/>
        <key>NSExceptionDomains</key>
        <dict>
            <key>127.0.0.1</key>
            <dict>
                <key>NSExceptionAllowsInsecureHTTPLoads</key><true/>
            </dict>
        </dict>
    </dict>
    <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
    <key>NSMicrophoneUsageDescription</key><string>Pod records your voice when you dictate a message.</string>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist"

# Info.plist's words per language (the microphone question), one
# <lang>.lproj/InfoPlist.strings each; macOS picks the user's language.
for lproj in "$root"/desktop-rs/macos/*.lproj; do
    cp -R "$lproj" "$app/Contents/Resources/"
    plutil -lint "$app/Contents/Resources/$(basename "$lproj")/InfoPlist.strings"
done

if [[ -n ${MACOS_SIGN_IDENTITY:-} ]]; then
    sign() {
        if [[ -n ${MACOS_SIGN_KEYCHAIN:-} ]]; then
            set -- --keychain "$MACOS_SIGN_KEYCHAIN" "$@"
        fi
        codesign --force --options runtime --timestamp --sign "$MACOS_SIGN_IDENTITY" "$@"
    }

    # Sign embedded code from the inside out. The main executable is signed
    # with the enclosing app, which is the only item that needs microphone access.
    find "$app/Contents" -depth \( -type d \( -name '*.framework' -o -name '*.app' \
        -o -name '*.xpc' -o -name '*.appex' \) -o -type f \( -name '*.dylib' \
        -o -name '*.so' -o -perm -100 \) \) -print0 > "$work/nested-code"
    while IFS= read -r -d '' item; do
        if [[ $item == "$app/Contents/MacOS/clarp-slint" ]]; then
            continue
        fi
        if [[ -d $item || $(file -b "$item") == *Mach-O* ]]; then
            sign "$item"
        fi
    done < "$work/nested-code"
    sign --entitlements "$root/desktop-rs/macos/entitlements.plist" "$app"
else
    codesign --force --sign - --timestamp=none "$app"
fi
codesign --verify --deep --strict --verbose=2 "$app"
mkdir -p "$(dirname "$output")"
if [[ $# -eq 4 ]]; then
    mv "$app" "$output"
else
    rm -f "$output"
    ditto -c -k --sequesterRsrc --keepParent "$app" "$output"
fi
echo "bundled $output"
