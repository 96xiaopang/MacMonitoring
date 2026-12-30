#!/bin/bash
# Build the release binary and wrap it in MacMonitoring.app (what the
# "launch at login" option needs: SMAppService registers an app bundle, and
# the icon only exists for a bundle — a bare executable shows the generic one).
#   scripts/build_app.sh [--install] [cargo args…]
#     → target/MacMonitoring.app (+ release zip), with --install also /Applications
set -euo pipefail
cd "$(dirname "$0")/.."
INSTALL=0
CARGO_ARGS=()
for a in "$@"; do
	if [[ "$a" == "--install" ]]; then INSTALL=1; else CARGO_ARGS+=("$a"); fi
done
cargo build --release ${CARGO_ARGS[@]+"${CARGO_ARGS[@]}"}
scripts/package_app.sh target/release/MacMonitoring "$(uname -m)" target
if [[ "$INSTALL" == 1 ]]; then
	rm -rf "/Applications/MacMonitoring.app"
	cp -R target/MacMonitoring.app /Applications/
	echo "installed /Applications/MacMonitoring.app"
fi
