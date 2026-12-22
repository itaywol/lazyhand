use std::io::IsTerminal;
use std::process::ExitCode;

use clap::Parser;
use clap::error::{ContextKind, ContextValue, ErrorKind};
use lazyhand_cli::{
    Cli, dispatch, grouped_help, maybe_print_help_mascot, top_level_help_requested,
};

#[cfg(not(feature = "tui"))]
use lazyhand_cli::{cwd_can_open_workspace, missing_workspace_help_for_cwd};

#[tokio::main]
async fn main() -> ExitCode {
    if bare_terminal() {
        #[cfg(feature = "tui")]
        {
            return exit_from(parse_cli(["lazyhand", "tui"])).await;
        }
        #[cfg(not(feature = "tui"))]
        {
            if !cwd_can_open_workspace() {
                println!("{}", missing_workspace_help_for_cwd());
                return ExitCode::SUCCESS;
            }
        }
    }
    maybe_print_help_mascot();
    exit_from(parse_cli(std::env::args_os())).await
}

fn bare_terminal() -> bool {
    std::env::args_os().len() == 1
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
}

fn parse_cli<I, T>(args: I) -> Cli
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let args: Vec<std::ffi::OsString> = args.into_iter().map(Into::into).collect();
    if top_level_help_requested(&args) {
        print!("{}", grouped_help());
        std::process::exit(0);
    }
    match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            if let Some(message) = excluded_invocation(&err) {
                eprintln!("Error: {message}");
                std::process::exit(1);
            }
            err.exit();
        }
    }
}

fn excluded_invocation(err: &clap::Error) -> Option<String> {
    if err.kind() != ErrorKind::InvalidSubcommand {
        return None;
    }
    let name = match err.get(ContextKind::InvalidSubcommand)? {
        ContextValue::String(name) => name.as_str(),
        _ => return None,
    };
    lazyhand_cli::excluded_command_message(name)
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
