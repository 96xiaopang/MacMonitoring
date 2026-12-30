#!/bin/bash
# Wrap an already-built binary for release, following the GPUI Kit packaging
# guide (https://gpui-kit.com/zh-CN/docs/packaging):
#   scripts/package_app.sh <binary> <arch: arm64|x86_64> <out-dir>
# → <out-dir>/MacMonitoring.app
#   MacMonitoring-<version>-macos-<arch>.dmg   installer: the .app + a link to /Applications
#   MacMonitoring-<version>-macos-<arch>.zip   the same .app, for manual unzip
#   <each of the above>.sha256
# The version comes from Cargo.toml. Used by build_app.sh (local) and by the
# GitHub Actions release workflow (arm64 + Intel).
set -euo pipefail
cd "$(dirname "$0")/.."
BIN="${1:?usage: package_app.sh <binary> <arch> <out-dir>}"
ARCH="${2:?arch (arm64 / x86_64)}"
OUT="${3:?output dir}"
[[ -x "$BIN" ]] || { echo "no such binary: $BIN" >&2; exit 1; }
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
NAME="MacMonitoring-$VERSION-macos-$ARCH"
mkdir -p "$OUT"

# --- .app: Contents/Info.plist, MacOS/, Resources/ ---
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
plutil -lint "$APP/Contents/Info.plist"
# Ad-hoc signature (SMAppService refuses unsigned bundles). The guide is
# explicit that this is only good for local testing: public distribution needs
# a Developer ID signature plus notarization.
codesign --force --sign - "$APP" 2>/dev/null
codesign --verify --deep --strict "$APP"

rm -f "$OUT/$NAME".dmg "$OUT/$NAME".zip "$OUT/$NAME".*.sha256
# --- .dmg: the verified .app in a staging dir, plus a link to /Applications ---
DMG_ROOT="$(mktemp -d /tmp/macmon-dmg-root.XXXXXX)"
cp -R "$APP" "$DMG_ROOT/MacMonitoring.app"
ln -s /Applications "$DMG_ROOT/Applications"
hdiutil create -volname MacMonitoring -srcfolder "$DMG_ROOT" -format UDZO -ov "$OUT/$NAME.dmg" -quiet
rm -rf "$DMG_ROOT"
# --- .zip: ditto keeps the bundle intact; --norsrc drops xattrs so the zip
#     has no `._*` AppleDouble files (--noextattr only works with --norsrc) ---
ditto -c -k --keepParent --norsrc --noqtn "$APP" "$OUT/$NAME.zip"

# --- checks from the guide's "发布前验证" that can run on the build machine ---
hdiutil verify -quiet "$OUT/$NAME.dmg"
MNT="$(mktemp -d /tmp/macmon-dmg-mnt.XXXXXX)"
hdiutil attach "$OUT/$NAME.dmg" -readonly -nobrowse -noautoopen -mountpoint "$MNT" -quiet
codesign --verify --deep --strict "$MNT/MacMonitoring.app"
got="$(lipo -archs "$MNT/MacMonitoring.app/Contents/MacOS/MacMonitoring")"
[[ "$got" == "$ARCH" ]] || { echo "dmg holds a $got binary, expected $ARCH" >&2; exit 1; }
[[ "$(readlink "$MNT/Applications")" == "/Applications" ]] || { echo "dmg lacks the /Applications link" >&2; exit 1; }
hdiutil detach "$MNT" -quiet && rmdir "$MNT"
(cd "$OUT" && shasum -a 256 "$NAME.dmg" "$NAME.zip" | while read -r sum f; do echo "$sum  $f" > "$f.sha256"; done)
echo "packaged $OUT/$NAME.dmg ($(du -h "$OUT/$NAME.dmg" | cut -f1)) and $NAME.zip"; cat "$OUT/$NAME".*.sha256
