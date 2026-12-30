#!/usr/bin/env sh
# One-command local MyPulse demo.
#
# Builds the binaries if needed, starts a local server, enrolls this machine as
# a demo member, starts the daemon, and prints the dashboard URL.
#
# Usage:
#   scripts/quickstart.sh [--port 8787] [--roots DIRS] [--name NAME] [--no-build]
#   scripts/quickstart.sh --stop
#
# All demo data lives in ./.quickstart (delete it to reset). The server runs in
# the background; stop it with --stop (this also stops the demo daemon).
set -eu

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
DATA_DIR="$ROOT_DIR/.quickstart"
PORT="8787"
ROOTS=""
NAME="demo"
NO_BUILD=0
STOP=0

while [ $# -gt 0 ]; do
  case "$1" in
    --port) PORT="$2"; shift 2;;
    --roots) ROOTS="$2"; shift 2;;
    --name) NAME="$2"; shift 2;;
    --no-build) NO_BUILD=1; shift;;
    --stop) STOP=1; shift;;
    -h|--help) sed -n '2,14p' "$0"; exit 0;;
    *) echo "unknown option: $1" >&2; exit 2;;
  esac
done

SERVER_BIN="$ROOT_DIR/target/release/mypulse-server"
CLI_BIN="$ROOT_DIR/target/release/mypulse"
DAEMON_BIN="$ROOT_DIR/target/release/mypulse-daemon"
CLIENT_HOME="$DATA_DIR/client"
SERVER_DB="$DATA_DIR/server.db"
SERVER_PID="$DATA_DIR/server.pid"
SERVER_LOG="$DATA_DIR/server.log"
BASE_URL="http://127.0.0.1:$PORT"

if [ "$STOP" = 1 ]; then
  if [ -x "$CLI_BIN" ] && [ -d "$CLIENT_HOME" ]; then
    "$CLI_BIN" --home "$CLIENT_HOME" stop >/dev/null 2>&1 || true
  fi
  if [ -f "$SERVER_PID" ]; then
    kill "$(cat "$SERVER_PID")" 2>/dev/null || true
    rm -f "$SERVER_PID"
  fi
  echo "Stopped MyPulse demo server and daemon."
  exit 0
fi

if [ "$NO_BUILD" = 0 ] && { [ ! -x "$SERVER_BIN" ] || [ ! -x "$CLI_BIN" ] || [ ! -x "$DAEMON_BIN" ]; }; then
  echo "Building MyPulse (release)…"
  (cd "$ROOT_DIR" && cargo build --release)
fi
for b in "$SERVER_BIN" "$CLI_BIN" "$DAEMON_BIN"; do
  [ -x "$b" ] || { echo "missing $b — run: cargo build --release" >&2; exit 1; }
done

mkdir -p "$DATA_DIR"

# 1. Server (reuse if already healthy on this port)
if ! curl -fsS "$BASE_URL/healthz" >/dev/null 2>&1; then
  echo "Starting MyPulse server on $BASE_URL …"
  MYPULSE_ADMIN_TOKEN=dev-admin nohup "$SERVER_BIN" --db "$SERVER_DB" serve \
    --bind "127.0.0.1:$PORT" --admin-token dev-admin >>"$SERVER_LOG" 2>&1 &
  echo $! >"$SERVER_PID"
  i=0
  until curl -fsS "$BASE_URL/healthz" >/dev/null 2>&1; do
    i=$((i + 1))
    if [ "$i" -ge 50 ]; then
      echo "server did not become healthy; see $SERVER_LOG" >&2
      exit 1
    fi
    sleep 0.2
  done
fi

# 2. Enroll this machine as a demo member (only if not yet enrolled)
MYPULSE_LOGIN="$CLIENT_HOME/config.toml"
if [ ! -f "$MYPULSE_LOGIN" ]; then
  TOKEN="$("$SERVER_BIN" --db "$SERVER_DB" member add --name "$NAME" --handle "$NAME" | sed -n 's/^  enrollment_token: //p')"
  if [ -z "$TOKEN" ]; then
    # Member already exists from an earlier run: mint a fresh enrollment token.
    TOKEN="$("$SERVER_BIN" --db "$SERVER_DB" token create --member "$NAME" | sed -n 's/^enrollment_token: //p')"
  fi
  [ -n "$TOKEN" ] || { echo "failed to obtain an enrollment token" >&2; exit 1; }
  set -- init --server "$BASE_URL" --token "$TOKEN" --yes
  [ -n "$ROOTS" ] && set -- "$@" --roots "$ROOTS"
  MYPULSE_CREDENTIAL_BACKEND=file "$CLI_BIN" --home "$CLIENT_HOME" "$@"
fi

# 3. Start the daemon
MYPULSE_CREDENTIAL_BACKEND=file "$CLI_BIN" --home "$CLIENT_HOME" start >/dev/null 2>&1 || true
sleep 1

cat <<EOF

MyPulse demo is running.

  Dashboard:   $BASE_URL/dashboard
  Demo data:   $DATA_DIR  (delete it to reset)
  Stop:        scripts/quickstart.sh --stop

Report work in any git repository (e.g. this one) from a new terminal:

  export MYPULSE_HOME="$CLIENT_HOME" MYPULSE_CREDENTIAL_BACKEND=file
  $CLI_BIN session start --objective "Try out MyPulse"
  $CLI_BIN session update --step "Looking at the dashboard"
  $CLI_BIN session finish --summary "Done"

Or simply watch your repositories appear automatically in the dashboard:
the daemon discovers and watches them on its own.
EOF
