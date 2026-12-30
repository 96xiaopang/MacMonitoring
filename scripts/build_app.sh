#!/bin/bash
# Build the release binary and wrap it in MacMonitoring.app (what the
# "launch at login" option needs: SMAppService registers an app bundle).
#   scripts/build_app.sh            → target/MacMonitoring.app
#   scripts/build_app.sh --install  → …and copy it to /Applications
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release "$@"
APP="target/MacMonitoring.app"
BIN_DIR="$APP/Contents/MacOS"
rm -rf "$APP"
mkdir -p "$BIN_DIR"
cp target/release/MacMonitoring "$BIN_DIR/"
cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key><string>zh_CN</string>
	<key>CFBundleExecutable</key><string>MacMonitoring</string>
	<key>CFBundleIdentifier</key><string>com.macmonitoring.app</string>
	<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
	<key>CFBundleName</key><string>MacMonitoring</string>
	<key>CFBundleDisplayName</key><string>MacMonitoring</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>0.1.0</string>
	<key>CFBundleVersion</key><string>1</string>
	<key>LSMinimumSystemVersion</key><string>13.0</string>
	<key>LSUIElement</key><true/>
	<key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
# Ad-hoc signature: SMAppService refuses unsigned bundles.
codesign --force --sign - "$APP" 2>/dev/null
echo "built $APP"
if [[ "${1:-}" == "--install" ]]; then
	rm -rf "/Applications/MacMonitoring.app"
	cp -R "$APP" /Applications/
	echo "installed /Applications/MacMonitoring.app"
fi
