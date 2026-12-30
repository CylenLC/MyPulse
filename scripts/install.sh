#!/usr/bin/env sh
# Install MyPulse client binaries and (optionally) register + start the daemon.
#
# Usage:
#   scripts/install.sh [--prefix DIR] [--server URL] [--token TOKEN] [--roots DIRS] [--no-start] [--yes]
#
# Defaults: PREFIX=$HOME/.local, binaries are taken from target/release (or from
# $BIN_DIR). No administrator privileges are required.
set -eu

PREFIX="${PREFIX:-$HOME/.local}"
SERVER=""
TOKEN=""
ROOTS=""
NO_START=0
YES=0
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
BIN_DIR="${BIN_DIR:-$ROOT_DIR/target/release}"

while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) PREFIX="$2"; shift 2;;
    --server) SERVER="$2"; shift 2;;
    --token) TOKEN="$2"; shift 2;;
    --roots) ROOTS="$2"; shift 2;;
    --no-start) NO_START=1; shift;;
    --yes|-y) YES=1; shift;;
    -h|--help) sed -n '2,12p' "$0"; exit 0;;
    *) echo "unknown option: $1" >&2; exit 2;;
  esac
done

case "$(uname -s)" in
  Darwin|Linux) ;;
  *) echo "MyPulse client supports macOS and Linux in v0.1 (detected $(uname -s))" >&2; exit 1;;
esac

for b in mypulse mypulse-daemon; do
  if [ ! -x "$BIN_DIR/$b" ]; then
    echo "missing $BIN_DIR/$b — build first: cargo build --release" >&2
    exit 1
  fi
done

mkdir -p "$PREFIX/bin"
install -m 755 "$BIN_DIR/mypulse" "$PREFIX/bin/mypulse"
install -m 755 "$BIN_DIR/mypulse-daemon" "$PREFIX/bin/mypulse-daemon"
echo "Installed mypulse and mypulse-daemon to $PREFIX/bin"
case ":$PATH:" in
  *":$PREFIX/bin:"*) ;;
  *) echo "Add $PREFIX/bin to your PATH:  export PATH=\"$PREFIX/bin:\$PATH\"" ;;
esac

MYPULSE="$PREFIX/bin/mypulse"
if [ ! -f "$HOME/Library/Application Support/MyPulse/config.toml" ] && [ ! -f "${XDG_DATA_HOME:-$HOME/.local/share}/mypulse/config.toml" ]; then
  echo
  echo "Next: initialize MyPulse with your server URL and a one-time enrollment token:"
  echo "  mypulse init --server ${SERVER:-https://pulse.example.com} --token <enrollment-token>"
  echo "  mypulse install    # start automatically at login (launchd / systemd --user)"
  exit 0
fi

if [ -n "$SERVER" ] && [ -n "$TOKEN" ]; then
  set -- init --server "$SERVER" --token "$TOKEN"
  if [ -n "$ROOTS" ]; then set -- "$@" --roots "$ROOTS"; fi
  if [ "$YES" = 1 ]; then set -- "$@" --yes; fi
  "$MYPULSE" "$@"
fi

if [ "$NO_START" = 0 ]; then
  if [ "$YES" = 1 ]; then
    "$MYPULSE" install </dev/null
  else
    "$MYPULSE" install
  fi
fi
