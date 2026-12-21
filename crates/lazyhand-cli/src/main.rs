use std::io::IsTerminal;
use std::process::ExitCode;

use clap::Parser;
use lazyhand_cli::{
    Cli, cwd_can_open_workspace, dispatch, maybe_print_help_mascot, missing_workspace_help_for_cwd,
};

#[tokio::main]
async fn main() -> ExitCode {
    if bare_terminal() {
        if cwd_can_open_workspace() {
            #[cfg(feature = "tui")]
            {
                return exit_from(Cli::parse_from(["lazyhand", "tui"])).await;
            }
        } else {
            println!("{}", missing_workspace_help_for_cwd());
            return ExitCode::SUCCESS;
        }
    }
    maybe_print_help_mascot();
    exit_from(Cli::parse()).await
}

fn bare_terminal() -> bool {
    std::env::args_os().len() == 1
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
}

async fn exit_from(cli: Cli) -> ExitCode {
    match dispatch(cli).await {
        Ok(code) => code,
        Err(err) => {
            eprintln!("Error: {err:?}");
            ExitCode::FAILURE
        }
    }
}
