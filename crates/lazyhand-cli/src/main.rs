use std::io::IsTerminal;
use std::process::ExitCode;

use clap::Parser;
use lazyhand_cli::{
    Cli, cwd_can_open_workspace, dispatch, maybe_print_help_mascot, missing_workspace_help_for_cwd,
};

#[tokio::main]
async fn main() -> ExitCode {
    let cli = if std::env::args_os().len() == 1
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
    {
        if cwd_can_open_workspace() {
            Cli::parse_from(["lazyhand", "tui"])
        } else {
            println!("{}", missing_workspace_help_for_cwd());
            return ExitCode::SUCCESS;
        }
    } else {
        maybe_print_help_mascot();
        Cli::parse()
    };
    match dispatch(cli).await {
        Ok(code) => code,
        Err(err) => {
            eprintln!("Error: {err:?}");
            ExitCode::FAILURE
        }
    }
}
