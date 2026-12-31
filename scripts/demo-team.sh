#!/usr/bin/env sh
# Simulate a small team (Alice, Bob, Carol) sharing progress on one machine.
# Starts its own isolated server + 3 simulated member daemons under .demo-team
# (a separate port/database, so your other demo data is untouched).
#
# Usage:
#   scripts/demo-team.sh            # (re)create and start the team demo
#   scripts/demo-team.sh --stop     # stop the team server and daemons
#   scripts/demo-team.sh --reset    # stop and delete .demo-team
#
# Env override: MYPULSE_TEAM_PORT (default 8788)
set -eu

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
DATA_DIR="$ROOT_DIR/.demo-team"
PORT="${MYPULSE_TEAM_PORT:-8788}"
BASE_URL="http://127.0.0.1:$PORT"
ADMIN_TOKEN="demo-team-admin"
SERVER_DB="$DATA_DIR/server.db"
SERVER_PID="$DATA_DIR/server.pid"
SERVER_LOG="$DATA_DIR/server.log"
CLI_BIN="$ROOT_DIR/target/release/mypulse"
SERVER_BIN="$ROOT_DIR/target/release/mypulse-server"

MODE="setup"
case "${1:-}" in
  --stop) MODE="stop" ;;
  --reset) MODE="reset" ;;
  -h|--help) sed -n '2,11p' "$0"; exit 0 ;;
  "") ;;
  *) echo "unknown option: $1" >&2; exit 2 ;;
esac

stop_all() {
  for handle in alice bob carol; do
    home="$DATA_DIR/$handle"
    [ -f "$home/config.toml" ] || continue
    MYPULSE_CREDENTIAL_BACKEND=file "$CLI_BIN" --home "$home" stop >/dev/null 2>&1 || true
  done
  if [ -f "$SERVER_PID" ]; then
    kill "$(cat "$SERVER_PID")" 2>/dev/null || true
    rm -f "$SERVER_PID"
  fi
}

if [ "$MODE" = "stop" ] || [ "$MODE" = "reset" ]; then
  stop_all
  if [ "$MODE" = "reset" ]; then
    rm -rf "$DATA_DIR"
    echo "Removed $DATA_DIR"
  else
    echo "Stopped team demo server and daemons (data kept in $DATA_DIR)"
  fi
  exit 0
fi

for b in "$CLI_BIN" "$SERVER_BIN"; do
  [ -x "$b" ] || { echo "missing $b — run: cargo build --release" >&2; exit 1; }
done

stop_all
rm -rf "$DATA_DIR"
mkdir -p "$DATA_DIR/repos/alice" "$DATA_DIR/repos/bob" "$DATA_DIR/repos/carol"

# Start the isolated team-demo server on its own port/database.
if ! curl -fsS "$BASE_URL/healthz" >/dev/null 2>&1; then
  nohup "$SERVER_BIN" --db "$SERVER_DB" serve --bind "127.0.0.1:$PORT" \
    --admin-token "$ADMIN_TOKEN" >>"$SERVER_LOG" 2>&1 &
  echo $! >"$SERVER_PID"
  i=0
  until curl -fsS "$BASE_URL/healthz" >/dev/null 2>&1; do
    i=$((i + 1))
    if [ "$i" -ge 50 ]; then
      echo "team demo server did not become healthy; see $SERVER_LOG" >&2
      exit 1
    fi
    sleep 0.2
  done
fi

git_commit() {
  dir="$1"
  msg="$2"
  git -C "$dir" add -A
  git -C "$dir" -c user.name="Demo" -c user.email="demo@example.com" commit -qm "$msg"
}

init_repo() {
  dir="$1"
  remote="${2:-}"
  mkdir -p "$dir"
  git -C "$dir" init -q -b main
  printf '# %s\n' "$(basename "$dir")" >"$dir/README.md"
  mkdir -p "$dir/src"
  printf 'def run():\n    return "ok"\n' >"$dir/src/main.py"
  git_commit "$dir" "initial commit"
  if [ -n "$remote" ]; then
    git -C "$dir" remote add origin "$remote"
  fi
}

# --- Fabricated repositories -------------------------------------------------
# Alice and Bob both work on the same remote repository (github.com/acme/alpha)
# from separate clones; Carol works on acme/gamma; Alice also has a private,
# local-only project that is never shared.
init_repo "$DATA_DIR/repos/alice/alpha" "https://github.com/acme/alpha.git"
printf 'def save_record(record):\n    return record\n' >"$DATA_DIR/repos/alice/alpha/src/records.py"
git_commit "$DATA_DIR/repos/alice/alpha" "add execution records storage"
printf 'def save_record(record):\n    return {"status": "saved", **record}\n' >"$DATA_DIR/repos/alice/alpha/src/records.py"

init_repo "$DATA_DIR/repos/bob/alpha" "https://github.com/acme/alpha.git"
printf 'def authenticate(token):\n    return bool(token)\n' >"$DATA_DIR/repos/bob/alpha/src/auth.py"
git_commit "$DATA_DIR/repos/bob/alpha" "add auth helper"
git -C "$DATA_DIR/repos/bob/alpha" checkout -q -b feat/auth-middleware
printf 'def authenticate(token):\n    return bool(token and len(token) > 8)\n' >"$DATA_DIR/repos/bob/alpha/src/auth.py"
printf 'def middleware(request):\n    return request\n' >"$DATA_DIR/repos/bob/alpha/src/middleware.py"

init_repo "$DATA_DIR/repos/carol/gamma" "https://github.com/acme/gamma.git"
printf '# Migration\n' >"$DATA_DIR/repos/carol/gamma/MIGRATION.md"
git_commit "$DATA_DIR/repos/carol/gamma" "start migration guide"

init_repo "$DATA_DIR/repos/alice/secret-project"
printf 'secret = True\n' >"$DATA_DIR/repos/alice/secret-project/secret.py"
git_commit "$DATA_DIR/repos/alice/secret-project" "private experiment"

# --- Members and client homes ------------------------------------------------
member_token() {
  name="$1"
  handle="$2"
  tok=$("$SERVER_BIN" --db "$SERVER_DB" member add --name "$name" --handle "$handle" 2>/dev/null |
    sed -n 's/^  enrollment_token: //p')
  if [ -z "$tok" ]; then
    tok=$("$SERVER_BIN" --db "$SERVER_DB" token create --member "$handle" 2>/dev/null |
      sed -n 's/^enrollment_token: //p')
  fi
  [ -n "$tok" ] || { echo "failed to create enrollment token for $handle" >&2; exit 1; }
  printf '%s' "$tok"
}

init_member() {
  handle="$1"
  name="$2"
  root_dir="$3"
  tok="$(member_token "$name" "$handle")"
  home="$DATA_DIR/$handle"
  MYPULSE_CREDENTIAL_BACKEND=file "$CLI_BIN" --home "$home" init --yes \
    --server "$BASE_URL" --roots "$root_dir" --token "$tok" \
    --device-name "$name-$handle" >/dev/null
  # Keep the simulated member scoped to its fabricated repos, not the real home.
  MYPULSE_CREDENTIAL_BACKEND=file "$CLI_BIN" --home "$home" config set \
    discovery.auto_scan_home false >/dev/null
  MYPULSE_CREDENTIAL_BACKEND=file "$CLI_BIN" --home "$home" config set \
    discovery.scan_time_budget_ms 200 >/dev/null
}

mp() {
  handle="$1"
  shift
  MYPULSE_CREDENTIAL_BACKEND=file "$CLI_BIN" --home "$DATA_DIR/$handle" "$@"
}

init_member alice "Alice" "$DATA_DIR/repos/alice"
init_member bob "Bob" "$DATA_DIR/repos/bob"
init_member carol "Carol" "$DATA_DIR/repos/carol"

# Fresh member homes default to private; start each daemon, discover, then
# share only the repositories that should be visible to the team.
start_member() {
  handle="$1"
  mp "$handle" start >/dev/null 2>&1 || true
  mp "$handle" discover >/dev/null
}
start_member alice
mp alice share alpha --team >/dev/null
mp alice sync flush >/dev/null
start_member bob
mp bob share alpha --team >/dev/null
mp bob sync flush >/dev/null
start_member carol
mp carol share gamma --team >/dev/null
mp carol sync flush >/dev/null

# --- Some in-progress work sessions -----------------------------------------
mp alice session start --objective "Implement execution records" --step "Add storage API" \
  --workspace "$DATA_DIR/repos/alice/alpha" >/dev/null
mp bob session start --objective "Refactor auth middleware" --step "Extract middleware" \
  --workspace "$DATA_DIR/repos/bob/alpha" >/dev/null
mp carol session start --objective "Write migration guide" \
  --workspace "$DATA_DIR/repos/carol/gamma" >/dev/null
(
  cd "$DATA_DIR/repos/carol/gamma"
  MYPULSE_CREDENTIAL_BACKEND=file "$CLI_BIN" --home "$DATA_DIR/carol" session finish \
    --summary "First draft of the migration guide done" >/dev/null
)
for handle in alice bob carol; do
  mp "$handle" sync flush >/dev/null
done

# --- Report ------------------------------------------------------------------
curl -fsS "$BASE_URL/api/v1/mypulse/state" | python3 -c '
import json, sys
d = json.load(sys.stdin)
members = {m["member"]["id"]: m["member"]["name"] for m in d["members"]}
names = [r["name"] for r in d["repositories"]]
print("Team demo state (%d members, %d uploaded repositories, %d sessions, %d activity items):" % (
    len(d["members"]), len(names), len(d["sessions"]), len(d["activity"])))
print("  uploaded repositories:", ", ".join(sorted(names)))
print("  members:", ", ".join(sorted(members.values())))
print("  sessions:")
for s in d["sessions"]:
    who = members.get(s.get("member_id", ""), s.get("member_id", "?"))
    print("   - %s: %s [%s]" % (who, s.get("objective") or "(no objective)", s.get("status")))
if any("secret-project" in n for n in names):
    print("  WARNING: Alice private repo unexpectedly visible on the server")
else:
    print("  private repository secret-project is NOT on the server (local-only)")
'

echo
echo "Local view for Alice (includes her private repo):"
mp alice repositories | sed 's/^/  /'

echo
echo "Open the dashboard (Projects tab): $BASE_URL/dashboard"
echo "  - alpha is shared by Alice and Bob (two clones/worktrees, two active sessions)"
echo "  - gamma is Carol's shared repository with a finished session"
echo "  - secret-project only exists on Alice's machine and is not uploaded"
echo
echo "Try more in a new terminal (use the member's home to act as them):"
echo "  export MYPULSE_HOME=\"$DATA_DIR/alice\" MYPULSE_CREDENTIAL_BACKEND=file"
echo "  cd \"$DATA_DIR/repos/alice/alpha\""
echo "  \"$CLI_BIN\" session update --step \"Working on serialization\""
echo "  \"$CLI_BIN\" share alpha --private    # hide alpha from the team again"
echo "  \"$CLI_BIN\" share alpha --team       # share it again"
echo "  \"$CLI_BIN\" share secret-project --team   # upload the private repo"
echo
echo "View what another member's device token can see:"
echo "  TOKEN=\$(python3 -c 'import json;print(json.load(open(\"$DATA_DIR/bob/credentials.json\"))[\"access_token\"])')"
echo "  curl -s -H \"Authorization: Bearer \$TOKEN\" $BASE_URL/api/v1/mypulse/repositories"
echo
echo "Note: the team-demo dashboard runs without login (open/admin mode), so it shows"
echo "every repository that was uploaded. Use a member token (above) to verify"
echo "member-visible filtering."
echo
echo "Stop: scripts/demo-team.sh --stop   Reset: scripts/demo-team.sh --reset"
