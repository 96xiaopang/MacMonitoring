#!/bin/bash
# Package a release entirely on this machine — no GitHub Actions, so no
# Actions minutes/storage are used; a Release's attached files don't count
# against Actions storage either.
#   scripts/release.sh                       → target/MacMonitoring-<version>-macos-<arch>.zip (+ .sha256)
#   scripts/release.sh --upload [notes.md]   # …and tag v<version> + create the GitHub Release
#                                            #   (HEAD must already be pushed; notes.md is prepended)
set -euo pipefail
cd "$(dirname "$0")/.."
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
scripts/build_app.sh
ZIP="target/MacMonitoring-$VERSION-macos-$(uname -m).zip"
# ditto keeps the bundle (signature included) intact; `zip -r` may not.
# --norsrc drops xattrs (quarantine, provenance) so the zip has no `._*`
# AppleDouble files (--noextattr only works together with --norsrc).
ditto -c -k --keepParent --norsrc --noqtn target/MacMonitoring.app "$ZIP"
shasum -a 256 "$ZIP" > "$ZIP.sha256"
echo "packaged $ZIP ($(du -h "$ZIP" | cut -f1))"; cat "$ZIP.sha256"

if [[ "${1:-}" == "--upload" ]]; then
	NOTES="$(mktemp /tmp/macmon-release-notes.XXXXXX)"
	{
		if [[ -n "${2:-}" ]]; then cat "$2"; echo; fi
		cat <<MD
## 安装

解压后把 \`MacMonitoring.app\` 拖进「应用程序」,双击启动;菜单栏会出现六个监控图标
(网络 / 传感器 / CPU / 内存 / 磁盘 / 电池),点击弹出面板,右键打开菜单与设置。

首次打开:本应用是 ad-hoc 签名(没有 Apple 开发者证书),从网上下载后 macOS 会拦一次——
在「系统设置 → 隐私与安全性」里点「仍要打开」,或在终端执行:

\`\`\`bash
xattr -dr com.apple.quarantine /Applications/MacMonitoring.app
\`\`\`

## 系统要求

- Apple Silicon(\`$(uname -m)\`),macOS 13+
- 使用 Bartender / Ice 等菜单栏管理器的,新图标默认在隐藏区,拖出来常驻即可

## 校验

\`\`\`
$(cat "$ZIP.sha256")
\`\`\`
MD
	} > "$NOTES"
	git tag -a "v$VERSION" -m "MacMonitoring $VERSION"
	git push origin "v$VERSION"
	gh release create "v$VERSION" "$ZIP" "$ZIP.sha256" \
		--title "MacMonitoring $VERSION" --notes-file "$NOTES"
	rm -f "$NOTES"
fi
