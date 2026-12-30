# Generic CLI / IPC integration

Any tool that can spawn a command can report work-session events through the
generic adapter. It reads a JSON object from stdin (or as the last argument):

```sh
echo '{"event":"session.start","objective":"Build feature X","step":"Write parser"}' \
  | mypulse hook generic
echo '{"event":"session.update","step":"Add tests","summary":"Parser implemented"}' \
  | mypulse hook generic
echo '{"event":"session.block","reason":"Waiting for API changes"}' \
  | mypulse hook generic
echo '{"event":"session.finish","summary":"Implementation completed"}' \
  | mypulse hook generic
```

Fields: `event` (`session.start`, `session.update`, `session.block`,
`session.finish`/`session.complete`, `heartbeat`), optional `session_id`
(MyPulse session id or prefix), `agent_key`, `cwd`, `objective`, `step`,
`summary`, `reason`.

## Direct CLI equivalents

```sh
mypulse session start --objective "Implement execution records"
mypulse session update --step "Implement storage API"
mypulse session block --reason "Waiting for API changes"
mypulse session finish --summary "Implementation completed"
mypulse test started --framework cargo --target workspace
mypulse test completed --framework cargo --outcome passed --passed 42 --failed 0 --skipped 1
```

All commands run in the current directory by default and are associated with the
git worktree that contains it (the repository is registered automatically on
first use). Use `--session <id>` to address a specific session when several run
in parallel; otherwise the most recently updated open session of the current
worktree is used.

## Local IPC

The CLI and all adapters speak newline-delimited JSON over a Unix domain socket
in the MyPulse home (`daemon.sock`, mode 0600, directory 0700). Only the same
user can connect; see `docs/api.md` for the request/response envelope.
