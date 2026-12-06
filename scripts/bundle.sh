#!/bin/sh
# Builds the Mac app: target/bundle/WhatsApp Rune.app. With --install it is also copied to
# ~/Applications. macOS only announces messages for an app that runs from a bundle.
#
#   scripts/bundle.sh             # build the bundle
#   scripts/bundle.sh --install   # build it and put it in ~/Applications
#   SIGN="Developer ID Application: …" scripts/bundle.sh   # sign with an identity
#
# Without SIGN the bundle is signed ad hoc, and macOS asks about notifications again after
# each rebuild.
set -eu
cd "$(dirname "$0")/.."

NAME="WhatsApp Rune"
ID="local.whatsapp-rune"
EXE="whatsapp-rune"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

cargo build --release

APP="target/bundle/$NAME.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "target/release/$EXE" "$APP/Contents/MacOS/$EXE"
cp assets/icon.icns "$APP/Contents/Resources/icon.icns"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$NAME</string>
  <key>CFBundleDisplayName</key><string>$NAME</string>
  <key>CFBundleIdentifier</key><string>$ID</string>
  <key>CFBundleExecutable</key><string>$EXE</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.social-networking</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST
codesign --force --sign "${SIGN:--}" "$APP"
echo "Built $APP"

if [ "${1:-}" = "--install" ]; then
  DEST="$HOME/Applications/$NAME.app"
  if pgrep -f "$DEST/Contents/MacOS/$EXE" >/dev/null; then
    echo "$NAME is running. Quit it, then run this again." >&2
    exit 1
  fi
  mkdir -p "$HOME/Applications"
  rm -rf "$DEST"
  ditto "$APP" "$DEST"
  echo "Installed $DEST"
fi
