#!/bin/bash
# Wrap an already-built binary in MacMonitoring.app and zip it for release:
#   scripts/package_app.sh <binary> <arch: arm64|x86_64> <out-dir>
# → <out-dir>/MacMonitoring.app, MacMonitoring-<version>-macos-<arch>.zip (+ .sha256)
# The version comes from Cargo.toml. Used by build_app.sh (local) and by the
# GitHub Actions release workflow (arm64 + Intel).
set -euo pipefail
cd "$(dirname "$0")/.."
BIN="${1:?usage: package_app.sh <binary> <arch> <out-dir>}"
ARCH="${2:?arch (arm64 / x86_64)}"
OUT="${3:?output dir}"
[[ -x "$BIN" ]] || { echo "no such binary: $BIN" >&2; exit 1; }
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
APP="$OUT/MacMonitoring.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/MacMonitoring"
# Finder / Launchpad / login items read the icon from the bundle.
scripts/make_icon.sh "$APP/Contents/Resources/AppIcon.icns"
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
ZIP="MacMonitoring-$VERSION-macos-$ARCH.zip"
# ditto keeps the bundle (signature included) intact; `zip -r` may not.
# --norsrc drops xattrs (quarantine, provenance) so the zip has no `._*`
# AppleDouble files (--noextattr only works together with --norsrc).
rm -f "$OUT/$ZIP" "$OUT/$ZIP.sha256"
ditto -c -k --keepParent --norsrc --noqtn "$APP" "$OUT/$ZIP"
(cd "$OUT" && shasum -a 256 "$ZIP" > "$ZIP.sha256")
echo "packaged $OUT/$ZIP ($(du -h "$OUT/$ZIP" | cut -f1))"; cat "$OUT/$ZIP.sha256"
