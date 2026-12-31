//! Explicit, reversible hook installation for Claude Code and Codex.
//!
//! MyPulse never edits user agent configuration silently. These helpers only
//! run from the explicit `mypulse hooks install|status|uninstall` commands:
//! - existing configuration keys, foreign hooks and formatting semantics are
//!   preserved (JSON is merged, not overwritten);
//! - a `.mypulse.bak` backup is written next to the file before the first
//!   change;
//! - only entries tagged with `MYPULSE_MANAGED_HOOK=1` and the matching
//!   `hook <adapter>` command are ever removed.
//!
//! Codex additionally requires the user to trust newly installed non-managed
//! hooks (`/hooks` in the TUI, or `--dangerously-bypass-hook-trust` for
//! automation); this module cannot and does not bypass that trust step.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

use super::{claude_config_dir, codex_home_dir};

pub const MANAGED_MARKER: &str = "MYPULSE_MANAGED_HOOK=1";

/// Hook events installed for Claude Code with their optional matcher.
pub const CLAUDE_HOOK_EVENTS: &[(&str, Option<&str>)] = &[
    ("SessionStart", None),
    ("UserPromptSubmit", None),
    ("Stop", None),
    ("SessionEnd", None),
    ("Notification", Some("permission_prompt")),
];

/// Hook events installed for Codex (user-level `$CODEX_HOME/hooks.json`).
pub const CODEX_HOOK_EVENTS: &[(&str, Option<&str>)] = &[
    ("SessionStart", None),
    ("UserPromptSubmit", None),
    ("Stop", None),
    ("SessionEnd", None),
];

pub fn claude_settings_path() -> PathBuf {
    claude_config_dir().join("settings.json")
}

pub fn codex_hooks_path() -> PathBuf {
    codex_home_dir().join("hooks.json")
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Command line embedded into agent hook configuration. `--home` pins the
/// MyPulse home so the callback reaches the daemon of this installation.
pub fn managed_command(exe: &Path, home: &Path, adapter: &str) -> String {
    format!(
        "{MANAGED_MARKER} {} --home {} hook {}",
        shell_quote(&exe.to_string_lossy()),
        shell_quote(&home.to_string_lossy()),
        adapter
    )
}

pub fn is_managed_command(command: &str, adapter: &str) -> bool {
    command.contains(MANAGED_MARKER) && command.contains(&format!("hook {adapter}"))
}

fn claude_group(cmd: &str, matcher: Option<&str>) -> Value {
    let mut group = Map::new();
    if let Some(m) = matcher {
        group.insert("matcher".into(), json!(m));
    }
    group.insert(
        "hooks".into(),
        json!([{ "type": "command", "command": cmd, "timeout": 5 }]),
    );
    Value::Object(group)
}

fn codex_group(cmd: &str, _matcher: Option<&str>) -> Value {
    json!({
        "hooks": [{ "type": "command", "command": cmd, "timeout": 5 }]
    })
}

fn strip_managed(arr: &mut Vec<Value>, adapter: &str) -> usize {
    let mut removed = 0usize;
    for group in arr.iter_mut() {
        if let Some(hooks) = group.get_mut("hooks").and_then(|h| h.as_array_mut()) {
            let before = hooks.len();
            hooks.retain(|h| {
                !h.get("command")
                    .and_then(|c| c.as_str())
                    .map(|c| is_managed_command(c, adapter))
                    .unwrap_or(false)
            });
            removed += before - hooks.len();
        }
    }
    arr.retain(|group| {
        group
            .get("hooks")
            .and_then(|h| h.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(true)
    });
    removed
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".mypulse.bak");
    PathBuf::from(name)
}

fn load_json_object(path: &Path) -> Result<(Value, bool)> {
    if !path.exists() {
        return Ok((Value::Object(Map::new()), false));
    }
    let raw = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok((Value::Object(Map::new()), true));
    }
    let value: Value = serde_json::from_str(&raw).with_context(|| {
        format!(
            "parse {} (refusing to overwrite malformed JSON)",
            path.display()
        )
    })?;
    if !value.is_object() {
        bail!("{} must contain a JSON object", path.display());
    }
    Ok((value, true))
}

fn write_json_object(path: &Path, value: &Value, existed: bool) -> Result<Option<PathBuf>> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut backup = None;
    if existed && path.exists() {
        let b = backup_path(path);
        std::fs::copy(path, &b).with_context(|| format!("backup {}", path.display()))?;
        backup = Some(b);
    }
    let body = format!("{}\n", serde_json::to_string_pretty(value)?);
    let tmp = path.with_extension("mypulse.tmp");
    std::fs::write(&tmp, body).with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replace {}", path.display()))?;
    Ok(backup)
}

fn install_at(
    path: &Path,
    adapter: &str,
    events: &[(&str, Option<&str>)],
    command: &str,
    group: fn(&str, Option<&str>) -> Value,
) -> Result<Value> {
    let (mut value, existed) = load_json_object(path)?;
    let obj = value.as_object_mut().expect("object");
    let hooks = obj
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()));
    if !hooks.is_object() {
        bail!(
            "existing `hooks` field in {} is not an object",
            path.display()
        );
    }
    let hooks = hooks.as_object_mut().expect("object");
    let mut added = 0usize;
    let mut replaced = 0usize;
    for (event, matcher) in events {
        let arr = hooks
            .entry((*event).to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        if !arr.is_array() {
            bail!(
                "existing hooks.{event} in {} is not an array",
                path.display()
            );
        }
        let arr = arr.as_array_mut().expect("array");
        replaced += strip_managed(arr, adapter);
        arr.push(group(command, *matcher));
        added += 1;
    }
    let backup = write_json_object(path, &value, existed)?;
    Ok(json!({
        "path": path,
        "adapter": adapter,
        "installed_events": events.iter().map(|(e, _)| *e).collect::<Vec<_>>(),
        "managed_entries": added,
        "replaced_managed_entries": replaced,
        "backup": backup,
        "command": command,
    }))
}

fn status_at(path: &Path, adapter: &str, expected_events: &[(&str, Option<&str>)]) -> Value {
    let (value, exists) = match load_json_object(path) {
        Ok(v) => v,
        Err(e) => {
            return json!({
                "adapter": adapter,
                "path": path,
                "present": path.exists(),
                "installed": false,
                "error": e.to_string(),
            });
        }
    };
    let mut managed_by_event: Map<String, Value> = Map::new();
    let mut foreign_hooks = 0usize;
    let mut managed_total = 0usize;
    if let Some(hooks) = value.get("hooks").and_then(|h| h.as_object()) {
        for (event, arr) in hooks {
            let mut managed_here = 0usize;
            if let Some(groups) = arr.as_array() {
                for group in groups {
                    if let Some(inner) = group.get("hooks").and_then(|h| h.as_array()) {
                        for h in inner {
                            let is_ours = h
                                .get("command")
                                .and_then(|c| c.as_str())
                                .map(|c| is_managed_command(c, adapter))
                                .unwrap_or(false);
                            if is_ours {
                                managed_here += 1;
                            } else {
                                foreign_hooks += 1;
                            }
                        }
                    }
                }
            }
            if managed_here > 0 {
                managed_by_event.insert(event.clone(), json!(managed_here));
                managed_total += managed_here;
            }
        }
    }
    let missing_events: Vec<&str> = expected_events
        .iter()
        .map(|(e, _)| *e)
        .filter(|e| !managed_by_event.contains_key(*e))
        .collect();
    json!({
        "adapter": adapter,
        "path": path,
        "present": exists,
        "installed": managed_total > 0,
        "complete": managed_total > 0 && missing_events.is_empty(),
        "managed_by_event": managed_by_event,
        "managed_hooks": managed_total,
        "foreign_hooks": foreign_hooks,
        "missing_events": missing_events,
        "backup_exists": backup_path(path).exists(),
        "note": if adapter == "codex" && managed_total > 0 {
            "Codex requires you to trust non-managed hooks: run `codex`, open /hooks and trust the MyPulse hook (or pass --dangerously-bypass-hook-trust for automation)."
        } else {
            ""
        }
    })
}

fn uninstall_at(path: &Path, adapter: &str) -> Result<Value> {
    if !path.exists() {
        return Ok(json!({
            "adapter": adapter,
            "path": path,
            "removed": 0,
            "changed": false,
            "note": "no hook configuration file present",
        }));
    }
    let (mut value, _) = load_json_object(path)?;
    let mut removed = 0usize;
    let mut removed_events: Vec<String> = Vec::new();
    let mut drop_hooks = false;
    if let Some(obj) = value.as_object_mut() {
        if let Some(hooks) = obj.get_mut("hooks").and_then(|h| h.as_object_mut()) {
            let keys: Vec<String> = hooks.keys().cloned().collect();
            for k in keys {
                if let Some(arr) = hooks.get_mut(&k).and_then(|a| a.as_array_mut()) {
                    let r = strip_managed(arr, adapter);
                    if r > 0 {
                        removed += r;
                        removed_events.push(k.clone());
                    }
                    if arr.is_empty() {
                        hooks.remove(&k);
                    }
                }
            }
            drop_hooks = hooks.is_empty();
        }
        if drop_hooks {
            obj.remove("hooks");
        }
    }
    if removed == 0 {
        return Ok(json!({
            "adapter": adapter,
            "path": path,
            "removed": 0,
            "changed": false,
        }));
    }
    // Do not create a backup on uninstall: the pre-install backup stays, and
    // writing the remaining configuration back is lossless for foreign hooks.
    let body = format!("{}\n", serde_json::to_string_pretty(&value)?);
    let tmp = path.with_extension("mypulse.tmp");
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)?;
    Ok(json!({
        "adapter": adapter,
        "path": path,
        "removed": removed,
        "removed_from_events": removed_events,
        "changed": true,
    }))
}

pub fn install_claude_at(path: &Path, command: &str) -> Result<Value> {
    install_at(
        path,
        "claude-code",
        CLAUDE_HOOK_EVENTS,
        command,
        claude_group,
    )
}

pub fn install_codex_at(path: &Path, command: &str) -> Result<Value> {
    install_at(path, "codex", CODEX_HOOK_EVENTS, command, codex_group)
}

pub fn status_claude_at(path: &Path) -> Value {
    status_at(path, "claude-code", CLAUDE_HOOK_EVENTS)
}

pub fn status_codex_at(path: &Path) -> Value {
    status_at(path, "codex", CODEX_HOOK_EVENTS)
}

pub fn uninstall_claude_at(path: &Path) -> Result<Value> {
    uninstall_at(path, "claude-code")
}

pub fn uninstall_codex_at(path: &Path) -> Result<Value> {
    uninstall_at(path, "codex")
}

/// Hook installation status for both coding tools using the effective
/// environment (`CLAUDE_CONFIG_DIR`, `CODEX_HOME` or their defaults).
pub fn status_all() -> Value {
    let claude_path = claude_settings_path();
    let codex_path = codex_hooks_path();
    let claude_cmd = std::env::current_exe()
        .ok()
        .map(|e| managed_command(&e, Path::new(""), "claude-code"));
    json!({
        "claude": status_claude_at(&claude_path),
        "codex": status_codex_at(&codex_path),
        "expected_claude_events": CLAUDE_HOOK_EVENTS.iter().map(|(e, _)| *e).collect::<Vec<_>>(),
        "expected_codex_events": CODEX_HOOK_EVENTS.iter().map(|(e, _)| *e).collect::<Vec<_>>(),
        "claude_settings_path": claude_path,
        "codex_hooks_path": codex_path,
        "command_template_available": claude_cmd.is_some(),
    })
}

/// Detect installed tool binaries and versions (for human-facing status).
/// Runs `<bin> --version`; failures are reported as not detected.
pub fn detect_tools() -> Value {
    let detect = |bin: &str| -> Value {
        match Command::new(bin).arg("--version").output() {
            Ok(out) if out.status.success() => {
                let text = String::from_utf8_lossy(&out.stdout);
                let line = text.lines().next().unwrap_or("").trim();
                json!({"installed": true, "version": line.chars().take(80).collect::<String>()})
            }
            Ok(out) => {
                json!({"installed": false, "error": format!("exit {}", out.status.code().unwrap_or(-1))})
            }
            Err(_) => json!({"installed": false}),
        }
    };
    json!({
        "claude": detect("claude"),
        "codex": detect("codex"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_command_roundtrip_and_detection() {
        let cmd = managed_command(
            Path::new("/opt/my pulse/bin/mypulse"),
            Path::new("/Users/alice/Library/Application Support/MyPulse"),
            "claude-code",
        );
        assert!(cmd.contains(MANAGED_MARKER));
        assert!(cmd.contains("'\\''") || cmd.contains("/opt/my pulse/bin/mypulse"));
        assert!(is_managed_command(&cmd, "claude-code"));
        assert!(!is_managed_command(&cmd, "codex"));
        assert!(!is_managed_command("python3 my_lint.py", "claude-code"));
    }

    #[test]
    fn claude_install_preserves_foreign_settings_and_uninstall_restores() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "model": "sonnet",
                "hooks": {
                    "SessionStart": [{"matcher": "*", "hooks": [{"type": "command", "command": "echo existing"}]}],
                    "Stop": [{"hooks": [{"type": "command", "command": "python3 notify.py"}]}]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let cmd = managed_command(
            Path::new("/usr/local/bin/mypulse"),
            Path::new("/tmp/home"),
            "claude-code",
        );
        let res = install_claude_at(&path, &cmd).unwrap();
        assert_eq!(res["managed_entries"], 5);
        assert!(res["backup"].as_str().unwrap().ends_with(".mypulse.bak"));
        // Idempotent re-install replaces, never duplicates.
        let res2 = install_claude_at(&path, &cmd).unwrap();
        assert_eq!(res2["replaced_managed_entries"], 5);
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["model"], "sonnet");
        assert_eq!(
            value["hooks"]["SessionStart"][0]["hooks"][0]["command"],
            "echo existing"
        );
        assert_eq!(value["hooks"]["SessionStart"].as_array().unwrap().len(), 2);
        let st = status_claude_at(&path);
        assert_eq!(st["installed"], true);
        assert_eq!(st["complete"], true);
        assert_eq!(st["foreign_hooks"], 2);
        assert_eq!(st["managed_hooks"], 5);
        let un = uninstall_claude_at(&path).unwrap();
        assert_eq!(un["removed"], 5);
        let after: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(after["model"], "sonnet");
        assert_eq!(after["hooks"]["SessionStart"].as_array().unwrap().len(), 1);
        assert_eq!(after["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert!(after["hooks"].get("SessionEnd").is_none());
    }

    #[test]
    fn codex_install_into_fresh_and_existing_hooks_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hooks.json");
        let cmd = managed_command(
            Path::new("/usr/local/bin/mypulse"),
            Path::new("/tmp/home"),
            "codex",
        );
        let res = install_codex_at(&path, &cmd).unwrap();
        assert_eq!(res["managed_entries"], 4);
        let st = status_codex_at(&path);
        assert_eq!(st["installed"], true);
        assert_eq!(st["complete"], true);
        assert!(st["note"].as_str().unwrap().contains("/hooks"));
        let un = uninstall_codex_at(&path).unwrap();
        assert_eq!(un["removed"], 4);
        let after: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(after.get("hooks").is_none());
    }

    #[test]
    fn malformed_config_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{ not json").unwrap();
        let cmd = managed_command(
            Path::new("/bin/mypulse"),
            Path::new("/tmp/home"),
            "claude-code",
        );
        assert!(install_claude_at(&path, &cmd).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
    }
}
