#!/usr/bin/env sh
# Uninstall MyPulse client: stop and remove the background service, optionally
# remove installed binaries, local data and stored credentials.
#
# Usage: scripts/uninstall.sh [--prefix DIR] [--purge] [--yes]
#   --purge   also delete the local database/config directory and credentials
set -eu

PREFIX="${PREFIX:-$HOME/.local}"
PURGE=0
YES=0
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) PREFIX="$2"; shift 2;;
    --purge) PURGE=1; shift;;
    --yes|-y) YES=1; shift;;
    -h|--help) sed -n '2,8p' "$0"; exit 0;;
    *) echo "unknown option: $1" >&2; exit 2;;
  esac
done

MYPULSE="$PREFIX/bin/mypulse"
if [ -x "$MYPULSE" ]; then
  "$MYPULSE" uninstall || true
  "$MYPULSE" stop || true
else
  echo "mypulse binary not found at $MYPULSE; removing service files directly"
  if [ -f "$HOME/Library/LaunchAgents/dev.mypulse.daemon.plist" ]; then
    launchctl bootout "gui/$(id -u)/dev.mypulse.daemon" 2>/dev/null || true
    rm -f "$HOME/Library/LaunchAgents/dev.mypulse.daemon.plist"
  fi
  if [ -f "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/mypulse.service" ]; then
    systemctl --user disable --now mypulse.service 2>/dev/null || true
    rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/mypulse.service"
    systemctl --user daemon-reload 2>/dev/null || true
  fi
fi

rm -f "$PREFIX/bin/mypulse" "$PREFIX/bin/mypulse-daemon"
echo "Removed binaries from $PREFIX/bin"

if [ "$PURGE" = 1 ]; then
  case "$(uname -s)" in
    Darwin) DATA_DIR="$HOME/Library/Application Support/MyPulse" ;;
    *) DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/mypulse" ;;
  esac
  if [ "$YES" != 1 ]; then
    printf "Delete local MyPulse data at %s (database, config, logs, file-fallback credentials)? [y/N] " "$DATA_DIR"
    read -r answer
    case "$answer" in y|Y|yes|YES) ;; *) echo "Keeping local data."; exit 0;; esac
  fi
  if [ -x "$MYPULSE" ]; then MYPULSE_CREDENTIAL_BACKEND=file "$MYPULSE" logout >/dev/null 2>&1 || true; fi
  rm -rf "$DATA_DIR"
  echo "Removed $DATA_DIR"
  echo "Note: if credentials were stored in the macOS Keychain or Secret Service, remove the 'dev.mypulse.credentials' / 'mypulse' entry manually if desired."
fi
