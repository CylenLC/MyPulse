//! `mypulse init` sharing defaults: fresh installs keep new repositories
//! private unless the user opts into sharing everything.

use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mypulse")
}

fn run(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(bin())
        .arg("--home")
        .arg(home)
        .args(args)
        .env("MYPULSE_CREDENTIAL_BACKEND", "file")
        .env_remove("MYPULSE_ENROLLMENT_TOKEN")
        .output()
        .expect("run mypulse")
}

fn stdout(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn fresh_init_defaults_to_private_and_share_all_opts_in() {
    let tmp = TempDir::new().unwrap();

    // Fresh non-interactive init: new repositories stay private.
    let home = tmp.path().join("home-private");
    let out = run(
        &home,
        &[
            "init",
            "--yes",
            "--no-login",
            "--server",
            "http://127.0.0.1:9",
        ],
    );
    assert!(
        out.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        text.contains("New repositories default to private"),
        "{text}"
    );
    let config = std::fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(
        config.contains("default_visibility = \"private\""),
        "{config}"
    );
    let out = run(&home, &["config", "get", "sharing.default_visibility"]);
    assert_eq!(stdout(&out), "private");

    // Re-running init on an existing config keeps the stored choice.
    let out = run(
        &home,
        &[
            "init",
            "--yes",
            "--no-login",
            "--server",
            "http://127.0.0.1:9",
        ],
    );
    assert!(out.status.success());
    let out = run(&home, &["config", "get", "sharing.default_visibility"]);
    assert_eq!(stdout(&out), "private");

    // --share-all opts into sharing newly discovered repositories.
    let home2 = tmp.path().join("home-team");
    let out = run(
        &home2,
        &[
            "init",
            "--yes",
            "--no-login",
            "--share-all",
            "--server",
            "http://127.0.0.1:9",
        ],
    );
    assert!(
        out.status.success(),
        "init --share-all failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run(&home2, &["config", "get", "sharing.default_visibility"]);
    assert_eq!(stdout(&out), "team");

    // Invalid values are rejected.
    let out = run(
        &home,
        &["config", "set", "sharing.default_visibility", "public"],
    );
    assert!(!out.status.success());
    let out = run(
        &home,
        &["config", "set", "sharing.default_visibility", "team"],
    );
    assert!(out.status.success());
    let out = run(&home, &["config", "get", "sharing.default_visibility"]);
    assert_eq!(stdout(&out), "team");
}
