#!/bin/sh
# Builds the Mac app and puts it in /Applications, replacing the copy that is there. A running
# copy is quit first and opened again afterwards.
#
#   scripts/install.sh
#   SIGN="Developer ID Application: …" scripts/install.sh   # sign with an identity
set -eu
cd "$(dirname "$0")/.."

NAME="WhatsApp Rune"
EXE="whatsapp-rune"
APP="target/bundle/$NAME.app"
DEST="/Applications/$NAME.app"

scripts/bundle.sh

running=false
if pgrep -f "$DEST/Contents/MacOS/$EXE" >/dev/null; then
  running=true
  echo "Quitting $NAME…"
  osascript -e "tell application \"$DEST\" to quit" >/dev/null 2>&1 || true
  # Give it up to 10 seconds to close on its own.
  i=0
  while pgrep -f "$DEST/Contents/MacOS/$EXE" >/dev/null; do
    i=$((i + 1))
    if [ "$i" -ge 20 ]; then
      echo "$NAME did not quit. Quit it, then run this again." >&2
      exit 1
    fi
    sleep 0.5
  done
fi

rm -rf "$DEST"
ditto "$APP" "$DEST"
echo "Installed $DEST"

if [ "$running" = true ]; then
  open "$DEST"
fi
