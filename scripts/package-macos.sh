#!/bin/bash
# Build an installer disk image of Tells for another Mac:
#   dist/Tells-<version>-<build>.dmg
# with Tells.app (to drag onto the Applications link next to it), README.md
# and uninstall.sh (see packaging/). The app carries the model versions and
# the Chrome extension in Contents/Resources and puts them in place itself
# on launch (crates/tells/src/setup.rs).
#
#   scripts/package-macos.sh                 # every model under models/
#   scripts/package-macos.sh --models work2,msg3
#   scripts/package-macos.sh --models new --default new   # a release
#   scripts/package-macos.sh --no-models
#
# --default writes the bundled models.json choosing that version; without it,
# the choice made on this Mac is used when its models are included.
#
# Environment (all optional):
#   TELLS_SIGN_ID=...      signing identity; default: the first "Developer ID
#                          Application", else "Apple Development", else ad-hoc
#                          ("-" forces ad-hoc)
#   TELLS_NOTARIZE=0       skip notarization (only done with Developer ID)
#   TELLS_NOTARY_PROFILE   notarytool keychain profile (default tells-notary)
#   TELLS_MODELS_ROOT      where the models come from
#                          (default ~/Library/Application Support/Tells)
#   TELLS_ARCHS            "arm64" to skip the Intel build
#
# Nothing is written to ~/Library: the app registers its Chrome native host
# when it's opened on the target Mac.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"
export PATH="$HOME/.cargo/bin:$PATH"

MODELS="all"
DEFAULT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --models) MODELS="${2:?--models needs a,b,c}"; shift 2 ;;
    --models=*) MODELS="${1#--models=}"; shift ;;
    --default) DEFAULT="${2:?--default needs a model name}"; shift 2 ;;
    --default=*) DEFAULT="${1#--default=}"; shift ;;
    --no-models) MODELS=""; shift ;;
    -h|--help) sed -n '2,26p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
# Build number: commit count plus packaging/build-base, so a fresh clone or
# repo keeps numbering above builds already installed.
BUILD="$(( $(cat packaging/build-base 2>/dev/null || echo 0) + $(git rev-list --count HEAD 2>/dev/null || echo 1) ))"
MODELS_ROOT="${TELLS_MODELS_ROOT:-$HOME/Library/Application Support/Tells}"
OUT="target/package"
STAGE="$OUT/stage"
DMG="dist/Tells-$VERSION-$BUILD.dmg"

# --- Signing identity -------------------------------------------------------
identities="$(security find-identity -v -p codesigning 2>/dev/null || true)"
pick() { printf '%s\n' "$identities" | sed -n "s/.*\"\\($1[^\"]*\\)\".*/\\1/p" | head -1; }
SIGN_ID="${TELLS_SIGN_ID:-$(pick 'Developer ID Application')}"
[ -n "$SIGN_ID" ] || SIGN_ID="$(pick 'Apple Development')"
[ -n "$SIGN_ID" ] || SIGN_ID="-"
case "$SIGN_ID" in
  "Developer ID Application"*)
    DEVID=1
    SIGN_FLAGS="--options runtime --timestamp" ;;
  *)
    DEVID=0
    SIGN_FLAGS="--timestamp=none" ;;
esac
echo "signing with: $SIGN_ID"

# --- Binaries (universal when the Intel target is installed) ---------------
ARCHS="${TELLS_ARCHS:-}"
if [ -z "$ARCHS" ]; then
  if rustup target list --installed 2>/dev/null | grep -qx x86_64-apple-darwin; then
    ARCHS="arm64 x86_64"
  else
    ARCHS="arm64"
    echo "note: x86_64-apple-darwin not installed; building Apple silicon only" >&2
  fi
fi
BIN="$OUT/bin"
rm -rf "$BIN"
mkdir -p "$BIN"
built=()
for a in $ARCHS; do
  case "$a" in
    arm64) t=aarch64-apple-darwin ;;
    x86_64) t=x86_64-apple-darwin ;;
    *) echo "unknown arch $a" >&2; exit 2 ;;
  esac
  if cargo build --release -p tells --target "$t"; then
    built+=("$t")
  elif [ "$a" = x86_64 ]; then
    echo "warning: Intel build failed; shipping Apple silicon only" >&2
  else
    exit 1
  fi
done
for b in tells tells-ocr tells-host; do
  inputs=()
  for t in "${built[@]}"; do inputs+=("target/$t/release/$b"); done
  lipo -create "${inputs[@]}" -output "$BIN/$b"
  lipo -info "$BIN/$b"
done

# --- App resources: models and the Chrome extension -------------------------
RES="$OUT/resources"
rm -rf "$RES"
mkdir -p "$RES"
# Models: each version folder as-is (mtimes kept: the app falls back to the
# newest one of a kind). The older single folders slide-model/message-model
# are only read when models/ is empty, so they're left out.
included=()
if [ -n "$MODELS" ]; then
  if [ "$MODELS" = all ]; then
    names=()
    for d in "$MODELS_ROOT/models"/*/; do
      [ -f "$d/model.safetensors" ] && names+=("$(basename "$d")")
    done
  else
    IFS=, read -r -a names <<<"$MODELS"
  fi
  for n in "${names[@]}"; do
    src="$MODELS_ROOT/models/$n"
    if [ ! -f "$src/model.safetensors" ] || [ ! -f "$src/tells.json" ]; then
      echo "no model named $n in $MODELS_ROOT/models" >&2
      exit 1
    fi
    mkdir -p "$RES/Models"
    rsync -a --exclude .DS_Store "$src/" "$RES/Models/$n/"
    included+=("$n")
  done
  # The menu choice made on this Mac, as the default for a fresh install,
  # when every model it names is included.
  sel="$MODELS_ROOT/models.json"
  if [ -n "$DEFAULT" ]; then
    [ -d "$RES/Models/$DEFAULT" ] || { echo "--default $DEFAULT is not among the models" >&2; exit 1; }
    printf '{"slide":"%s","message":"%s"}\n' "$DEFAULT" "$DEFAULT" > "$RES/Models/models.json"
  elif [ -f "$sel" ] && python3 - "$sel" "${included[@]}" <<'PY'
import json, sys
sel = json.load(open(sys.argv[1]))
have = set(sys.argv[2:])
ok = all(v is None or v == "@slide" or v in have for v in sel.values())
sys.exit(0 if ok else 1)
PY
  then
    cp "$sel" "$RES/Models/models.json"
  fi
fi

rsync -a --exclude .DS_Store "extensions/chrome/" "$RES/ChromeExtension/"

# --- Stage: the app (resources sealed by its signature) and the dmg's files -
rm -rf "$STAGE"
mkdir -p "$STAGE" dist
TELLS_APP="$STAGE/Tells.app" TELLS_BIN_DIR="$BIN" TELLS_SIGN_ID="$SIGN_ID" \
  TELLS_SIGN_FLAGS="$SIGN_FLAGS" TELLS_ENTITLEMENTS="$ROOT/packaging/entitlements.plist" \
  TELLS_RESOURCES="$RES" TELLS_NO_HOST_REGISTER=1 sh scripts/bundle-macos.sh
ln -s /Applications "$STAGE/Applications"
cp packaging/README.md "$STAGE/README.md"
cp packaging/uninstall.sh "$STAGE/uninstall.sh"
cp LICENSE MODEL_LICENSE.md "$STAGE/"
chmod +x "$STAGE/uninstall.sh"

# --- Disk image -------------------------------------------------------------
rm -f "$DMG"
# hdiutil's own size estimate for -srcfolder can come up short ("No space
# left on device"), so give it the size: contents plus 20% and 20 MB.
size_mb=$(( $(du -sm "$STAGE" | cut -f1) * 12 / 10 + 20 ))
hdiutil create -volname Tells -srcfolder "$STAGE" -size "${size_mb}m" -format UDZO -ov "$DMG" 2>&1 \
  | grep -v "is deprecated" || true
[ -f "$DMG" ] || { echo "hdiutil create failed" >&2; exit 1; }
if [ "$SIGN_ID" != "-" ]; then
  # shellcheck disable=SC2086
  codesign --force --sign "$SIGN_ID" $([ "$DEVID" = 1 ] && echo --timestamp) "$DMG"
fi

# --- Notarize ---------------------------------------------------------------
if [ "$DEVID" = 1 ] && [ "${TELLS_NOTARIZE:-1}" != 0 ]; then
  profile="${TELLS_NOTARY_PROFILE:-tells-notary}"
  echo "notarizing $DMG (profile $profile)..."
  result="$(xcrun notarytool submit "$DMG" --keychain-profile "$profile" --wait --output-format json)"
  echo "$result"
  status="$(printf '%s' "$result" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("status",""))')"
  if [ "$status" != Accepted ]; then
    id="$(printf '%s' "$result" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("id",""))')"
    [ -n "$id" ] && xcrun notarytool log "$id" --keychain-profile "$profile" >&2
    echo "notarization: $status" >&2
    exit 1
  fi
  xcrun stapler staple "$DMG"
  xcrun stapler validate "$DMG"
else
  echo "not notarized (identity: $SIGN_ID, TELLS_NOTARIZE=${TELLS_NOTARIZE:-1})"
fi

echo
echo "$DMG ($(du -h "$DMG" | cut -f1)), Tells $VERSION build $BUILD"
echo "architectures: ${built[*]}"
echo "models: ${included[*]:-none}"
