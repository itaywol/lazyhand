use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;

#[derive(Args)]
pub(crate) struct DaemonArgs {
    /// Path to lazyhand.toml. Defaults to the workspace file, then the user config.
    /// If neither exists, the daemon starts with default settings and an empty catalog.
    #[arg(long)]
    pub(crate) config: Option<PathBuf>,

    /// Override `[daemon].bind`.
    #[arg(long)]
    pub(crate) bind: Option<String>,
}

pub(crate) async fn execute(args: DaemonArgs) -> Result<ExitCode> {
    let options = lazyhand_daemon::DaemonOptions::from_env(args.config, args.bind)
        .map_err(|err| anyhow::anyhow!(err))?;
    let daemon = lazyhand_daemon::serve(options)
        .await
        .map_err(|err| anyhow::anyhow!(err))?;
    eprintln!("lazyhand daemon listening on {}", daemon.addr());
    daemon
        .run_until_signal()
        .await
        .map_err(|err| anyhow::anyhow!(err))?;
    Ok(ExitCode::SUCCESS)
}
