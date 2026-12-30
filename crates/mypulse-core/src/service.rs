//! User-level service installation: launchd on macOS, systemd --user on Linux.
//! No administrator privileges are required.

use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};

use crate::config::AppPaths;

pub const LAUNCHD_LABEL: &str = "dev.mypulse.daemon";

/// Command prefix used to launch the daemon under a service manager.
/// Resolution order: `MYPULSE_DAEMON_BIN`, a sibling `mypulse-daemon` binary,
/// then the current executable with the hidden `daemon` subcommand.
pub fn daemon_command() -> Result<Vec<String>> {
    if let Ok(bin) = std::env::var("MYPULSE_DAEMON_BIN") {
        if !bin.trim().is_empty() {
            return Ok(vec![bin]);
        }
    }
    let exe = std::env::current_exe().context("resolve current executable")?;
    if let Some(dir) = exe.parent() {
        let sibling = dir.join("mypulse-daemon");
        if sibling.is_file() {
            return Ok(vec![sibling.to_string_lossy().to_string()]);
        }
    }
    Ok(vec![
        exe.to_string_lossy().to_string(),
        "daemon".to_string(),
    ])
}

fn home_dir() -> Result<PathBuf> {
    dirs::home_dir().context("determine home directory")
}

pub fn launchd_plist_path() -> Result<PathBuf> {
    Ok(home_dir()?
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist")))
}

pub fn systemd_unit_path() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home_dir().unwrap_or_default().join(".config"));
    Ok(base.join("systemd").join("user").join("mypulse.service"))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn render_launchd_plist(paths: &AppPaths, command: &[String]) -> String {
    let mut args = String::new();
    for part in command {
        args.push_str(&format!("    <string>{}</string>\n", xml_escape(part)));
    }
    args.push_str("    <string>--home</string>\n");
    args.push_str(&format!(
        "    <string>{}</string>\n",
        xml_escape(&paths.home.to_string_lossy())
    ));
    let log = xml_escape(&paths.log_file().to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{args}  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ProcessType</key>
  <string>Background</string>
  <key>ThrottleInterval</key>
  <integer>10</integer>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#
    )
}

fn systemd_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn render_systemd_unit(paths: &AppPaths, command: &[String]) -> String {
    let mut exec = command
        .iter()
        .map(|c| systemd_quote(c))
        .collect::<Vec<_>>()
        .join(" ");
    exec.push_str(" --home ");
    exec.push_str(&systemd_quote(&paths.home.to_string_lossy()));
    format!(
        r#"[Unit]
Description=MyPulse workspace awareness daemon
Documentation=https://github.com/OuyangWenyu/mypulse
After=default.target

[Service]
Type=simple
ExecStart={exec}
Restart=on-failure
RestartSec=5
Environment=RUST_LOG=info

[Install]
WantedBy=default.target
"#
    )
}

fn run(cmd: &str, args: &[&str]) -> Result<std::process::Output> {
    std::process::Command::new(cmd)
        .args(args)
        .output()
        .with_context(|| format!("run `{cmd}`"))
}

fn uid_string() -> Result<String> {
    let out = run("id", &["-u"])?;
    if !out.status.success() {
        bail!("cannot determine current uid");
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Whether a background service file for this MyPulse home is installed.
/// The unit must reference the same `--home` directory so isolated `--home`
/// instances are never mistaken for a service-managed installation.
pub fn installed_service_path(paths: &AppPaths) -> Option<PathBuf> {
    let candidate = if cfg!(target_os = "macos") {
        launchd_plist_path().ok()
    } else if cfg!(target_os = "linux") {
        systemd_unit_path().ok()
    } else {
        None
    }?;
    let content = std::fs::read_to_string(&candidate).ok()?;
    let home = paths.home.to_string_lossy();
    let home = home.trim_end_matches('/');
    let in_xml =
        content.contains(&format!("{home}</string>")) || content.contains(&format!("{home} "));
    let in_unit = content.contains(&format!("\"{home}\""));
    if in_xml || in_unit {
        Some(candidate)
    } else {
        None
    }
}

/// Install and start the user-level background service. Returns the service
/// unit path and a human-readable status message.
pub fn install_service(paths: &AppPaths) -> Result<(PathBuf, String)> {
    paths.ensure_home()?;
    let command = daemon_command()?;
    if cfg!(target_os = "macos") {
        let plist = launchd_plist_path()?;
        if let Some(parent) = plist.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = render_launchd_plist(paths, &command);
        std::fs::write(&plist, content)?;
        let uid = uid_string()?;
        let domain = format!("gui/{uid}");
        // Remove an existing registration first (ignore errors).
        let _ = run(
            "launchctl",
            &["bootout", &format!("{domain}/{LAUNCHD_LABEL}")],
        );
        let out = run(
            "launchctl",
            &["bootstrap", &domain, &plist.to_string_lossy()],
        )?;
        if out.status.success() {
            return Ok((
                plist,
                format!("installed and started launchd agent {LAUNCHD_LABEL} ({domain})"),
            ));
        }
        // Fallback for environments where bootstrap is unavailable.
        let out2 = run("launchctl", &["load", "-w", &plist.to_string_lossy()])?;
        if out2.status.success() {
            return Ok((
                plist,
                format!("installed and loaded launchd agent {LAUNCHD_LABEL}"),
            ));
        }
        bail!(
            "launchctl bootstrap failed: {}; plist written to {}. You can run `mypulse start` instead.",
            String::from_utf8_lossy(&out.stderr).trim(),
            plist.display()
        );
    } else if cfg!(target_os = "linux") {
        let unit = systemd_unit_path()?;
        if let Some(parent) = unit.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = render_systemd_unit(paths, &command);
        std::fs::write(&unit, content)?;
        let reload = run("systemctl", &["--user", "daemon-reload"])?;
        if !reload.status.success() {
            bail!(
                "systemctl --user unavailable: {}",
                String::from_utf8_lossy(&reload.stderr).trim()
            );
        }
        let enable = run(
            "systemctl",
            &["--user", "enable", "--now", "mypulse.service"],
        )?;
        if !enable.status.success() {
            bail!(
                "systemctl --user enable failed: {}",
                String::from_utf8_lossy(&enable.stderr).trim()
            );
        }
        return Ok((
            unit,
            "installed and started systemd user unit mypulse.service".to_string(),
        ));
    }
    Err(anyhow!(
        "background service installation is not supported on this platform; run `mypulse start` manually"
    ))
}

/// Stop and remove the user-level service.
pub fn uninstall_service(paths: &AppPaths) -> Result<(Option<PathBuf>, String)> {
    let _ = paths;
    if cfg!(target_os = "macos") {
        let plist = launchd_plist_path()?;
        if plist.exists() {
            let uid = uid_string()?;
            let domain = format!("gui/{uid}");
            let _ = run(
                "launchctl",
                &["bootout", &format!("{domain}/{LAUNCHD_LABEL}")],
            );
            let _ = run("launchctl", &["unload", "-w", &plist.to_string_lossy()]);
            std::fs::remove_file(&plist).ok();
            return Ok((
                Some(plist),
                format!("removed launchd agent {LAUNCHD_LABEL}"),
            ));
        }
        return Ok((None, "no launchd agent installed".to_string()));
    }
    if cfg!(target_os = "linux") {
        let unit = systemd_unit_path()?;
        if unit.exists() {
            let _ = run(
                "systemctl",
                &["--user", "disable", "--now", "mypulse.service"],
            );
            std::fs::remove_file(&unit).ok();
            let _ = run("systemctl", &["--user", "daemon-reload"]);
            return Ok((
                Some(unit),
                "removed systemd user unit mypulse.service".to_string(),
            ));
        }
        return Ok((None, "no systemd user unit installed".to_string()));
    }
    Ok((
        None,
        "no service manager supported on this platform".to_string(),
    ))
}

/// Start through the service manager if installed.
pub fn service_start(_paths: &AppPaths) -> Result<bool> {
    if cfg!(target_os = "macos") {
        let plist = launchd_plist_path()?;
        if !plist.exists() {
            return Ok(false);
        }
        let uid = uid_string()?;
        let domain = format!("gui/{uid}");
        let out = run(
            "launchctl",
            &["bootstrap", &domain, &plist.to_string_lossy()],
        );
        match out {
            Ok(o) if o.status.success() => return Ok(true),
            _ => {
                let out = run(
                    "launchctl",
                    &["kickstart", &format!("{domain}/{LAUNCHD_LABEL}")],
                )?;
                return Ok(out.status.success());
            }
        }
    }
    if cfg!(target_os = "linux") {
        let unit = systemd_unit_path()?;
        if !unit.exists() {
            return Ok(false);
        }
        let out = run("systemctl", &["--user", "start", "mypulse.service"])?;
        return Ok(out.status.success());
    }
    Ok(false)
}

/// Stop through the service manager if installed.
pub fn service_stop(_paths: &AppPaths) -> Result<bool> {
    if cfg!(target_os = "macos") {
        let plist = launchd_plist_path()?;
        if !plist.exists() {
            return Ok(false);
        }
        let uid = uid_string()?;
        let domain = format!("gui/{uid}");
        let out = run(
            "launchctl",
            &["bootout", &format!("{domain}/{LAUNCHD_LABEL}")],
        );
        return Ok(out.map(|o| o.status.success()).unwrap_or(false));
    }
    if cfg!(target_os = "linux") {
        let unit = systemd_unit_path()?;
        if !unit.exists() {
            return Ok(false);
        }
        let out = run("systemctl", &["--user", "stop", "mypulse.service"])?;
        return Ok(out.status.success());
    }
    Ok(false)
}

/// Verify the installed unit file exists at the expected path (used in tests).
pub fn expected_unit_path() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        launchd_plist_path().ok()
    } else if cfg!(target_os = "linux") {
        systemd_unit_path().ok()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_paths() -> AppPaths {
        AppPaths {
            home: PathBuf::from("/tmp/my pulse & home"),
        }
    }

    #[test]
    fn launchd_plist_renders_arguments_logs_and_escapes_xml() {
        let paths = sample_paths();
        let cmd = vec!["/usr/local/bin/mypulse-daemon".to_string()];
        let plist = render_launchd_plist(&paths, &cmd);
        assert!(plist.contains("<string>dev.mypulse.daemon</string>"));
        assert!(plist.contains("<string>/usr/local/bin/mypulse-daemon</string>"));
        assert!(plist.contains("<string>--home</string>"));
        assert!(plist.contains("/tmp/my pulse &amp; home"));
        assert!(plist.contains("<key>RunAtLoad</key>"));
        assert!(plist.contains("<key>KeepAlive</key>"));
        assert!(plist.contains("daemon.log"));
        // Fallback command form (current exe + hidden subcommand) is also rendered.
        let fallback = render_launchd_plist(
            &paths,
            &["/opt/my pulse/mypulse".to_string(), "daemon".to_string()],
        );
        assert!(fallback.contains("<string>daemon</string>"));
        assert!(fallback.contains("/opt/my pulse/mypulse"));
    }

    #[test]
    fn systemd_unit_renders_quoted_execstart_and_install_target() {
        let paths = sample_paths();
        let cmd = vec!["/usr/local/bin/mypulse".to_string(), "daemon".to_string()];
        let unit = render_systemd_unit(&paths, &cmd);
        assert!(unit.contains(
            "ExecStart=\"/usr/local/bin/mypulse\" \"daemon\" --home \"/tmp/my pulse & home\""
        ));
        assert!(unit.contains("Restart=on-failure"));
        assert!(unit.contains("WantedBy=default.target"));
        assert!(unit.contains("[Install]"));
    }

    #[test]
    fn expected_unit_paths_live_under_user_home() {
        if let Some(path) = expected_unit_path() {
            let s = path.to_string_lossy();
            assert!(s.contains("mypulse"), "{s}");
            assert!(s.starts_with('/'), "{s}");
        }
    }
}
