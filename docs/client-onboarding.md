# Client onboarding guide

## Requirements

- macOS or Linux (Windows is not implemented in v0.1).
- `git` on `PATH` (the client shells out to the official Git CLI).
- Rust toolchain to build from source (`cargo build --release`), or use the
  release archive produced by CI (`mypulse`, `mypulse-daemon`, `mypulse-server`).
- A MyPulse server URL and a **one-time enrollment token** from your server
  operator (`mypulse-server member add` / `token create`). Each token registers
  one device; ask for another token for a second machine.

## 1. Install binaries

```sh
# From a source checkout:
cargo build --release
scripts/install.sh --prefix "$HOME/.local"      # installs mypulse + mypulse-daemon
export PATH="$HOME/.local/bin:$PATH"
```

Or from the CI release archive: extract and copy `mypulse` and
`mypulse-daemon` into a directory on `PATH`.

## 2. Initialize

```sh
mypulse init --server https://pulse.example.com --token "$ENROLLMENT_TOKEN"
# or, when the server has GitHub OAuth configured:
mypulse init --server https://pulse.example.com --no-login
mypulse login            # opens the browser for GitHub sign-in
```

`init` detects common development directories (`~/Projects`, `~/Developer`,
`~/source_code`, `~/workspace`, `~/repos`, `~/code`, `~/github`), asks you to
confirm them (use `--yes` in scripts, or pass `--roots DIR1,DIR2` to choose
explicitly), writes `config.toml`, creates the local SQLite database and
registers this device (storing the device credential in the macOS Keychain /
Linux Secret Service, or a 0600 file fallback). It never stores credentials in
`config.toml` and never prints the device token.

Add or exclude directories later:

```sh
mypulse config set discovery.roots ~/Projects,~/work/clients
mypulse config set discovery.exclude "node_modules,datasets,checkpoints,my-huge-data"
mypulse restart   # configuration changes apply after restart
```

## 3. Run automatically in the background

```sh
mypulse install      # macOS: ~/Library/LaunchAgents/dev.mypulse.daemon.plist
                     # Linux: ~/.config/systemd/user/mypulse.service
mypulse status
```

`install` works without administrator rights and starts the daemon immediately.
Prefer running manually? Use `mypulse start`, `mypulse stop`, `mypulse restart`.
Only one daemon can run per user/home (enforced by an exclusive lock file).

## 4. Verify

```sh
mypulse status          # daemon, sync state, pending events, worktrees
mypulse doctor          # config, permissions, credentials, server, git, roots, clock skew
mypulse repositories
mypulse worktrees
```

Open the dashboard URL from your operator (e.g. `https://pulse.example.com/dashboard`).

## 5. Report work sessions

```sh
cd ~/Projects/my-app
mypulse session start --objective "Implement execution records" --issue "#42"
mypulse session update --step "Implement storage API"
mypulse session block --reason "Waiting for API changes"
mypulse session update --step "Resume after API change"
mypulse test completed --framework cargo --outcome passed --passed 42 --failed 0
mypulse session finish --summary "Implementation completed"
```

- The session is associated with the git worktree containing the current
  directory (and the repository is registered automatically on first use).
- Multiple sessions can run in parallel; use `--session <id>` to target one
  explicitly, otherwise the latest open session for the current worktree is
  used.
- `mypulse sessions --all` lists live and ended sessions.

### Coding agents

- **Claude Code**: see [`integrations/claude-code/README.md`](../integrations/claude-code/README.md)
  (`mypulse hook claude-code` wired to hooks).
- **Codex**: see [`integrations/codex/README.md`](../integrations/codex/README.md)
  (`notify = ["mypulse", "hook", "codex"]`).
- **Anything else**: `mypulse hook generic` reads a JSON event from stdin.

Agent adapters only observe lifecycle, session id and working directory.
Prompts, tool calls and messages are never uploaded; objective/step remain
"not reported" unless explicitly supplied.

### Sharing projects

Repositories are shared with the team by default. Keep a repository private
(no events are uploaded; pending events for it are removed):

```sh
mypulse share                       # list repositories and their visibility
mypulse share my-app --private      # private on this device + server visibility (owner only)
mypulse share my-app --team         # share with the team again
```

Only the repository owner (the member who first reported it) or an admin can
change the server-side visibility; the local switch always applies immediately.

### AI progress summaries (optional, bring your own API key)

AI summaries are generated on your device with your own model API key and
uploaded as a `summary.generated` event. The key is stored in a 0600 file in
the MyPulse home (or `MYPULSE_AI_API_KEY`), never in `config.toml` and never
sent to the MyPulse server. Only scrubbed metadata (objective, step, branch,
relative changed-file paths, test outcome) goes to the model provider; the
generated text is scrubbed again before upload.

```sh
mypulse ai set-key                # paste the key for ai.provider (anthropic | openai)
mypulse config set ai.provider anthropic   # default; openai = OpenAI-compatible
mypulse ai enable                 # generate a summary when a session finishes
mypulse restart                   # config changes apply after restart
mypulse summary                   # generate a summary now for the latest session
mypulse summaries                 # list shared summaries from the server
mypulse ai status                 # enabled, provider, model, key source
```

## 6. Privacy controls

```sh
mypulse config get privacy.share_file_paths     # default true (relative paths only)
mypulse config set privacy.share_file_paths false
mypulse config set privacy.share_objectives false
mypulse config set privacy.share_summaries false
mypulse config set discovery.share_outside_roots true   # share linked worktrees outside roots
mypulse restart

mypulse pause    # stop collecting and syncing immediately
mypulse resume   # resume; a fresh snapshot reconciles state
mypulse logout   # revoke this device on the server and delete local credentials
```

Never uploaded: file contents, diffs, absolute paths, environment variables,
tokens, terminal commands, prompts, tool logs, screen/keyboard/mouse data.
Free-form summaries and objectives are scrubbed for secret-like tokens, emails,
URL credentials and absolute paths. Linked worktrees outside your authorized
roots are listed locally but not shared or watched unless `share_outside_roots`
is enabled.

## 7. Troubleshooting quick reference

| Symptom | Check |
|---|---|
| `daemon is not running` | `mypulse start`; inspect log path from `mypulse status --json` (`log_path`) |
| Sync `unauthorized` | device was revoked or token rotated: get a new token and `mypulse login --token …` |
| Sync `offline`/`backoff` | `mypulse doctor`, check server URL/proxy/TLS |
| No repositories | `mypulse config get discovery.roots`, `mypulse discover`, `mypulse doctor` |
| Dashboard asks for token | append `?token=<dashboard-token>` or enter it in the prompt |

Full guide: [`docs/troubleshooting.md`](troubleshooting.md).

## 8. Uninstall

```sh
scripts/uninstall.sh            # stops/removes the service and binaries
scripts/uninstall.sh --purge    # also deletes local database, config and logs
```
