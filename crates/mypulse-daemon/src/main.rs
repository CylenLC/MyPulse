//! MyPulse background daemon binary.

use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use mypulse_core::config::AppPaths;

#[derive(Debug, Parser)]
#[command(
    name = "mypulse-daemon",
    version,
    about = "MyPulse workspace awareness daemon"
)]
struct Args {
    /// Override the MyPulse home directory (default: platform data dir or MYPULSE_HOME)
    #[arg(long)]
    home: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .with_target(false)
        .compact()
        .init();
    let paths = match args.home {
        Some(home) => AppPaths::from_home(Some(home))?,
        None => AppPaths::resolve()?,
    };
    mypulse_core::daemon::run_daemon(paths).await
}
