#!/usr/bin/env sh
# Start a local MyPulse reference server for development.
# Usage: scripts/dev-server.sh [--bind 127.0.0.1:8787] [--data-dir ./dev-data]
set -eu
BIND="127.0.0.1:8787"
DATA_DIR="./dev-data"
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
while [ $# -gt 0 ]; do
  case "$1" in
    --bind) BIND="$2"; shift 2;;
    --data-dir) DATA_DIR="$2"; shift 2;;
    *) echo "unknown option: $1" >&2; exit 2;;
  esac
done
mkdir -p "$DATA_DIR"
export MYPULSE_SERVER_DB="$DATA_DIR/mypulse.db"
export MYPULSE_ADMIN_TOKEN="${MYPULSE_ADMIN_TOKEN:-dev-admin-token}"
export MYPULSE_DASHBOARD_TOKEN="${MYPULSE_DASHBOARD_TOKEN:-}"
export MYPULSE_GITHUB_WEBHOOK_SECRET="${MYPULSE_GITHUB_WEBHOOK_SECRET:-}"
if [ -x "$ROOT_DIR/target/release/mypulse-server" ]; then
  BIN="$ROOT_DIR/target/release/mypulse-server"
else
  BIN="$ROOT_DIR/target/debug/mypulse-server"
fi
if [ ! -x "$BIN" ]; then
  echo "mypulse-server not built; run: cargo build --release" >&2
  exit 1
fi
echo "Starting MyPulse dev server on http://$BIND (admin token: $MYPULSE_ADMIN_TOKEN)"
echo "Dashboard: http://$BIND/dashboard"
exec "$BIN" serve --bind "$BIND" --db "$MYPULSE_SERVER_DB" --admin-token "$MYPULSE_ADMIN_TOKEN"
