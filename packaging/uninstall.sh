#!/bin/bash
# Remove Tells:
#   bash /Volumes/Tells/uninstall.sh          # asks before deleting models and settings
#   bash /Volumes/Tells/uninstall.sh --all    # removes everything, no questions
#
# For testing (nothing outside these folders is touched):
#   TELLS_INSTALL_HOME=dir   home folder (default $HOME)
#   TELLS_APPS_DIR=dir       folder holding Tells.app (default: /Applications
#                            and ~/Applications)
set -euo pipefail

ALL=0
[ "${1:-}" = "--all" ] && ALL=1

H="${TELLS_INSTALL_HOME:-$HOME}"
if [ -n "${TELLS_APPS_DIR:-}" ]; then
  apps=("$TELLS_APPS_DIR")
else
  apps=(/Applications "$H/Applications")
fi
SUPPORT="$H/Library/Application Support/Tells"
HOST_JSON="$H/Library/Application Support/Google/Chrome/NativeMessagingHosts/com.rscott.tells.json"

removed=()
for a in "${apps[@]}"; do
  app="$a/Tells.app"
  [ -d "$app" ] || continue
  if pgrep -f "$app/Contents/MacOS/" >/dev/null 2>&1; then
    echo "Quitting Tells..."
    pkill -f "$app/Contents/MacOS/" || true
    sleep 1
  fi
  rm -rf "$app"
  removed+=("$app")
  echo "Removed $app"
done

# The Chrome helper registration, when it points at an app removed here (a
# build run from somewhere else keeps its registration).
if [ -f "$HOST_JSON" ]; then
  for app in "${removed[@]}"; do
    if grep -qF "\"$app/Contents/MacOS/tells-host\"" "$HOST_JSON"; then
      rm -f "$HOST_JSON"
      echo "Removed the Chrome helper registration"
      break
    fi
  done
fi

if [ -d "$SUPPORT/chrome-extension" ]; then
  rm -rf "$SUPPORT/chrome-extension"
  echo "Removed $SUPPORT/chrome-extension"
fi

if [ -d "$SUPPORT" ]; then
  wipe=$ALL
  if [ "$wipe" = 0 ] && { : </dev/tty; } 2>/dev/null; then
    printf 'Also delete your models, rules and settings in %s? [y/N] ' "$SUPPORT"
    read -r answer </dev/tty || answer=""
    case "$answer" in y|Y|yes|YES) wipe=1 ;; esac
  fi
  if [ "$wipe" = 1 ]; then
    rm -rf "$SUPPORT" "$H/Library/Logs/Tells"
    echo "Removed $SUPPORT and the Tells logs"
  else
    echo "Kept models and settings in $SUPPORT"
  fi
fi

cat <<'EOF'

Left for you to do:
- Chrome: chrome://extensions > Tells > Remove.
- Permissions: System Settings > Privacy & Security > Accessibility and
  Screen Recording > select Tells > minus button. Or in Terminal:
    tccutil reset Accessibility com.rscott.tells
    tccutil reset ScreenCapture com.rscott.tells
EOF
