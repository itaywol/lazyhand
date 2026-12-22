mod brand;
mod cli;
mod commands;
mod inputs;
#[cfg(feature = "remote")]
mod remote;
mod runtime_setup;
mod setup;
mod trace_io;
mod watch;

use std::process::ExitCode;

use anyhow::Result;

pub use brand::maybe_print_help_mascot;
pub use cli::{Cli, excluded_command_message, grouped_help, top_level_help_requested};

pub fn cwd_can_open_workspace() -> bool {
    commands::onboard::cwd_can_open_workspace()
}

pub fn missing_workspace_help_for_cwd() -> String {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    commands::onboard::missing_workspace_help_for(&cwd)
}

pub async fn dispatch(cli: Cli) -> Result<ExitCode> {
    commands::dispatch(cli.command).await
}
