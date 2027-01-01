#!/usr/bin/env sh
# Copy the canonical shared web/desktop client module into the Tauri UI bundle.
# Run after editing web/shared/mypulse-shared.js. `cargo test -p mypulse-desktop`
# fails when the bundled copy drifts.
set -eu
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cp "$ROOT/web/shared/mypulse-shared.js" "$ROOT/crates/mypulse-desktop/ui/shared/mypulse-shared.js"
echo "synced web/shared/mypulse-shared.js -> crates/mypulse-desktop/ui/shared/mypulse-shared.js"
