#!/bin/bash
# assets/AppIcon.png (1024 px canvas: 824 px tile + shadow) → AppIcon.icns
#   scripts/make_icon.sh            → target/AppIcon.icns
#   scripts/make_icon.sh <out.icns>
set -euo pipefail
cd "$(dirname "$0")/.."
OUT="${1:-target/AppIcon.icns}"
WORK="$(mktemp -d /tmp/macmon-iconset.XXXXXX)"
SET="$WORK/AppIcon.iconset"
mkdir -p "$SET"
for s in 16 32 128 256 512; do
  sips -z "$s" "$s" assets/AppIcon.png --out "$SET/icon_${s}x${s}.png" >/dev/null
  sips -z "$((s * 2))" "$((s * 2))" assets/AppIcon.png --out "$SET/icon_${s}x${s}@2x.png" >/dev/null
done
mkdir -p "$(dirname "$OUT")"
iconutil -c icns "$SET" -o "$OUT"
rm -rf "$WORK"
echo "icon: $OUT"
