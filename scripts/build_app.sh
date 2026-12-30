#!/bin/bash
# Build the release binary and wrap it in MacMonitoring.app (what the
# "launch at login" option needs: SMAppService registers an app bundle, and
# the icon only exists for a bundle — a bare executable shows the generic one).
#   scripts/build_app.sh [--install] [cargo args…]
#     → target/MacMonitoring.app, with --install also /Applications
set -euo pipefail
cd "$(dirname "$0")/.."
INSTALL=0
CARGO_ARGS=()
for a in "$@"; do
	if [[ "$a" == "--install" ]]; then INSTALL=1; else CARGO_ARGS+=("$a"); fi
done
cargo build --release ${CARGO_ARGS[@]+"${CARGO_ARGS[@]}"}
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
APP="target/MacMonitoring.app"
BIN_DIR="$APP/Contents/MacOS"
RES_DIR="$APP/Contents/Resources"
rm -rf "$APP"
mkdir -p "$BIN_DIR" "$RES_DIR"
cp target/release/MacMonitoring "$BIN_DIR/"
# Finder / Launchpad / login items read the icon from the bundle.
scripts/make_icon.sh "$RES_DIR/AppIcon.icns"
cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key><string>zh_CN</string>
	<key>CFBundleExecutable</key><string>MacMonitoring</string>
	<key>CFBundleIdentifier</key><string>com.macmonitoring.app</string>
	<key>CFBundleIconFile</key><string>AppIcon</string>
	<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
	<key>CFBundleName</key><string>MacMonitoring</string>
	<key>CFBundleDisplayName</key><string>MacMonitoring</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>__VERSION__</string>
	<key>CFBundleVersion</key><string>__VERSION__</string>
	<key>LSMinimumSystemVersion</key><string>13.0</string>
	<key>LSUIElement</key><true/>
	<key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
sed -i '' "s/__VERSION__/$VERSION/g" "$APP/Contents/Info.plist"
# Ad-hoc signature: SMAppService refuses unsigned bundles.
codesign --force --sign - "$APP" 2>/dev/null
echo "built $APP"
if [[ "$INSTALL" == 1 ]]; then
	rm -rf "/Applications/MacMonitoring.app"
	cp -R "$APP" /Applications/
	echo "installed /Applications/MacMonitoring.app"
fi
