mod brand;
mod cli;
mod commands;
mod inputs;
mod runtime_setup;
mod setup;
mod trace_io;
mod watch;

use std::process::ExitCode;

use anyhow::Result;

pub use brand::maybe_print_help_mascot;
pub use cli::Cli;

pub async fn dispatch(cli: Cli) -> Result<ExitCode> {
    commands::dispatch(cli.command).await
}
