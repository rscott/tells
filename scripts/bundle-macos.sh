#!/bin/sh
# Build Tells.app and sign it with a stable identity.
#
# macOS ties the Accessibility grant to the code signature, so every build
# must be signed with the same identity and bundle id, or the grant is lost.
#
#   scripts/bundle-macos.sh            # release build -> target/Tells.app
#   TELLS_SIGN_ID="..." scripts/bundle-macos.sh
#
# Used by scripts/package-macos.sh with these (all optional; the defaults
# are the dev flow above):
#   TELLS_BIN_DIR=dir        take tells, tells-ocr, tells-host from dir
#                            instead of running cargo build
#   TELLS_APP=path           where to write the bundle (default target/Tells.app)
#   TELLS_SIGN_FLAGS="..."   extra codesign flags (default --timestamp=none)
#   TELLS_ENTITLEMENTS=file  entitlements for the main app (default
#                            packaging/entitlements.plist)
#   TELLS_RESOURCES=dir      copied into Contents/Resources before signing
#   TELLS_NO_HOST_REGISTER=1 don't write Chrome's native-host manifest
set -eu

cd "$(dirname "$0")/.."
# Default identity: the first "Apple Development", else "Developer ID
# Application", else ad-hoc ("-"). Set TELLS_SIGN_ID to pick another.
identities="$(security find-identity -v -p codesigning 2>/dev/null || true)"
pick() { printf '%s\n' "$identities" | sed -n "s/.*\"\\($1[^\"]*\\)\".*/\\1/p" | head -1; }
SIGN_ID="${TELLS_SIGN_ID:-$(pick 'Apple Development')}"
[ -n "$SIGN_ID" ] || SIGN_ID="$(pick 'Developer ID Application')"
[ -n "$SIGN_ID" ] || SIGN_ID="-"
BUNDLE_ID="com.rscott.tells"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
# Build number: commit count plus packaging/build-base, so a fresh clone or
# repo keeps numbering above builds already installed.
BUILD="$(( $(cat packaging/build-base 2>/dev/null || echo 0) + $(git rev-list --count HEAD 2>/dev/null || echo 1) ))"
APP="${TELLS_APP:-target/Tells.app}"
SIGN_FLAGS="${TELLS_SIGN_FLAGS:---timestamp=none}"
BIN="${TELLS_BIN_DIR:-}"
if [ -z "$BIN" ]; then
  cargo build --release -p tells
  BIN=target/release
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN"/tells "$APP/Contents/MacOS/tells"
# OCR helper (Google Docs); started on demand, quits when idle.
cp "$BIN"/tells-ocr "$APP/Contents/MacOS/tells-ocr"
# Chrome extension's native-messaging host.
cp "$BIN"/tells-host "$APP/Contents/MacOS/tells-host"

# App icon, compiled from packaging/icon/Tells.icon by scripts/build-icon-macos.sh.
# Assets.car carries the layered icon macOS 26+ renders (light, dark, tinted,
# clear); Tells.icns is the flat fallback for older macOS and the Finder.
cp packaging/icon/mac/Assets.car "$APP/Contents/Resources/Assets.car"
cp packaging/icon/mac/Tells.icns "$APP/Contents/Resources/Tells.icns"

if [ -n "${TELLS_RESOURCES:-}" ]; then
  ditto "$TELLS_RESOURCES" "$APP/Contents/Resources"
fi

# Safari extension (Contents/PlugIns/TellsSafari.appex): a native handler
# that passes messages to the app's socket, and the web extension: the files
# every Tells extension shares (extensions/shared), Safari's manifest and
# background (extensions/safari-mac) and Chrome's icons. Built for the same
# architectures as the app.
APPEX="$APP/Contents/PlugIns/TellsSafari.appex"
mkdir -p "$APPEX/Contents/MacOS" "$APPEX/Contents/Resources"
SWIFT_TMP="$(mktemp -d)"
handlers=""
for a in $(lipo -archs "$APP/Contents/MacOS/tells"); do
  xcrun swiftc -O -module-name TellsSafari -parse-as-library -application-extension \
    -target "$a-apple-macos13.0" -Xlinker -e -Xlinker _NSExtensionMain \
    extensions/safari-mac/SafariWebExtensionHandler.swift -o "$SWIFT_TMP/TellsSafari-$a"
  handlers="$handlers $SWIFT_TMP/TellsSafari-$a"
done
# shellcheck disable=SC2086 # one path per architecture
lipo -create $handlers -output "$APPEX/Contents/MacOS/TellsSafari"
rm -rf "$SWIFT_TMP"
for f in content.js content.css popup.html popup.css popup.js robot.js; do
  cp "extensions/shared/$f" "$APPEX/Contents/Resources/$f"
done
cp extensions/safari-mac/manifest.json extensions/safari-mac/background.js "$APPEX/Contents/Resources/"
for f in icon-48.png icon-128.png toolbar-16.png toolbar-32.png; do
  cp "extensions/chrome/$f" "$APPEX/Contents/Resources/$f"
done
cat > "$APPEX/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID.safari</string>
  <key>CFBundleName</key><string>Tells</string>
  <key>CFBundleDisplayName</key><string>Tells</string>
  <key>CFBundleExecutable</key><string>TellsSafari</string>
  <key>CFBundlePackageType</key><string>XPC!</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$BUILD</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHumanReadableDescription</key><string>Marks AI-typical writing on web pages. Text is checked on this Mac by the Tells app, never sent anywhere.</string>
  <key>NSExtension</key>
  <dict>
    <key>NSExtensionPointIdentifier</key><string>com.apple.Safari.web-extension</string>
    <key>NSExtensionPrincipalClass</key><string>TellsSafari.SafariWebExtensionHandler</string>
  </dict>
</dict>
</plist>
PLIST

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleName</key><string>Tells</string>
  <key>CFBundleDisplayName</key><string>Tells</string>
  <key>CFBundleExecutable</key><string>tells</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleIconFile</key><string>Tells</string>
  <key>CFBundleIconName</key><string>Tells</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$BUILD</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSAppleEventsUsageDescription</key><string>Tells reads the text of every slide in the open Keynote deck so it can score the whole deck without you paging through it. The text is checked on this Mac and never stored.</string>
</dict>
</plist>
PLIST

# shellcheck disable=SC2086 # SIGN_FLAGS is a list of flags
codesign --force --sign "$SIGN_ID" --identifier "$BUNDLE_ID.ocr" $SIGN_FLAGS "$APP/Contents/MacOS/tells-ocr"
# shellcheck disable=SC2086
codesign --force --sign "$SIGN_ID" --identifier "$BUNDLE_ID.host" $SIGN_FLAGS "$APP/Contents/MacOS/tells-host"
# shellcheck disable=SC2086
codesign --force --sign "$SIGN_ID" --identifier "$BUNDLE_ID.safari" $SIGN_FLAGS \
  --entitlements extensions/safari-mac/TellsSafari.entitlements "$APPEX"
# shellcheck disable=SC2086
codesign --force --sign "$SIGN_ID" --identifier "$BUNDLE_ID" $SIGN_FLAGS \
  --entitlements "${TELLS_ENTITLEMENTS:-packaging/entitlements.plist}" "$APP"
codesign --verify --strict "$APP"
if [ -n "${TELLS_NO_HOST_REGISTER:-}" ]; then
  echo "built $APP ($VERSION build $BUILD), signed by: $SIGN_ID"
  exit 0
fi
# Register the host with Chrome for the extension: the unpacked one in
# extensions/chrome (id fixed by the "key" in its manifest) and the Chrome
# Web Store one. Keep EXT_IDS in crates/tells/src/setup.rs the same.
EXT_IDS="mhpjpgeahlbanbkcjjcnicjajmldbeid iidcoblamjmeodjaopjcfjgklbaoinoe"
ORIGINS=""
for id in $EXT_IDS; do ORIGINS="$ORIGINS${ORIGINS:+, }\"chrome-extension://$id/\""; done
HOSTS="$HOME/Library/Application Support/Google/Chrome/NativeMessagingHosts"
mkdir -p "$HOSTS"
cat > "$HOSTS/com.rscott.tells.json" <<JSON
{
  "name": "com.rscott.tells",
  "description": "Tells: checks page text against the Tells rules",
  "path": "$(pwd)/$APP/Contents/MacOS/tells-host",
  "type": "stdio",
  "allowed_origins": [$ORIGINS]
}
JSON

echo "built $APP ($VERSION build $BUILD), signed by: $SIGN_ID"
