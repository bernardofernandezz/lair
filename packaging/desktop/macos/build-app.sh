#!/bin/sh
# Builds a standalone macOS menu bar app bundle (lair.app) using swiftc — no Xcode project needed.
# Usage: ./build-app.sh [output-path]   (default: ./lair.app)
set -eu

dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
out=${1:-"$dir/lair.app"}

if ! command -v swiftc >/dev/null 2>&1; then
  echo "swiftc not found. Install the Apple Command Line Tools first:" >&2
  echo "  xcode-select --install" >&2
  exit 1
fi

mkdir -p "$out/Contents/MacOS" "$out/Contents/Resources"

echo "Compiling LairTray.swift..."
swiftc -O -framework Cocoa "$dir/LairTray.swift" -o "$out/Contents/MacOS/lair-tray"
chmod +x "$out/Contents/MacOS/lair-tray"

cat > "$out/Contents/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>lair</string>
    <key>CFBundleDisplayName</key>
    <string>lair</string>
    <key>CFBundleIdentifier</key>
    <string>dev.lair.tray</string>
    <key>CFBundleVersion</key>
    <string>1.0.0</string>
    <key>CFBundleShortVersionString</key>
    <string>1.0.0</string>
    <key>CFBundleExecutable</key>
    <string>lair-tray</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>LSMinimumSystemVersion</key>
    <string>12.0</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

echo "Built $out"
echo
echo "Next steps:"
echo "  open \"$out\"                          # run it now"
echo "  cp -R \"$out\" /Applications/lair.app  # install for Spotlight and Login Items"
