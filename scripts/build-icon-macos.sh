#!/bin/sh
# Recompile the app icon after editing packaging/icon/Tells.icon in Icon Composer.
#
#   scripts/build-icon-macos.sh
#
# Writes packaging/icon/mac/Assets.car (layered icon for macOS 26+),
# packaging/icon/mac/Tells.icns (every size 16-1024, for older macOS),
# packaging/icon/windows/Tells.ico (embedded in tells.exe by
# crates/tells/build.rs), the Chrome/Safari extension icons
# extensions/chrome/icon-48.png and icon-128.png, and fresh PNG renders in
# packaging/icon/renders/ (web favicons, previews).
# Needs Xcode 26 or later (actool, and ictool inside Icon Composer) and node.
set -eu
cd "$(dirname "$0")/.."
# Absolute paths: actool hands off to a long-lived server whose working
# directory is wherever it was first started, so relative paths can resolve
# into some other checkout.
ICON="$PWD/packaging/icon/Tells.icon"
OUT="$PWD/packaging/icon"
# Icon Composer ships inside Xcode.app/Contents/Applications, next to
# Contents/Developer (what xcode-select -p prints). Xcode's own
# Developer/usr/bin/ictool is a different, actool-style tool.
ICTOOL="${ICTOOL:-$(dirname "$(xcode-select -p)")/Applications/Icon Composer.app/Contents/Executables/ictool}"
if [ ! -x "$ICTOOL" ]; then
  echo "ictool not found at $ICTOOL (set ICTOOL=...)" >&2
  exit 1
fi
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

mkdir -p "$OUT/mac" "$OUT/windows" "$OUT/renders" "$TMP/mac"
xcrun actool "$ICON" --compile "$TMP/mac" --app-icon Tells \
  --platform macosx --target-device mac --minimum-deployment-target 13.0 \
  --output-partial-info-plist "$TMP/mac/partial.plist" \
  --output-format human-readable-text --notices --warnings --errors
cp "$TMP/mac/Assets.car" "$OUT/mac/Assets.car"

# Flat renders: one 1024 per appearance, plus favicon sizes.
for a in Default Dark TintedLight TintedDark ClearLight ClearDark; do
  "$ICTOOL" "$ICON" --export-image --output-file "$OUT/renders/tells-$a-1024.png" \
    --platform macOS --rendition "$a" --width 1024 --height 1024 --scale 1
done
for s in 512 256 192 180 128 64 48 32 24 16; do
  sips -z "$s" "$s" "$OUT/renders/tells-Default-1024.png" --out "$OUT/renders/tells-light-$s.png" >/dev/null
done

# Full .icns for macOS before 26, which ignores Assets.car's layered icon.
SET="$TMP/Tells.iconset"; mkdir -p "$SET"
for s in 16 32 128 256 512; do
  sips -z "$s" "$s" "$OUT/renders/tells-Default-1024.png" --out "$SET/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2))
  sips -z "$d" "$d" "$OUT/renders/tells-Default-1024.png" --out "$SET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$SET" -o "$OUT/mac/Tells.icns"

# Windows .ico: the same light render at the sizes Explorer and the taskbar use.
R="$OUT/renders/tells-light"
node scripts/build-ico.mjs "$OUT/windows/Tells.ico" \
  "$R-16.png" "$R-24.png" "$R-32.png" "$R-48.png" "$R-64.png" "$R-256.png"

# Extensions page / Safari settings / popup header icons: the app icon. The
# macOS render already has Apple's margin, close to Chrome's 96-in-128 guide.
cp "$R-128.png" extensions/chrome/icon-128.png
cp "$R-48.png" extensions/chrome/icon-48.png
echo "icon rebuilt in $OUT"
